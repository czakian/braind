// Pure Aeneas-extractable ASCII Snake game rules kernel.
//
// Kept free of external imports, `#[derive(Debug)]`, explicit payload-enum
// discriminants, allocations, and panicking arithmetic so Charon and Aeneas
// extract every rule directly into Lean 4.36.

pub const MAX_BOARD_DIM: u16 = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    pub x: u16,
    pub y: u16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GameStatus {
    Running,
    CrashedWall,
    CrashedSelf,
    Won,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StepSummary {
    pub status: GameStatus,
    pub new_head: Pos,
    pub new_len: usize,
    pub score: u32,
    pub ate_food: bool,
}

#[allow(clippy::match_like_matches_macro)]
pub fn is_opposite(a: Dir, b: Dir) -> bool {
    match a {
        Dir::Up => match b {
            Dir::Down => true,
            _ => false,
        },
        Dir::Down => match b {
            Dir::Up => true,
            _ => false,
        },
        Dir::Left => match b {
            Dir::Right => true,
            _ => false,
        },
        Dir::Right => match b {
            Dir::Left => true,
            _ => false,
        },
    }
}

/// Prevent immediate 180-degree reversal when the snake has length >= 2.
pub fn steer_dir(cur: Dir, requested: Dir, snake_len: usize) -> Dir {
    if snake_len >= 2 {
        if is_opposite(cur, requested) {
            return cur;
        }
        return requested;
    }
    requested
}

/// Overflow- and underflow-safe one-cell step inside `0..width` x `0..height`.
pub fn next_head(head: Pos, dir: Dir, width: u16, height: u16) -> Option<Pos> {
    if width == 0 {
        return None;
    }
    if height == 0 {
        return None;
    }
    if head.x >= width {
        return None;
    }
    if head.y >= height {
        return None;
    }
    match dir {
        Dir::Up => {
            if head.y == 0 {
                None
            } else {
                Some(Pos {
                    x: head.x,
                    y: head.y - 1,
                })
            }
        }
        Dir::Down => {
            if head.y >= height - 1 {
                None
            } else {
                Some(Pos {
                    x: head.x,
                    y: head.y + 1,
                })
            }
        }
        Dir::Left => {
            if head.x == 0 {
                None
            } else {
                Some(Pos {
                    x: head.x - 1,
                    y: head.y,
                })
            }
        }
        Dir::Right => {
            if head.x >= width - 1 {
                None
            } else {
                Some(Pos {
                    x: head.x + 1,
                    y: head.y,
                })
            }
        }
    }
}

/// Check whether `target` occurs in `body[0..limit]` where `limit = min(check_len, body.len())`.
#[allow(clippy::collapsible_if)]
pub fn contains_pos(body: &[Pos], target: Pos, check_len: usize) -> bool {
    let limit = if check_len < body.len() {
        check_len
    } else {
        body.len()
    };
    let mut i: usize = 0;
    while i < limit {
        let cell = body[i];
        if cell.x == target.x {
            if cell.y == target.y {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Moving into the current tail cell is legal when the snake is not eating,
/// because the tail vacates that cell on the same tick.
pub fn collision_check_len(snake_len: usize, eating: bool) -> usize {
    if eating {
        snake_len
    } else if snake_len > 0 {
        snake_len - 1
    } else {
        0
    }
}

/// Pure single-tick rule transition.
/// Error codes:
/// - `1`: invalid board dimensions (`0` or `> MAX_BOARD_DIM`), empty body, or body larger than board.
/// - `2`: score overflow when eating at `u32::MAX`.
pub fn step_snake(
    body: &[Pos],
    dir: Dir,
    food: Pos,
    width: u16,
    height: u16,
    score: u32,
) -> Result<StepSummary, u8> {
    if width == 0 {
        return Err(1);
    }
    if height == 0 {
        return Err(1);
    }
    if width > MAX_BOARD_DIM {
        return Err(1);
    }
    if height > MAX_BOARD_DIM {
        return Err(1);
    }
    let area: usize = (width as usize) * (height as usize);
    let len = body.len();
    if len == 0 {
        return Err(1);
    }
    if len > area {
        return Err(1);
    }
    let head = body[0];
    let nh = match next_head(head, dir, width, height) {
        Some(p) => p,
        None => {
            return Ok(StepSummary {
                status: GameStatus::CrashedWall,
                new_head: head,
                new_len: len,
                score,
                ate_food: false,
            });
        }
    };
    let ate_food = if nh.x == food.x {
        nh.y == food.y
    } else {
        false
    };
    let check_len = collision_check_len(len, ate_food);
    if contains_pos(body, nh, check_len) {
        return Ok(StepSummary {
            status: GameStatus::CrashedSelf,
            new_head: nh,
            new_len: len,
            score,
            ate_food: false,
        });
    }
    if ate_food {
        if score == u32::MAX {
            return Err(2);
        }
        let new_len = if len < area { len + 1 } else { area };
        let new_score = score + 1;
        let status = if new_len == area {
            GameStatus::Won
        } else {
            GameStatus::Running
        };
        Ok(StepSummary {
            status,
            new_head: nh,
            new_len,
            score: new_score,
            ate_food: true,
        })
    } else {
        Ok(StepSummary {
            status: GameStatus::Running,
            new_head: nh,
            new_len: len,
            score,
            ate_food: false,
        })
    }
}

/// Deterministically scan all `width * height` cells starting at
/// `(start_x % width, start_y % height)` and return the first free cell.
pub fn place_food(
    body: &[Pos],
    width: u16,
    height: u16,
    start_x: u16,
    start_y: u16,
) -> Option<Pos> {
    if width == 0 {
        return None;
    }
    if height == 0 {
        return None;
    }
    if width > MAX_BOARD_DIM {
        return None;
    }
    if height > MAX_BOARD_DIM {
        return None;
    }
    let w32 = width as u32;
    let h32 = height as u32;
    let total = w32 * h32;
    let sx = (start_x % width) as u32;
    let sy = (start_y % height) as u32;
    let start_idx = sy * w32 + sx;
    let mut step: u32 = 0;
    while step < total {
        let sum = start_idx + step;
        let idx = if sum >= total { sum - total } else { sum };
        let cx = (idx % w32) as u16;
        let cy = (idx / w32) as u16;
        let candidate = Pos { x: cx, y: cy };
        if !contains_pos(body, candidate, body.len()) {
            return Some(candidate);
        }
        step += 1;
    }
    None
}

/// Exact byte length required to render a bordered `width` x `height` ASCII board.
pub fn required_ascii_bytes(width: u16, height: u16) -> Option<usize> {
    if width == 0 {
        return None;
    }
    if height == 0 {
        return None;
    }
    if width > MAX_BOARD_DIM {
        return None;
    }
    if height > MAX_BOARD_DIM {
        return None;
    }
    let row_bytes = (width as usize) + 3;
    let total_rows = (height as usize) + 2;
    Some(total_rows * row_bytes)
}

/// Render a bordered ASCII frame into `out` without panicking.
/// Error codes:
/// - `1`: invalid dimensions (`0` or `> MAX_BOARD_DIM`).
/// - `2`: `out.len()` is smaller than `required_ascii_bytes(width, height)`.
#[allow(clippy::len_zero)]
pub fn render_ascii(
    width: u16,
    height: u16,
    body: &[Pos],
    food: Pos,
    out: &mut [u8],
) -> Result<usize, u8> {
    let needed = match required_ascii_bytes(width, height) {
        Some(n) => n,
        None => return Err(1),
    };
    if out.len() < needed {
        return Err(2);
    }
    let mut pos: usize = 0;
    let w = width as usize;
    let h = height as usize;

    // Top border: `+` + `-` * width + `+` + `\n`
    out[pos] = b'+';
    pos += 1;
    let mut col: usize = 0;
    while col < w {
        out[pos] = b'-';
        pos += 1;
        col += 1;
    }
    out[pos] = b'+';
    pos += 1;
    out[pos] = b'\n';
    pos += 1;

    // Playfield rows
    let mut y: usize = 0;
    while y < h {
        out[pos] = b'|';
        pos += 1;
        let mut x: usize = 0;
        while x < w {
            let cell = Pos {
                x: x as u16,
                y: y as u16,
            };
            let ch = if body.len() > 0 && body[0].x == cell.x && body[0].y == cell.y {
                b'@'
            } else if contains_pos(body, cell, body.len()) {
                b'o'
            } else if food.x == cell.x && food.y == cell.y {
                b'*'
            } else {
                b' '
            };
            out[pos] = ch;
            pos += 1;
            x += 1;
        }
        out[pos] = b'|';
        pos += 1;
        out[pos] = b'\n';
        pos += 1;
        y += 1;
    }

    // Bottom border
    out[pos] = b'+';
    pos += 1;
    let mut bcol: usize = 0;
    while bcol < w {
        out[pos] = b'-';
        pos += 1;
        bcol += 1;
    }
    out[pos] = b'+';
    pos += 1;
    out[pos] = b'\n';
    pos += 1;

    Ok(pos)
}
