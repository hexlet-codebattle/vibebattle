use crate::Limits;
use serde_json::Value;
use std::{io, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::{timeout, timeout_at, Instant},
};

const WRAPPER: &str = include_str!("../bot_wrapper.py");

fn python(cpu_seconds: u64, memory_bytes: u64, code: &str) -> Command {
    let mut command = Command::new("/usr/bin/prlimit");
    // Wasmtime only gives the guest its stdio and the root-owned Python standard library.
    // The module is built with the image. Submissions are sent over stdin as Python source.
    command
        .env_clear()
        .arg(format!("--cpu={cpu_seconds}:{}", cpu_seconds + 1))
        .args([
            "--",
            "/usr/local/bin/wasmtime",
            "run",
            "--allow-precompiled",
            "-C",
            "cache=n",
            "-S",
            "inherit-network=n,tcp=n,udp=n,allow-ip-name-lookup=n",
            "-W",
        ])
        .arg(format!("max-memory-size={memory_bytes}"))
        .args([
            "--dir",
            "/opt/vibebattle/python::/python",
            "--env",
            "PYTHONHOME=/python",
            "--env",
            "PYTHONHASHSEED=0",
            "/opt/vibebattle/python.cwasm",
            "-P",
            "-s",
            "-B",
            "-u",
            "-c",
            code,
        ])
        .kill_on_drop(true);
    command
}

pub async fn check() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: geteuid takes no arguments and only reads the current process's effective UID.
    #[cfg(unix)]
    if unsafe { libc::geteuid() } == 0 {
        return Err("run the CPython sandbox as a non-root user".into());
    }
    let status = timeout(
        Duration::from_secs(5),
        python(3, 32 * 1024 * 1024, "import contextlib, json")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status(),
    )
    .await??;
    if !status.success() {
        return Err("CPython sandbox failed its startup check".into());
    }
    Ok(())
}

pub struct Bot {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    process: Child,
}

impl Bot {
    pub fn open(limits: &Limits) -> io::Result<Self> {
        let mut process = python(
            limits.cpu_budget_ms / 1000,
            limits.guest_memory_bytes,
            WRAPPER,
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
        let input = process
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing sandbox stdin"))?;
        let output = process
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing sandbox stdout"))?;
        Ok(Self {
            input,
            output: BufReader::new(output),
            process,
        })
    }

    pub async fn exchange(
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
                    let status = self.process.wait().await.map_err(|_| "bot_exited")?;
                    #[cfg(unix)]
                    if std::os::unix::process::ExitStatusExt::signal(&status) == Some(libc::SIGXCPU)
                    {
                        return Err("timeout");
                    }
                    let _ = status;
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

    pub async fn close(mut self) -> bool {
        timeout(Duration::from_secs(1), self.process.kill())
            .await
            .is_ok_and(|result| result.is_ok())
    }
}
