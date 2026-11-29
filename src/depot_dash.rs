//! Depot Dash: four couriers collect coins and bank them at depots.

use serde::Serialize;

pub const ENGINE: &str = "depot-dash-v1";
pub const NAME: &str = "depot_dash";
pub const BUILTINS: [&str; 3] = ["collector-v1", "banker-v1", "bonus-hunter-v1"];
pub const WIDTH: i32 = 13;
pub const HEIGHT: i32 = 9;
pub const DEPOTS: [[i32; 2]; 4] = [[3, 2], [9, 2], [9, 6], [3, 6]];
const SPAWNS: [[i32; 2]; 4] = [[1, 1], [11, 1], [11, 7], [1, 7]];

#[derive(Clone, Serialize)]
pub struct Player {
    pub seat: u8,
    pub position: [i32; 2],
    pub cargo: u32,
    pub score: u32,
    pub stopped: bool,
}

#[derive(Clone, Serialize)]
pub struct Coin {
    pub position: [i32; 2],
    pub amount: u32,
}

#[derive(Clone, Serialize)]
pub struct World {
    pub turn: usize,
    pub players: Vec<Player>,
    pub coins: Vec<Coin>,
    pub bonus_depot: usize,
    pub bonus_remaining: u32,
    pub events: Vec<serde_json::Value>,
    #[serde(skip)]
    seed: u64,
}

impl World {
    pub fn new(seed: u64) -> Self {
        let mut world = Self {
            turn: 0,
            players: SPAWNS
                .iter()
                .enumerate()
                .map(|(i, &position)| Player {
                    seat: i as u8 + 1,
                    position,
                    cargo: 0,
                    score: 0,
                    stopped: false,
                })
                .collect(),
            coins: vec![],
            bonus_depot: (seed % 4) as usize,
            bonus_remaining: 14,
            events: vec![],
            seed,
        };
        world.refill(24);
        world
    }

    fn refill(&mut self, count: usize) {
        let mut candidates = vec![];
        let mut random = self.seed ^ (self.turn as u64).wrapping_mul(0x9e3779b97f4a7c15);
        for y in 1..HEIGHT - 1 {
            for x in 1..WIDTH - 1 {
                random = random.wrapping_add(0x9e3779b97f4a7c15);
                let mut mixed = random;
                mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
                mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d049bb133111eb);
                mixed ^= mixed >> 31;
                let position = [x, y];
                if !DEPOTS.contains(&position)
                    && !SPAWNS.contains(&position)
                    && !self.coins.iter().any(|coin| coin.position == position)
                {
                    candidates.push((mixed, position));
                }
            }
        }
        candidates.sort_unstable();
        self.coins.extend(
            candidates
                .into_iter()
                .take(count)
                .map(|(value, position)| Coin {
                    position,
                    amount: ((value >> 32) % 4 + 1) as u32,
                }),
        );
    }

    pub fn observation(&self, seat: usize, limit: usize) -> serde_json::Value {
        serde_json::json!({
            "turn": self.turn + 1, "turn_limit": limit, "you": &self.players[seat],
            "players": self.players, "coins": self.coins, "width": WIDTH, "height": HEIGHT,
            "depots": DEPOTS, "bonus_depot": self.bonus_depot, "bonus_remaining": self.bonus_remaining,
            "bonus_closes_at": (self.turn / 10 + 1) * 10
        })
    }

    pub fn step(&mut self, moves: [u8; 4]) {
        self.events.clear();
        for (player, action) in self.players.iter_mut().zip(moves) {
            if action == 5 && !player.stopped {
                player.stopped = true;
                self.events
                    .push(serde_json::json!({"type":"bot_stopped","seat":player.seat}));
            }
            if player.stopped {
                continue;
            }
            let [x, y] = player.position;
            player.position = match action {
                1 => [x, (y - 1).max(0)],
                2 => [x, (y + 1).min(HEIGHT - 1)],
                3 => [(x - 1).max(0), y],
                4 => [(x + 1).min(WIDTH - 1), y],
                _ => [x, y],
            };
        }
        for coin in &mut self.coins {
            let occupants = self
                .players
                .iter_mut()
                .filter(|p| !p.stopped && p.position == coin.position);
            let occupants: Vec<_> = occupants.collect();
            if occupants.is_empty() {
                continue;
            }
            let share = coin.amount / occupants.len() as u32;
            for player in occupants {
                player.cargo += share;
                coin.amount -= share;
            }
        }
        self.coins.retain(|coin| coin.amount != 0);
        let bonus = DEPOTS[self.bonus_depot];
        let demand: u32 = self
            .players
            .iter()
            .filter(|p| !p.stopped && p.position == bonus)
            .map(|p| p.cargo)
            .sum();
        let pool = self.bonus_remaining.min(demand);
        for player in &mut self.players {
            if player.stopped || player.cargo == 0 || !DEPOTS.contains(&player.position) {
                continue;
            }
            let extra = if player.position == bonus {
                pool * player.cargo / demand
            } else {
                0
            };
            self.bonus_remaining -= extra;
            player.score += player.cargo + extra;
            self.events.push(serde_json::json!({
                "type":"coins_banked","seat":player.seat,"amount":player.cargo,"bonus":extra
            }));
            player.cargo = 0;
        }
        self.turn += 1;
        if self.turn.is_multiple_of(10) {
            self.bonus_depot = (self.bonus_depot + 1) % 4;
            self.bonus_remaining = 14;
        }
        if self.turn.is_multiple_of(6) {
            self.refill(7);
        }
    }

    pub fn builtin(&self, seat: usize, strategy: &str) -> u8 {
        let player = &self.players[seat];
        let distance = |position: [i32; 2]| {
            (position[0] - player.position[0]).abs() + (position[1] - player.position[1]).abs()
        };
        let depot = *DEPOTS.iter().min_by_key(|&&p| distance(p)).unwrap();
        let target = match strategy {
            "banker-v1" if player.cargo >= 4 => depot,
            "bonus-hunter-v1" if player.cargo >= 7 && self.bonus_remaining > 0 => {
                DEPOTS[self.bonus_depot]
            }
            _ if player.cargo >= 9 || self.turn >= 55 => depot,
            _ => self
                .coins
                .iter()
                .min_by_key(|coin| distance(coin.position))
                .map_or(depot, |c| c.position),
        };
        if player.position[0] < target[0] {
            4
        } else if player.position[0] > target[0] {
            3
        } else if player.position[1] < target[1] {
            2
        } else if player.position[1] > target[1] {
            1
        } else {
            0
        }
    }

    pub fn placements(&self) -> serde_json::Value {
        let mut players: Vec<_> = self.players.iter().collect();
        players.sort_by_key(|p| (p.stopped, std::cmp::Reverse(p.score), p.seat));
        let mut place = 0;
        let mut previous = None;
        serde_json::Value::Array(
            players
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let key = (p.stopped, p.score);
                    if previous != Some(key) {
                        place = i + 1;
                        previous = Some(key);
                    }
                    serde_json::json!({"seat":p.seat,"score":p.score,"place":place})
                })
                .collect(),
        )
    }
}

/// `{"move": "wait" | "north" | "south" | "west" | "east"}`.
pub fn parse_action(value: &serde_json::Value) -> Option<u8> {
    let action = value.get("action")?.as_object()?;
    if action.len() != 1 {
        return None;
    }
    match action.get("move")?.as_str()? {
        "wait" => Some(0),
        "north" => Some(1),
        "south" => Some(2),
        "west" => Some(3),
        "east" => Some(4),
        _ => None,
    }
}
