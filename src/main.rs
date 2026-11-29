use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout, Command},
    sync::Semaphore,
    time::{timeout, timeout_at, Instant},
};
use vibebattle::{
    recording, simulate_builtins, timeline, Arena, Game as Kind, MAX_TURNS, RULES_VERSION,
    SANDBOX_TURNS, SEATS,
};

const WRAPPER: &str = include_str!("../bot_wrapper.py");
const SECCOMP: &str = include_str!("../sandbox-seccomp.json");
const LABEL: &str = "org.codebattle.vibebattle";
/// Largest source a profile may allow, and the highest line an error can point at.
const MAX_SOURCE_LINES: usize = 1024;
type ApiError = (StatusCode, Json<Value>);
type Api<T> = Result<T, ApiError>;

fn err(status: StatusCode, code: &str) -> ApiError {
    (status, Json(json!({"error":{"code":code,"message":code}})))
}
fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The runner keeps no state between requests: a match comes in, is played, and its result and
/// recording go back in the same response. Codebattle stores everything.
struct Service {
    token: String,
    image: String,
    seccomp: PathBuf,
    /// Concurrent matches; a full runner answers 429.
    slots: Arc<Semaphore>,
    /// Makes sandbox names unique when the same match is retried while an old attempt cleans up.
    attempts: AtomicU64,
}
type App = Arc<Service>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    task: Task,
    mode: String,
    game: Game,
    scenario: Scenario,
    runner_profile: String,
    seats: Vec<Seat>,
    limits: Limits,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    id: String,
    version: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Game {
    name: String,
    rules_version: u32,
    engine_version: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    key: String,
    seed: String,
    max_turns: usize,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Seat {
    Submission {
        seat: usize,
        submission_id: String,
        language: String,
        source_code: String,
    },
    Builtin {
        seat: usize,
        bot_id: String,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    max_source_lines: usize,
    max_source_bytes: usize,
    guest_memory_bytes: u64,
    cpu_vcpus: u64,
    cpu_budget_ms: u64,
    startup_wall_ms: u64,
    turn_wall_ms: u64,
    match_wall_ms: u64,
    scratch_bytes: u64,
    observation_bytes: usize,
    action_bytes: usize,
    diagnostics_bytes: usize,
}

fn identifier(value: &str) -> bool {
    value
        .parse::<u64>()
        .is_ok_and(|n| n > 0 && n.to_string() == value)
}

impl Spec {
    fn game(&self) -> Option<Kind> {
        Kind::from_name(&self.game.name)
    }

    fn valid(&self) -> bool {
        let Some(game) = self.game() else {
            return false;
        };
        let l = &self.limits;
        // sandbox and ranked are the tournament contracts (ranked groups may be topped up with
        // built-in bots); exhibition takes any seat mix
        // (including built-in bots only) and any turn count, for previews and showcases.
        let mode = match (&*self.mode, &*self.scenario.key) {
            ("sandbox", "sandbox_reference") => {
                self.scenario.max_turns == SANDBOX_TURNS
                    && self
                        .seats
                        .iter()
                        .filter(|s| matches!(s, Seat::Submission { .. }))
                        .count()
                        == 1
            }
            // Built-in bots may fill the seats of a small group; at least one player plays.
            ("ranked", "ranked") => {
                self.scenario.max_turns == MAX_TURNS
                    && self
                        .seats
                        .iter()
                        .any(|s| matches!(s, Seat::Submission { .. }))
            }
            ("exhibition", "exhibition") => (1..=MAX_TURNS).contains(&self.scenario.max_turns),
            _ => false,
        };
        mode && self.game.engine_version == game.engine()
            && self.game.rules_version == RULES_VERSION
            && identifier(&self.task.id)
            && self.task.version > 0
            && self.scenario.seed.parse::<u64>().is_ok()
            && self.runner_profile == "python-isolated-v1"
            && self.seats.len() == SEATS
            && self.seats.iter().enumerate().all(|(i, seat)| match seat {
                Seat::Submission {
                    seat,
                    submission_id,
                    language,
                    source_code,
                } => {
                    *seat == i + 1
                        && identifier(submission_id)
                        && language == "python"
                        && !source_code.is_empty()
                        && source_code.len() <= l.max_source_bytes
                        && source_code.lines().count() <= l.max_source_lines
                        && !source_code.contains('\0')
                }
                Seat::Builtin { seat, bot_id } => {
                    *seat == i + 1 && game.builtins().contains(&bot_id.as_str())
                }
            })
            && (1..=MAX_SOURCE_LINES).contains(&l.max_source_lines)
            && (1..=65536).contains(&l.max_source_bytes)
            && (32 * 1024 * 1024..=256 * 1024 * 1024).contains(&l.guest_memory_bytes)
            && l.cpu_vcpus == 1
            && matches!(l.cpu_budget_ms, 1000 | 2000 | 3000)
            && (1..=3000).contains(&l.startup_wall_ms)
            && (1..=500).contains(&l.turn_wall_ms)
            && (1..=20000).contains(&l.match_wall_ms)
            && (1..=8 * 1024 * 1024).contains(&l.scratch_bytes)
            && (1..=16384).contains(&l.observation_bytes)
            && (1..=1024).contains(&l.action_bytes)
            && (1..=16384).contains(&l.diagnostics_bytes)
    }
}

impl Service {
    fn auth(&self, headers: &HeaderMap) -> Api<()> {
        let expected = format!("Bearer {}", self.token);
        let supplied = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if bool::from(expected.as_bytes().ct_eq(supplied.as_bytes())) {
            Ok(())
        } else {
            Err(err(StatusCode::UNAUTHORIZED, "unauthorized"))
        }
    }
}

/// `POST /internal/v1/matches/{id}`: plays the match described by the body and answers when it is
/// over (or rejected), with the result and the base64 `.vibe` recording. `id` only labels logs and
/// sandboxes. Retrying is safe: it simply plays the match again.
async fn run(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Api<Response> {
    app.auth(&headers)?;
    if !identifier(&id) {
        return Err(err(StatusCode::UNPROCESSABLE_ENTITY, "invalid_match_id"));
    }
    let spec: Spec = serde_json::from_slice(&body)
        .map_err(|_| err(StatusCode::BAD_REQUEST, "invalid_specification"))?;
    if !spec.valid() {
        return Err(err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_specification",
        ));
    }
    let permit = match app.slots.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) if app.slots.is_closed() => {
            return Err(err(StatusCode::SERVICE_UNAVAILABLE, "runner_unhealthy"))
        }
        Err(_) => return Ok((
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "5")],
            Json(
                json!({"error":{"code":"capacity_exceeded","message":"Runner capacity exhausted"}}),
            ),
        )
            .into_response()),
    };
    let attempt = app.attempts.fetch_add(1, Ordering::Relaxed);
    let name = format!("{id}-{attempt}");
    let service = app.clone();
    // A separate task finishes the match and its cleanup even if the caller hangs up.
    let played = tokio::spawn(async move {
        let _permit = permit;
        play(&service, &name, &spec)
            .await
            .map(|outcome| (outcome, spec.game()))
    })
    .await;
    let Ok(Ok(((mut outcome, bytes), game))) = played else {
        return Err(err(StatusCode::SERVICE_UNAVAILABLE, "infra_error"));
    };
    outcome["match_id"] = json!(id);
    outcome["recording"] = match bytes {
        Some(bytes) => json!({
            "format_version": game.map_or(1, Kind::format_version),
            "size_bytes": bytes.len(),
            "sha256": digest(&bytes),
            "data": BASE64.encode(&bytes),
        }),
        None => Value::Null,
    };
    Ok(Json(outcome).into_response())
}

/// `GET /internal/v1/games`: the games this runner implements.
async fn games(State(app): State<App>, headers: HeaderMap) -> Api<Json<Value>> {
    app.auth(&headers)?;
    Ok(Json(json!({"games": Kind::ALL.map(Kind::describe)})))
}

async fn decode(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Api<Json<Value>> {
    app.auth(&headers)?;
    let from = q
        .get("from_turn")
        .map_or(Ok(0), |s| s.parse::<usize>())
        .map_err(|_| err(StatusCode::UNPROCESSABLE_ENTITY, "invalid_turn"))?;
    let count = q
        .get("limit")
        .map_or(Ok(61), |s| s.parse::<usize>())
        .map_err(|_| err(StatusCode::UNPROCESSABLE_ENTITY, "invalid_limit"))?;
    if from > MAX_TURNS || count == 0 || count > MAX_TURNS + 1 {
        return Err(err(StatusCode::UNPROCESSABLE_ENTITY, "invalid_range"));
    }
    timeline(&body, from, count)
        .map(Json)
        .map_err(|_| err(StatusCode::UNPROCESSABLE_ENTITY, "invalid_recording"))
}

struct Bot {
    name: String,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    process: tokio::process::Child,
}
impl Bot {
    async fn open(
        app: &Service,
        name: String,
        l: &Limits,
        startup: Instant,
        deadline: Instant,
    ) -> Result<Self, ()> {
        let cpu = l.cpu_budget_ms / 1000;
        let created = timeout_at(
            startup,
            Command::new("docker")
                .kill_on_drop(true)
                .args([
                    "create",
                    "--runtime=runsc",
                    "--network=none",
                    "--read-only",
                    "--cap-drop=ALL",
                    "--security-opt=no-new-privileges=true",
                    "--ipc=private",
                    "--user=65532:65532",
                    "--security-opt",
                    &format!("seccomp={}", app.seccomp.display()),
                    "--ulimit",
                    &format!("cpu={cpu}:{cpu}"),
                    // runsc needs enough host threads to start its Sentry and gofer.
                    "--pids-limit=64",
                    "--log-driver=none",
                    "--pull=never",
                    "--interactive",
                    "--name",
                    &name,
                    "--label",
                    LABEL,
                    "--memory",
                    &l.guest_memory_bytes.to_string(),
                    "--memory-swap",
                    &l.guest_memory_bytes.to_string(),
                    "--cpus",
                    "1",
                    "--tmpfs",
                    &format!("/tmp:rw,noexec,nosuid,nodev,size={}", l.scratch_bytes),
                    "--entrypoint",
                    "python3",
                    &app.image,
                    "-I",
                    "-B",
                    "-u",
                    "-c",
                    WRAPPER,
                ])
                .output(),
        )
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
        if !created.status.success() {
            return Err(());
        }
        // This process survives referee cancellation and never receives bot input.
        let watchdog = std::process::Command::new(std::env::current_exe().map_err(|_| ())?)
            .args([
                "--watchdog",
                &name,
                &deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .to_string(),
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match watchdog {
            Ok(mut child) => {
                tokio::task::spawn_blocking(move || {
                    let _ = child.wait();
                });
            }
            Err(_) => {
                let _ = cleanup(&name).await;
                return Err(());
            }
        }
        let mut process = Command::new("docker")
            .args(["start", "--attach", "--interactive", &name])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| ())?;
        let input = process.stdin.take().ok_or(())?;
        let output = BufReader::new(process.stdout.take().ok_or(())?);
        Ok(Self {
            name,
            input,
            output,
            process,
        })
    }

    async fn exchange(
        &mut self,
        value: Value,
        cap: usize,
        deadline: Instant,
    ) -> Result<Value, &'static str> {
        timeout_at(deadline, async {
            let bytes = serde_json::to_vec(&value).map_err(|_| "invalid_input")?;
            self.input
                .write_all(&bytes)
                .await
                .map_err(|_| "bot_exited")?;
            self.input
                .write_all(b"\n")
                .await
                .map_err(|_| "bot_exited")?;
            let mut line = Vec::new();
            loop {
                let bytes = self.output.fill_buf().await.map_err(|_| "bot_exited")?;
                if bytes.is_empty() {
                    return Err("bot_exited");
                }
                let end = bytes.iter().position(|&b| b == b'\n');
                let count = end.map_or(bytes.len(), |i| i + 1);
                if line.len() + count > cap {
                    return Err("output_limit");
                }
                line.extend_from_slice(&bytes[..count]);
                self.output.consume(count);
                if end.is_some() {
                    break;
                }
            }
            serde_json::from_slice(&line).map_err(|_| "invalid_action")
        })
        .await
        .map_err(|_| "timeout")?
    }

    async fn close(mut self) -> bool {
        drop(self.input);
        let _ = timeout(Duration::from_millis(250), self.process.wait()).await;
        let result = cleanup(&self.name).await;
        let _ = self.process.kill().await;
        if !result {
            eprintln!("Could not confirm removal of {}", self.name);
        }
        result
    }
}

async fn cleanup(name: &str) -> bool {
    timeout(Duration::from_secs(8), async {
        if Command::new("docker")
            .kill_on_drop(true)
            .args(["rm", "-f", name])
            .output()
            .await?
            .status
            .success()
        {
            return Ok::<_, std::io::Error>(true);
        }
        let filter = if name.starts_with("vibebattle-") {
            format!("name=^/{name}$")
        } else {
            format!("id={name}")
        };
        let remaining = Command::new("docker")
            .kill_on_drop(true)
            .args(["ps", "-aq", "--no-trunc", "--filter", &filter])
            .output()
            .await?;
        Ok(remaining.status.success() && remaining.stdout.is_empty())
    })
    .await
    .is_ok_and(|r| r.unwrap_or(false))
}

fn bot_error(value: &Value, fallback: &str) -> Value {
    let code = match value["error"].as_str() {
        Some("syntax_error") => "syntax_error",
        Some("load_error") => "load_error",
        Some("missing_entry_point") => "missing_entry_point",
        Some("bot_error") => "bot_error",
        _ => fallback,
    };
    json!({"status":"failed","code":code,"line":value["line"].as_u64().filter(|&n| n <= MAX_SOURCE_LINES as u64)})
}

async fn play(app: &Service, id: &str, spec: &Spec) -> Result<(Value, Option<Vec<u8>>), ()> {
    let deadline = Instant::now() + Duration::from_millis(spec.limits.match_wall_ms);
    let mut bots: [Option<Bot>; 4] = [None, None, None, None];
    let result = simulate(app, id, spec, deadline, &mut bots).await;
    let [mut a, mut b, mut c, mut d] = bots;
    let (a, b, c, d) = tokio::join!(
        close_slot(app, &mut a),
        close_slot(app, &mut b),
        close_slot(app, &mut c),
        close_slot(app, &mut d)
    );
    a.and(b).and(c).and(d)?;
    result
}

async fn simulate(
    app: &Service,
    id: &str,
    spec: &Spec,
    deadline: Instant,
    bots: &mut [Option<Bot>; 4],
) -> Result<(Value, Option<Vec<u8>>), ()> {
    let seed: u64 = spec.scenario.seed.parse().map_err(|_| ())?;
    let game = spec.game().ok_or(())?;
    let mut world = Arena::new(game, seed);
    let mut applied = vec![];
    let mut faults = vec![];
    let mut highlights = vec![];
    let mut validation = json!({"status":"passed"});
    let mut stopped = [false; 4];
    let boot = spec.seats.iter().enumerate().map(|(i, seat)| async move {
        match seat {
            Seat::Submission { source_code, .. } => {
                let end = deadline
                    .min(Instant::now() + Duration::from_millis(spec.limits.startup_wall_ms));
                let mut bot = Bot::open(
                    app,
                    format!("vibebattle-{id}-{}", i + 1),
                    &spec.limits,
                    end,
                    deadline,
                )
                .await?;
                let ready = bot
                    .exchange(json!({"source":source_code}), spec.limits.action_bytes, end)
                    .await;
                Ok::<_, ()>((Some(bot), ready))
            }
            Seat::Builtin { .. } => Ok((None, Ok(json!({"ready":true})))),
        }
    });
    let mut boot = boot;
    let (a, b, c, d) = tokio::join!(
        boot.next().unwrap(),
        boot.next().unwrap(),
        boot.next().unwrap(),
        boot.next().unwrap()
    );
    let mut boot_failed = false;
    for (i, start) in [a, b, c, d].into_iter().enumerate() {
        let Ok((bot, ready)) = start else {
            boot_failed = true;
            continue;
        };
        bots[i] = bot;
        let ready = ready.unwrap_or_else(|code| json!({"error":code}));
        if ready["ready"] != true {
            validation = bot_error(&ready, "load_error");
            stopped[i] = true;
            faults.push(json!({"seat":i+1,"turn":0,"code":validation["code"]}));
        }
    }
    if boot_failed {
        return Err(());
    }
    if spec.mode == "sandbox" && validation["status"] == "failed" {
        return Ok((
            json!({"status":"rejected","validation":validation,"recording":null}),
            None,
        ));
    }
    for (i, bot) in bots.iter_mut().enumerate() {
        if stopped[i] {
            close_slot(app, bot).await?;
        }
    }
    for turn in 1..=spec.scenario.max_turns {
        if Instant::now() >= deadline {
            return Err(());
        }
        let end = deadline.min(Instant::now() + Duration::from_millis(spec.limits.turn_wall_ms));
        let [a, b, c, d] = bots;
        let (a, b, c, d) = tokio::join!(
            decide(a, &spec.seats[0], &world, 0, stopped[0], spec, end),
            decide(b, &spec.seats[1], &world, 1, stopped[1], spec, end),
            decide(c, &spec.seats[2], &world, 2, stopped[2], spec, end),
            decide(d, &spec.seats[3], &world, 3, stopped[3], spec, end)
        );
        let mut moves = [0; 4];
        for (i, result) in [a, b, c, d].into_iter().enumerate() {
            match result {
                Ok(action) => moves[i] = action,
                Err(code) => {
                    faults.push(json!({"seat":i+1,"turn":turn,"code":code}));
                    stopped[i] = true;
                    moves[i] = 5;
                    validation = json!({"status":"failed","code":code,"turn":turn});
                    close_slot(app, &mut bots[i]).await?;
                }
            }
        }
        world.step(moves);
        applied.push(moves);
        highlights.extend(
            world
                .events()
                .iter()
                .map(|e| json!({"turn":turn,"event":e}))
                .take(16usize.saturating_sub(highlights.len())),
        );
        if (spec.mode == "sandbox" && validation["status"] == "failed") || world.finished() {
            break;
        }
    }
    let accepted = spec.mode != "sandbox" || validation["status"] == "passed";
    let mut result = json!({"status":if accepted {"completed"} else {"rejected"},
        "result":{"turns_played":world.turn(),"placements":world.placements(),"faults":faults,"highlights":highlights}});
    if spec.mode == "sandbox" {
        result["validation"] = validation;
    }
    Ok((result, Some(recording(game, seed, &applied))))
}

async fn decide(
    bot: &mut Option<Bot>,
    seat: &Seat,
    world: &Arena,
    index: usize,
    stopped: bool,
    spec: &Spec,
    deadline: Instant,
) -> Result<u8, &'static str> {
    if stopped {
        return Ok(5);
    }
    if !world.playing(index) {
        return Ok(0);
    }
    if let Seat::Builtin { bot_id, .. } = seat {
        return Ok(world.builtin(index, bot_id));
    }
    let input = world.observation(index, spec.scenario.max_turns);
    if input.to_string().len() > spec.limits.observation_bytes {
        return Err("invalid_observation");
    }
    let reply = bot
        .as_mut()
        .ok_or("bot_exited")?
        .exchange(input, spec.limits.action_bytes, deadline)
        .await?;
    spec.game()
        .and_then(|game| game.parse_action(&reply))
        .ok_or("invalid_action")
}

async fn close_slot(app: &Service, bot: &mut Option<Bot>) -> Result<(), ()> {
    if let Some(bot) = bot.take() {
        if !bot.close().await {
            app.slots.close();
            return Err(());
        }
    }
    Ok(())
}

async fn launch() -> Result<(), Box<dyn std::error::Error>> {
    let token = std::env::var("VIBE_RUNNER_TOKEN")?;
    if token.len() < 32 {
        return Err("VIBE_RUNNER_TOKEN requires at least 32 bytes".into());
    }
    let image = std::env::var("VIBE_BOT_IMAGE")?;
    if !image.split_once("@sha256:").is_some_and(|(name, hash)| {
        !name.starts_with('-') && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
    }) {
        return Err("VIBE_BOT_IMAGE must be pinned by digest".into());
    }
    let runtime = Command::new("docker")
        .args(["info", "--format", "{{json .Runtimes}}"])
        .output()
        .await?;
    if !runtime.status.success()
        || !serde_json::from_slice::<Value>(&runtime.stdout)?
            .get("runsc")
            .is_some()
    {
        return Err("Docker with the gVisor runsc runtime is required".into());
    }
    let stale = Command::new("docker")
        .args(["ps", "-aq", "--filter", &format!("label={LABEL}")])
        .output()
        .await?;
    if !stale.status.success() {
        return Err("could not reconcile sandbox state".into());
    }
    for name in String::from_utf8(stale.stdout)?.split_whitespace() {
        if !cleanup(name).await {
            return Err("could not remove stale sandbox".into());
        }
    }
    // Docker reads the seccomp policy from a file; nothing else touches the disk.
    let seccomp =
        std::env::temp_dir().join(format!("vibebattle-seccomp-{}.json", std::process::id()));
    fs::write(&seccomp, SECCOMP)?;
    let app = Arc::new(Service {
        token,
        image,
        seccomp,
        slots: Arc::new(Semaphore::new(4)),
        attempts: AtomicU64::new(0),
    });
    let routes = Router::new()
        .route(
            "/health",
            get(|State(app): State<App>| async move {
                if app.slots.is_closed() {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::OK
                }
            }),
        )
        .route("/internal/v1/games", get(games))
        .route("/internal/v1/matches/{id}", post(run))
        .route(
            "/internal/v1/timeline/decode",
            post(decode).layer(DefaultBodyLimit::max(262144)),
        )
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .with_state(app);
    let bind = std::env::var("VIBE_BIND").unwrap_or_else(|_| "127.0.0.1:4007".into());
    axum::serve(tokio::net::TcpListener::bind(bind).await?, routes).await?;
    Ok(())
}

/// `vibebattle --simulate <game> [seed] [out.vibe]`: plays built-in bots on all four seats without
/// sandboxes, writes the recording plus a `<out>.vibe.json` summary and prints it. For local
/// previews and replays only; it never runs user code.
fn simulate_command(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let name = args.first().map_or("snakes", String::as_str);
    let game = Kind::from_name(name).ok_or("unknown game: use snakes or depot_dash")?;
    let seed = args.get(1).map_or(Ok(42), |s| s.parse::<u64>())?;
    let (arena, actions) = simulate_builtins(game, seed, MAX_TURNS);
    let bytes = recording(game, seed, &actions);
    let out = args.get(2).map_or_else(
        || PathBuf::from(format!(".local/matches/{name}-{seed}.vibe")),
        PathBuf::from,
    );
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(&out, &bytes)?;
    let summary = serde_json::to_string_pretty(&json!({
        "game": name, "seed": seed.to_string(), "turns_played": arena.turn(),
        "placements": arena.placements(), "recording": out.display().to_string(), "size_bytes": bytes.len()
    }))?;
    // Codebattle's `mix codebattle.vibe.replay` reads placements from this file.
    let mut sidecar = out.clone().into_os_string();
    sidecar.push(".json");
    fs::write(sidecar, &summary)?;
    println!("{summary}");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).is_some_and(|s| s == "--simulate") {
        return simulate_command(&args[2..]);
    }
    if args.get(1).is_some_and(|s| s == "--watchdog") {
        let name = args
            .get(2)
            .filter(|s| {
                s.starts_with("vibebattle-")
                    && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            .ok_or("invalid container")?;
        let delay = args
            .get(3)
            .ok_or("missing deadline")?
            .parse::<u64>()?
            .min(20000);
        tokio::time::sleep(Duration::from_millis(delay)).await;
        for _ in 0..4 {
            if cleanup(name).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        return Ok(());
    }
    launch().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(mode: &str, key: &str, turns: usize, seats: Value) -> Spec {
        serde_json::from_value(json!({
            "task": {"id": "1", "version": 1}, "mode": mode,
            "game": {"name": "snakes", "rules_version": 1, "engine_version": "snakes-v1"},
            "scenario": {"key": key, "seed": "42", "max_turns": turns},
            "runner_profile": "python-isolated-v1", "seats": seats,
            "limits": {"max_source_lines": 500, "max_source_bytes": 65536, "guest_memory_bytes": 268435456,
                "cpu_vcpus": 1, "cpu_budget_ms": 3000, "startup_wall_ms": 2000, "turn_wall_ms": 150,
                "match_wall_ms": 20000, "scratch_bytes": 8388608, "observation_bytes": 16384,
                "action_bytes": 1024, "diagnostics_bytes": 16384}
        }))
        .unwrap()
    }

    fn builtin(seat: usize, bot: &str) -> Value {
        json!({"seat": seat, "kind": "builtin", "bot_id": bot})
    }

    fn submission(seat: usize) -> Value {
        json!({"seat": seat, "kind": "submission", "submission_id": seat.to_string(), "language": "python",
            "source_code": "def decide(observation):\n    return {'move': 'straight'}\n"})
    }

    #[test]
    fn exhibition_takes_any_seat_mix_and_turn_count() {
        let bots = json!([
            builtin(1, "apple-chaser-v1"),
            builtin(2, "space-keeper-v1"),
            builtin(3, "hunter-v1"),
            builtin(4, "apple-chaser-v1")
        ]);
        assert!(spec("exhibition", "exhibition", 30, bots.clone()).valid());
        assert!(spec(
            "exhibition",
            "exhibition",
            60,
            json!([
                submission(1),
                submission(2),
                builtin(3, "hunter-v1"),
                builtin(4, "hunter-v1")
            ])
        )
        .valid());
        assert!(!spec("exhibition", "exhibition", 61, bots.clone()).valid());
        assert!(
            !spec(
                "exhibition",
                "exhibition",
                10,
                json!([
                    builtin(1, "collector-v1"),
                    builtin(2, "hunter-v1"),
                    builtin(3, "hunter-v1"),
                    builtin(4, "hunter-v1")
                ])
            )
            .valid(),
            "builtins must belong to the game"
        );
        // Ranked: built-in bots may top up a group, but at least one player plays, for 60 turns.
        assert!(!spec("ranked", "ranked", 60, bots).valid());
        assert!(spec(
            "ranked",
            "ranked",
            60,
            json!([
                submission(1),
                builtin(2, "apple-chaser-v1"),
                builtin(3, "space-keeper-v1"),
                builtin(4, "hunter-v1")
            ])
        )
        .valid());
        assert!(!spec(
            "ranked",
            "ranked",
            30,
            json!([submission(1), submission(2), submission(3), submission(4)])
        )
        .valid());
        assert!(spec(
            "ranked",
            "ranked",
            60,
            json!([submission(1), submission(2), submission(3), submission(4)])
        )
        .valid());
    }

    #[tokio::test]
    async fn games_catalog_lists_every_game() {
        let app = service();
        let mut headers = HeaderMap::new();
        assert!(games(State(app.clone()), headers.clone()).await.is_err());
        headers.insert("authorization", "Bearer test".parse().unwrap());
        let Json(catalog) = games(State(app), headers).await.unwrap();
        let names: Vec<_> = catalog["games"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["name"].clone())
            .collect();
        assert_eq!(names, [json!("snakes"), json!("depot_dash")]);
        assert_eq!(catalog["games"][0]["engine_version"], "snakes-v1");
        assert_eq!(catalog["games"][0]["builtins"][2], "hunter-v1");
        assert_eq!(catalog["games"][0]["recording_format"], 2);
    }

    fn service() -> App {
        Arc::new(Service {
            token: "test".to_owned(),
            image: String::new(),
            seccomp: PathBuf::new(),
            slots: Arc::new(Semaphore::new(1)),
            attempts: AtomicU64::new(0),
        })
    }

    fn authorized() -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer test".parse().unwrap());
        headers
    }

    async fn body(response: Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn run_plays_and_returns_result_and_recording_in_one_response() {
        // Built-in bots only: no sandboxes, so this runs anywhere.
        let bots = json!([
            builtin(1, "apple-chaser-v1"),
            builtin(2, "space-keeper-v1"),
            builtin(3, "hunter-v1"),
            builtin(4, "apple-chaser-v1")
        ]);
        let request = serde_json::to_vec(&json!({
            "task": {"id": "1", "version": 1}, "mode": "exhibition",
            "game": {"name": "snakes", "rules_version": 1, "engine_version": "snakes-v1"},
            "scenario": {"key": "exhibition", "seed": "42", "max_turns": 60},
            "runner_profile": "python-isolated-v1", "seats": bots,
            "limits": {"max_source_lines": 500, "max_source_bytes": 65536, "guest_memory_bytes": 268435456,
                "cpu_vcpus": 1, "cpu_budget_ms": 3000, "startup_wall_ms": 2000, "turn_wall_ms": 150,
                "match_wall_ms": 20000, "scratch_bytes": 8388608, "observation_bytes": 16384,
                "action_bytes": 1024, "diagnostics_bytes": 16384}
        }))
        .unwrap();
        let response = run(
            State(service()),
            Path("42".to_owned()),
            authorized(),
            Bytes::from(request.clone()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let outcome = body(response).await;
        assert_eq!(outcome["match_id"], "42");
        assert_eq!(outcome["status"], "completed");
        assert_eq!(outcome["result"]["turns_played"], 60);
        let bytes = BASE64
            .decode(outcome["recording"]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(outcome["recording"]["sha256"], digest(&bytes));
        assert_eq!(outcome["recording"]["format_version"], 2);
        let replay = timeline(&bytes, 0, 61).unwrap();
        assert_eq!(replay["placements"], outcome["result"]["placements"]);

        // Stateless: the same request plays the same deterministic match again.
        let again = body(
            run(
                State(service()),
                Path("42".to_owned()),
                authorized(),
                Bytes::from(request),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(again["recording"]["sha256"], outcome["recording"]["sha256"]);
    }

    #[tokio::test]
    async fn run_rejects_bad_requests_and_full_capacity() {
        let app = service();
        assert!(run(
            State(app.clone()),
            Path("1".to_owned()),
            HeaderMap::new(),
            Bytes::new()
        )
        .await
        .is_err());
        let invalid = run(
            State(app.clone()),
            Path("1".to_owned()),
            authorized(),
            Bytes::from_static(b"{}"),
        )
        .await
        .unwrap_err();
        assert_eq!(invalid.0, StatusCode::BAD_REQUEST);
        let _held = app.slots.clone().try_acquire_owned().unwrap();
        let spec = serde_json::to_vec(&json!({
            "task": {"id": "1", "version": 1}, "mode": "exhibition",
            "game": {"name": "snakes", "rules_version": 1, "engine_version": "snakes-v1"},
            "scenario": {"key": "exhibition", "seed": "1", "max_turns": 5},
            "runner_profile": "python-isolated-v1",
            "seats": [builtin(1, "hunter-v1"), builtin(2, "hunter-v1"), builtin(3, "hunter-v1"), builtin(4, "hunter-v1")],
            "limits": {"max_source_lines": 500, "max_source_bytes": 65536, "guest_memory_bytes": 268435456,
                "cpu_vcpus": 1, "cpu_budget_ms": 1000, "startup_wall_ms": 2000, "turn_wall_ms": 150,
                "match_wall_ms": 8000, "scratch_bytes": 8388608, "observation_bytes": 16384,
                "action_bytes": 1024, "diagnostics_bytes": 16384}
        }))
        .unwrap();
        let busy = run(
            State(app),
            Path("1".to_owned()),
            authorized(),
            Bytes::from(spec),
        )
        .await
        .unwrap();
        assert_eq!(busy.status(), StatusCode::TOO_MANY_REQUESTS);
    }
}
