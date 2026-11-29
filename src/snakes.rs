//! Snake Arena: four snakes move at the same time on one board.
//!
//! Every turn each bot picks a direction, or stays put (the whole snake keeps its cells and does not
//! grow that turn). All heads move together, then collisions are resolved
//! simultaneously and surviving heads eat apples. A snake dies when its head leaves the board,
//! hits any living body, or meets another head that is at least as long. After `turn_limit` turns,
//! or once at most one snake is left, living snakes rank above dead ones, then by length; dead
//! snakes rank by how long they survived.
//!
//! Determinism: no clocks, a fixed splitmix64 generator seeded per match, fixed seat order.

use serde::Serialize;
use serde_json::{json, Value};

pub const ENGINE: &str = "snakes-v1";
pub const NAME: &str = "snakes";
pub const BUILTINS: [&str; 3] = ["apple-chaser-v1", "space-keeper-v1", "hunter-v1"];
pub const WIDTH: i32 = 20;
pub const HEIGHT: i32 = 14;
/// Regular apples kept on the board.
const APPLES: usize = 6;
/// A golden apple (worth `GOLDEN_VALUE`) appears every this many turns if none is on the board.
const GOLDEN_EVERY: usize = 15;
const GOLDEN_VALUE: u32 = 3;

/// Action codes shared with the recording: 0 keeps the current direction, 1-4 turn, 5 marks a
/// stopped bot and 6 keeps the whole snake in place for the turn.
pub const STRAIGHT: u8 = 0;
pub const STOPPED: u8 = 5;
pub const STAY: u8 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    North,
    South,
    West,
    East,
}

impl Direction {
    const ALL: [Direction; 4] = [Self::North, Self::South, Self::West, Self::East];

    fn delta(self) -> [i32; 2] {
        match self {
            Self::North => [0, -1],
            Self::South => [0, 1],
            Self::West => [-1, 0],
            Self::East => [1, 0],
        }
    }

    fn opposite(self) -> Self {
        match self {
            Self::North => Self::South,
            Self::South => Self::North,
            Self::West => Self::East,
            Self::East => Self::West,
        }
    }

    fn code(self) -> u8 {
        match self {
            Self::North => 1,
            Self::South => 2,
            Self::West => 3,
            Self::East => 4,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::North),
            2 => Some(Self::South),
            3 => Some(Self::West),
            4 => Some(Self::East),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Death {
    pub turn: usize,
    /// `wall`, `self`, `body`, `head_on` or `fault`.
    pub cause: &'static str,
    /// Seat of the snake it ran into, if any.
    pub by: Option<u8>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snake {
    pub seat: u8,
    /// Head first.
    pub body: Vec<[i32; 2]>,
    pub direction: Direction,
    pub alive: bool,
    /// Segments still to grow from eaten apples.
    pub growing: u32,
    /// Body length plus pending growth: the score.
    pub length: u32,
    pub death: Option<Death>,
}

impl Snake {
    fn head(&self) -> [i32; 2] {
        self.body[0]
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Apple {
    pub position: [i32; 2],
    pub value: u32,
}

#[derive(Clone, Serialize)]
pub struct World {
    pub turn: usize,
    pub snakes: Vec<Snake>,
    pub apples: Vec<Apple>,
    pub events: Vec<Value>,
    #[serde(skip)]
    seed: u64,
    #[serde(skip)]
    spawned: u64,
}

fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e3779b97f4a7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}

fn inside([x, y]: [i32; 2]) -> bool {
    (0..WIDTH).contains(&x) && (0..HEIGHT).contains(&y)
}

fn step_from([x, y]: [i32; 2], direction: Direction) -> [i32; 2] {
    let [dx, dy] = direction.delta();
    [x + dx, y + dy]
}

fn distance(a: [i32; 2], b: [i32; 2]) -> i32 {
    (a[0] - b[0]).abs() + (a[1] - b[1]).abs()
}

impl World {
    pub fn new(seed: u64) -> Self {
        // Seats go clockwise from the top left, heads facing the middle.
        let spawns = [
            ([4, 3], Direction::East),
            ([15, 3], Direction::West),
            ([15, 10], Direction::West),
            ([4, 10], Direction::East),
        ];
        let snakes = spawns
            .iter()
            .enumerate()
            .map(|(i, &(head, direction))| {
                let back = direction.opposite();
                let body = vec![
                    head,
                    step_from(head, back),
                    step_from(step_from(head, back), back),
                ];
                Snake {
                    seat: i as u8 + 1,
                    length: body.len() as u32,
                    body,
                    direction,
                    alive: true,
                    growing: 0,
                    death: None,
                }
            })
            .collect();
        let mut world = Self {
            turn: 0,
            snakes,
            apples: vec![],
            events: vec![],
            seed,
            spawned: 0,
        };
        world.refill();
        world
    }

    fn occupied(&self, cell: [i32; 2]) -> bool {
        self.apples.iter().any(|a| a.position == cell)
            || self
                .snakes
                .iter()
                .any(|s| s.alive && s.body.contains(&cell))
    }

    fn spawn(&mut self, value: u32) {
        let free: Vec<[i32; 2]> = (0..HEIGHT)
            .flat_map(|y| (0..WIDTH).map(move |x| [x, y]))
            .filter(|&cell| !self.occupied(cell))
            .collect();
        if free.is_empty() {
            return;
        }
        self.spawned += 1;
        let pick =
            mix(self.seed ^ self.spawned.wrapping_mul(0xd1b54a32d192ed03)) % free.len() as u64;
        self.apples.push(Apple {
            position: free[pick as usize],
            value,
        });
    }

    fn refill(&mut self) {
        while self.apples.iter().filter(|a| a.value == 1).count() < APPLES {
            let before = self.apples.len();
            self.spawn(1);
            if self.apples.len() == before {
                break;
            }
        }
        if self.turn > 0
            && self.turn.is_multiple_of(GOLDEN_EVERY)
            && !self.apples.iter().any(|a| a.value > 1)
        {
            self.spawn(GOLDEN_VALUE);
        }
    }

    pub fn alive(&self) -> usize {
        self.snakes.iter().filter(|s| s.alive).count()
    }

    /// No point playing on with one snake (or none) left.
    pub fn finished(&self) -> bool {
        self.alive() <= 1
    }

    pub fn observation(&self, seat: usize, limit: usize) -> Value {
        json!({
            "turn": self.turn + 1,
            "turn_limit": limit,
            "width": WIDTH,
            "height": HEIGHT,
            "you": &self.snakes[seat],
            "snakes": self.snakes,
            "apples": self.apples,
        })
    }

    fn kill(&mut self, index: usize, cause: &'static str, by: Option<u8>) {
        let snake = &mut self.snakes[index];
        snake.alive = false;
        snake.death = Some(Death {
            turn: self.turn + 1,
            cause,
            by,
        });
        self.events
            .push(json!({"type": "snake_died", "seat": snake.seat, "cause": cause, "by": by}));
    }

    pub fn step(&mut self, moves: [u8; 4]) {
        self.events.clear();

        // 1. Directions. A reverse into the own neck counts as going straight.
        let mut staying = [false; 4];
        for (index, &action) in moves.iter().enumerate() {
            if !self.snakes[index].alive {
                continue;
            }
            if action == STOPPED {
                let seat = self.snakes[index].seat;
                self.events
                    .push(json!({"type": "bot_stopped", "seat": seat}));
                self.kill(index, "fault", None);
                continue;
            }
            if action == STAY {
                staying[index] = true;
                continue;
            }
            let snake = &mut self.snakes[index];
            if let Some(direction) = Direction::from_code(action) {
                if direction != snake.direction.opposite() {
                    snake.direction = direction;
                }
            }
        }

        // 2. Everyone moves at once; a growing snake keeps its tail. A staying snake keeps every
        //    cell and its pending growth.
        for (_, snake) in self
            .snakes
            .iter_mut()
            .enumerate()
            .filter(|(i, s)| s.alive && !staying[*i])
        {
            let head = step_from(snake.head(), snake.direction);
            snake.body.insert(0, head);
            if snake.growing > 0 {
                snake.growing -= 1;
            } else {
                snake.body.pop();
            }
        }

        // 3. Collisions, judged on the moved board, applied together.
        let mut deaths: Vec<(usize, &'static str, Option<u8>)> = vec![];
        for (i, snake) in self.snakes.iter().enumerate().filter(|(_, s)| s.alive) {
            let head = snake.head();
            if !inside(head) {
                deaths.push((i, "wall", None));
                continue;
            }
            let rival_head = self
                .snakes
                .iter()
                .enumerate()
                .find(|(j, other)| *j != i && other.alive && other.head() == head);
            if let Some((_, other)) = rival_head {
                if snake.body.len() <= other.body.len() {
                    deaths.push((i, "head_on", Some(other.seat)));
                }
                continue;
            }
            if snake.body[1..].contains(&head) {
                deaths.push((i, "self", None));
                continue;
            }
            if let Some(other) = self
                .snakes
                .iter()
                .enumerate()
                .find(|(j, other)| *j != i && other.alive && other.body[1..].contains(&head))
                .map(|(_, other)| other)
            {
                deaths.push((i, "body", Some(other.seat)));
            }
        }
        for (index, cause, by) in deaths {
            self.kill(index, cause, by);
        }

        // 4. Surviving heads eat.
        let mut eaten = vec![];
        for (a, apple) in self.apples.iter().enumerate() {
            if let Some(snake) = self
                .snakes
                .iter_mut()
                .find(|s| s.alive && s.head() == apple.position)
            {
                snake.growing += apple.value;
                self.events.push(json!({
                    "type": "apple_eaten", "seat": snake.seat, "value": apple.value, "position": apple.position
                }));
                eaten.push(a);
            }
        }
        for a in eaten.into_iter().rev() {
            self.apples.remove(a);
        }

        self.turn += 1;
        self.refill();
        for snake in &mut self.snakes {
            snake.length = snake.body.len() as u32 + snake.growing;
        }
    }

    /// Ranking key: alive first, then later death, then length.
    fn rank_key(snake: &Snake) -> (bool, usize, u32) {
        (
            snake.alive,
            snake.death.as_ref().map_or(usize::MAX, |d| d.turn),
            snake.length,
        )
    }

    pub fn placements(&self) -> Value {
        let mut snakes: Vec<_> = self.snakes.iter().collect();
        snakes.sort_by(|a, b| {
            Self::rank_key(b)
                .cmp(&Self::rank_key(a))
                .then(a.seat.cmp(&b.seat))
        });
        let mut place = 0;
        let mut previous = None;
        Value::Array(
            snakes
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let key = Self::rank_key(s);
                    if previous != Some(key) {
                        place = i + 1;
                        previous = Some(key);
                    }
                    json!({"seat": s.seat, "score": s.length, "place": place, "alive": s.alive})
                })
                .collect(),
        )
    }

    /// Cells a living snake will occupy next turn, assuming non-growing tails move away.
    fn blocked(&self, cell: [i32; 2]) -> bool {
        !inside(cell)
            || self.snakes.iter().filter(|s| s.alive).any(|s| {
                let solid = if s.growing > 0 {
                    s.body.len()
                } else {
                    s.body.len() - 1
                };
                s.body[..solid].contains(&cell)
            })
    }

    fn free_space(&self, start: [i32; 2], limit: usize) -> usize {
        let mut seen = vec![start];
        let mut queue = vec![start];
        while let Some(cell) = queue.pop() {
            if seen.len() >= limit {
                break;
            }
            for direction in Direction::ALL {
                let next = step_from(cell, direction);
                if !self.blocked(next) && !seen.contains(&next) {
                    seen.push(next);
                    queue.push(next);
                }
            }
        }
        seen.len()
    }

    /// Reference bots for sandbox runs. Deterministic, no randomness.
    pub fn builtin(&self, seat: usize, strategy: &str) -> u8 {
        let me = &self.snakes[seat];
        if !me.alive {
            return STRAIGHT;
        }
        let head = me.head();
        let rivals: Vec<&Snake> = self
            .snakes
            .iter()
            .filter(|s| s.alive && s.seat != me.seat)
            .collect();
        let options: Vec<(Direction, [i32; 2])> = Direction::ALL
            .into_iter()
            .filter(|&d| d != me.direction.opposite())
            .map(|d| (d, step_from(head, d)))
            .filter(|&(_, cell)| !self.blocked(cell))
            .collect();
        // Nowhere safe to go: standing still at least never runs into anything.
        if options.is_empty() {
            return STAY;
        }
        // Avoid dead ends and cells a rival head at least as long could take.
        let roomy: Vec<_> = options
            .iter()
            .copied()
            .filter(|&(_, cell)| self.free_space(cell, 48) > me.body.len() + 1)
            .collect();
        let pool = if roomy.is_empty() { options } else { roomy };
        let calm: Vec<_> = pool
            .iter()
            .copied()
            .filter(|&(_, cell)| {
                !rivals
                    .iter()
                    .any(|r| r.body.len() >= me.body.len() && distance(r.head(), cell) == 1)
            })
            .collect();
        let pool = if calm.is_empty() { pool } else { calm };

        let nearest = |cell: [i32; 2], targets: &[[i32; 2]]| {
            targets
                .iter()
                .map(|&t| distance(cell, t))
                .min()
                .unwrap_or(99)
        };
        let apples: Vec<[i32; 2]> = self.apples.iter().map(|a| a.position).collect();
        let towards = |targets: &[[i32; 2]]| {
            pool.iter()
                .min_by_key(|&&(_, cell)| {
                    (
                        nearest(cell, targets),
                        std::cmp::Reverse(self.free_space(cell, 48)),
                    )
                })
                .map(|&(d, _)| d)
        };
        let choice = match strategy {
            "space-keeper-v1" => pool
                .iter()
                .max_by_key(|&&(_, cell)| {
                    (
                        self.free_space(cell, 120),
                        std::cmp::Reverse(nearest(cell, &apples)),
                    )
                })
                .map(|&(d, _)| d),
            "hunter-v1" => {
                let mine: Vec<[i32; 2]> = apples
                    .iter()
                    .copied()
                    .filter(|&a| {
                        rivals
                            .iter()
                            .all(|r| distance(head, a) < distance(r.head(), a))
                    })
                    .collect();
                towards(if mine.is_empty() { &apples } else { &mine })
            }
            _ => towards(&apples),
        };
        choice.map_or(STRAIGHT, Direction::code)
    }
}

/// `{"move": "north" | "south" | "west" | "east" | "straight" | "stay"}`.
pub fn parse_action(value: &Value) -> Option<u8> {
    let action = value.get("action")?.as_object()?;
    if action.len() != 1 {
        return None;
    }
    match action.get("move")?.as_str()? {
        "straight" => Some(STRAIGHT),
        "stay" => Some(STAY),
        "north" => Some(1),
        "south" => Some(2),
        "west" => Some(3),
        "east" => Some(4),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(seed: u64, turns: usize) -> (World, Vec<[u8; 4]>) {
        let mut world = World::new(seed);
        let mut actions = vec![];
        while world.turn < turns && !world.finished() {
            let moves = [0, 1, 2, 3].map(|seat| world.builtin(seat, BUILTINS[seat % 3]));
            world.step(moves);
            actions.push(moves);
        }
        (world, actions)
    }

    #[test]
    fn same_seed_same_match() {
        let (a, _) = play(42, 60);
        let (b, _) = play(42, 60);
        assert_eq!(
            serde_json::to_value(&a).unwrap(),
            serde_json::to_value(&b).unwrap()
        );
        assert_ne!(
            serde_json::to_value(&a).unwrap(),
            serde_json::to_value(play(43, 60).0).unwrap()
        );
    }

    #[test]
    fn walls_kill_and_reverse_goes_straight() {
        let mut world = World::new(1);
        // Seat 1 faces east; asking for west keeps it going east.
        world.step([3, 0, 0, 0]);
        assert_eq!(world.snakes[0].head(), [5, 3]);
        assert_eq!(world.snakes[0].direction, Direction::East);
        for _ in 0..3 {
            world.step([1, 0, 0, 0]);
        }
        assert_eq!(world.snakes[0].head(), [5, 0]);
        world.step([1, 0, 0, 0]);
        assert!(!world.snakes[0].alive);
        assert_eq!(world.snakes[0].death.as_ref().unwrap().cause, "wall");
    }

    #[test]
    fn eating_grows_and_scores() {
        let mut world = World::new(7);
        world.apples = vec![Apple {
            position: [5, 3],
            value: 3,
        }];
        world.step([0, 0, 0, 0]);
        assert_eq!(world.snakes[0].growing, 3);
        assert_eq!(world.snakes[0].length, 6);
        world.step([0, 0, 0, 0]);
        assert_eq!(world.snakes[0].body.len(), 4);
    }

    #[test]
    fn head_on_longer_survives() {
        let mut world = World::new(9);
        world.apples.clear();
        // Put seats 1 and 2 face to face, seat 2 longer.
        world.snakes[0].body = vec![[8, 3], [7, 3], [6, 3]];
        world.snakes[1].body = vec![[10, 3], [11, 3], [12, 3], [13, 3]];
        world.step([4, 3, 0, 0]);
        assert!(!world.snakes[0].alive);
        assert!(world.snakes[1].alive);
        assert_eq!(world.snakes[0].death.as_ref().unwrap().cause, "head_on");
    }

    #[test]
    fn staying_keeps_the_snake_and_its_growth_in_place() {
        let mut world = World::new(11);
        world.apples.clear();
        world.snakes[0].growing = 2;
        let before = world.snakes[0].body.clone();
        world.step([STAY, 0, 0, 0]);
        assert_eq!(world.snakes[0].body, before);
        assert_eq!(world.snakes[0].growing, 2);
        assert!(world.snakes[0].alive);
        // Moving again resumes the growth.
        world.step([0, 0, 0, 0]);
        assert_eq!(world.snakes[0].body.len(), before.len() + 1);
    }

    #[test]
    fn ramming_a_standing_snake_follows_the_crash_rules() {
        let mut world = World::new(13);
        world.apples.clear();
        // Seat 2 stands right in front of seat 1: seat 1 hits its body and is out.
        world.snakes[0].body = vec![[8, 3], [7, 3], [6, 3]];
        world.snakes[1].body = vec![[10, 3], [9, 3], [9, 2]];
        world.step([4, STAY, 0, 0]);
        assert!(!world.snakes[0].alive);
        assert_eq!(world.snakes[0].death.as_ref().unwrap().cause, "body");
        assert!(world.snakes[1].alive);
    }

    #[test]
    fn stopped_bot_dies_and_ranks_last() {
        let mut world = World::new(5);
        world.step([STOPPED, 0, 0, 0]);
        assert!(!world.snakes[0].alive);
        let placements = world.placements();
        assert_eq!(placements[3]["seat"], 1);
    }

    #[test]
    fn builtins_survive_a_while() {
        let (world, actions) = play(42, 60);
        assert!(
            actions.len() >= 20,
            "match ended after {} turns",
            actions.len()
        );
        assert!(world.snakes.iter().any(|s| s.length > 3));
    }
}
