//! Stateful ASCII Snake wrapper over the verified `snake_kernel` rules.

pub mod snake_kernel;

use std::fmt;

pub use snake_kernel::{
    collision_check_len, contains_pos, is_opposite, next_head, place_food, render_ascii,
    required_ascii_bytes, steer_dir, step_snake, Dir, GameStatus, Pos, StepSummary, MAX_BOARD_DIM,
};

#[derive(Clone, PartialEq, Eq)]
pub struct SnakeGame {
    pub width: u16,
    pub height: u16,
    pub body: Vec<Pos>,
    pub dir: Dir,
    pub food: Pos,
    pub score: u32,
    pub status: GameStatus,
    seed: u32,
}

impl fmt::Debug for SnakeGame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnakeGame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("len", &self.body.len())
            .field("score", &self.score)
            .finish()
    }
}

impl SnakeGame {
    pub fn new(width: u16, height: u16) -> Result<Self, &'static str> {
        if width < 3 || height < 3 || width > MAX_BOARD_DIM || height > MAX_BOARD_DIM {
            return Err("board dimensions must be in 3..=256");
        }
        let cx = width / 2;
        let cy = height / 2;
        let body = vec![
            Pos { x: cx, y: cy },
            Pos { x: cx - 1, y: cy },
        ];
        let food = place_food(&body, width, height, (cx + 1) % width, cy)
            .ok_or("no free cell for initial food")?;
        Ok(Self {
            width,
            height,
            body,
            dir: Dir::Right,
            food,
            score: 0,
            status: GameStatus::Running,
            seed: 0x5EED_1234,
        })
    }

    pub fn from_state(
        width: u16,
        height: u16,
        body: Vec<Pos>,
        dir: Dir,
        food: Pos,
    ) -> Self {
        Self {
            width,
            height,
            body,
            dir,
            food,
            score: 0,
            status: GameStatus::Running,
            seed: 0x5EED_1234,
        }
    }

    pub fn steer(&mut self, requested: Dir) {
        self.dir = steer_dir(self.dir, requested, self.body.len());
    }

    fn next_seed(&mut self) -> (u16, u16) {
        self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let sx = (self.seed & 0xFFFF) as u16;
        let sy = (self.seed >> 16) as u16;
        (sx, sy)
    }

    pub fn tick(&mut self) -> Result<StepSummary, u8> {
        if !matches!(self.status, GameStatus::Running) {
            return Ok(StepSummary {
                status: self.status,
                new_head: self.body[0],
                new_len: self.body.len(),
                score: self.score,
                ate_food: false,
            });
        }
        let summary = step_snake(
            &self.body,
            self.dir,
            self.food,
            self.width,
            self.height,
            self.score,
        )?;
        self.status = summary.status;
        self.score = summary.score;
        if matches!(summary.status, GameStatus::Running | GameStatus::Won) {
            self.body.insert(0, summary.new_head);
            if !summary.ate_food {
                self.body.pop();
            } else if matches!(summary.status, GameStatus::Running) {
                let (sx, sy) = self.next_seed();
                if let Some(next_food) = place_food(&self.body, self.width, self.height, sx, sy) {
                    self.food = next_food;
                }
            }
        }
        Ok(summary)
    }

    pub fn render(&self) -> Result<String, u8> {
        let need = required_ascii_bytes(self.width, self.height).ok_or(1u8)?;
        let mut buf = vec![0u8; need];
        let written = render_ascii(self.width, self.height, &self.body, self.food, &mut buf)?;
        buf.truncate(written);
        Ok(String::from_utf8(buf).expect("render_ascii emits ASCII only"))
    }
}

impl fmt::Display for SnakeGame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.render() {
            Ok(s) => f.write_str(&s),
            Err(e) => write!(f, "<render error {e}>"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steer_rejects_180_reversal_when_len_ge_2() {
        assert!(matches!(steer_dir(Dir::Right, Dir::Left, 2), Dir::Right));
        assert!(matches!(steer_dir(Dir::Up, Dir::Down, 5), Dir::Up));
        assert!(matches!(steer_dir(Dir::Right, Dir::Up, 2), Dir::Up));
        assert!(matches!(steer_dir(Dir::Right, Dir::Left, 1), Dir::Left));
    }

    #[test]
    fn next_head_respects_all_four_walls_and_invalid_dims() {
        assert!(next_head(Pos { x: 0, y: 0 }, Dir::Up, 4, 4).is_none());
        assert!(next_head(Pos { x: 0, y: 0 }, Dir::Left, 4, 4).is_none());
        assert!(next_head(Pos { x: 3, y: 3 }, Dir::Right, 4, 4).is_none());
        assert!(next_head(Pos { x: 3, y: 3 }, Dir::Down, 4, 4).is_none());
        assert!(next_head(Pos { x: 0, y: 0 }, Dir::Right, 0, 4).is_none());
        assert!(next_head(Pos { x: 4, y: 0 }, Dir::Left, 4, 4).is_none());
        let p = next_head(Pos { x: 1, y: 1 }, Dir::Right, 4, 4).unwrap();
        assert_eq!((p.x, p.y), (2, 1));
    }

    #[test]
    fn moving_into_vacating_tail_is_legal_when_not_eating_and_crashes_when_eating() {
        // 2x2 ring: head (0,0), (1,0), (1,1), tail (0,1); moving Down goes onto (0,1)
        let body = vec![
            Pos { x: 0, y: 0 },
            Pos { x: 1, y: 0 },
            Pos { x: 1, y: 1 },
            Pos { x: 0, y: 1 },
        ];
        let s_move = step_snake(&body, Dir::Down, Pos { x: 9, y: 9 }, 4, 4, 3).unwrap();
        assert!(matches!(s_move.status, GameStatus::Running));
        assert_eq!(s_move.new_len, 4);
        assert_eq!(s_move.score, 3);
        assert!(!s_move.ate_food);

        // If food is on the tail cell (0,1), the tail does NOT vacate -> self collision
        let s_eat = step_snake(&body, Dir::Down, Pos { x: 0, y: 1 }, 4, 4, 3).unwrap();
        assert!(matches!(s_eat.status, GameStatus::CrashedSelf));
    }

    #[test]
    fn eating_last_free_cell_wins() {
        // 2x2 board with len 3 snake; eating (0,1) fills board (len 4 == area 4)
        let body = vec![
            Pos { x: 0, y: 0 },
            Pos { x: 1, y: 0 },
            Pos { x: 1, y: 1 },
        ];
        let s = step_snake(&body, Dir::Down, Pos { x: 0, y: 1 }, 2, 2, 1).unwrap();
        assert!(matches!(s.status, GameStatus::Won));
        assert_eq!(s.new_len, 4);
        assert_eq!(s.score, 2);
        assert!(s.ate_food);
    }

    #[test]
    fn place_food_finds_only_free_cell_and_returns_none_when_full() {
        let partial = vec![
            Pos { x: 0, y: 0 },
            Pos { x: 1, y: 0 },
            Pos { x: 1, y: 1 },
        ];
        let f = place_food(&partial, 2, 2, 0, 0).unwrap();
        assert_eq!((f.x, f.y), (0, 1));
        assert!(!contains_pos(&partial, f, partial.len()));

        let full = vec![
            Pos { x: 0, y: 0 },
            Pos { x: 1, y: 0 },
            Pos { x: 1, y: 1 },
            Pos { x: 0, y: 1 },
        ];
        assert!(place_food(&full, 2, 2, 0, 0).is_none());
    }

    #[test]
    fn render_ascii_exact_bytes_and_short_buffer_error() {
        let body = vec![Pos { x: 1, y: 1 }, Pos { x: 0, y: 1 }];
        let food = Pos { x: 2, y: 1 };
        let need = required_ascii_bytes(3, 2).unwrap();
        assert_eq!(need, 4 * 6);
        let mut short = vec![0u8; need - 1];
        assert_eq!(render_ascii(3, 2, &body, food, &mut short), Err(2));
        let mut buf = vec![0u8; need];
        assert_eq!(render_ascii(3, 2, &body, food, &mut buf), Ok(need));
        assert_eq!(
            std::str::from_utf8(&buf).unwrap(),
            "+---+\n|   |\n|o@*|\n+---+\n"
        );
    }

    #[test]
    fn demo_game_runs_and_enforces_invariants() {
        let mut g = SnakeGame::new(8, 6).unwrap();
        let initial_score = g.score;
        g.steer(Dir::Left); // 180 reversal rejected
        assert!(matches!(g.dir, Dir::Right));
        let s = g.tick().unwrap();
        assert!(matches!(s.status, GameStatus::Running));
        assert!(g.score >= initial_score);
        assert!(g.render().unwrap().contains('@'));
    }

    #[test]
    fn full_board_vacating_tail_move_stays_running_and_max_score_eat_errors() {
        // 2x1 board completely filled by [(0,0), (1,0)]; non-eating move Right onto
        // the vacating tail (1,0) stays Running with new_len == area (2).
        let body = vec![Pos { x: 0, y: 0 }, Pos { x: 1, y: 0 }];
        let s = step_snake(&body, Dir::Right, Pos { x: 9, y: 9 }, 2, 1, 5).unwrap();
        assert!(matches!(s.status, GameStatus::Running));
        assert!(!s.ate_food);
        assert_eq!(s.new_len, 2);
        assert_eq!(s.score, 5);

        // Eating at score == u32::MAX returns Err(2) without overflowing.
        let err = step_snake(
            &[Pos { x: 0, y: 0 }],
            Dir::Right,
            Pos { x: 1, y: 0 },
            2,
            1,
            u32::MAX,
        );
        assert!(matches!(err, Err(2)));
    }
}
