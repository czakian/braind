use std::io::{self, BufRead, Write};

use ascii_snake::{Dir, GameStatus, SnakeGame};

fn run_demo() {
    let mut game = SnakeGame::new(10, 6).expect("valid demo board");
    let moves = [Dir::Right, Dir::Up, Dir::Left, Dir::Down, Dir::Right];
    println!("=== ASCII Snake demo (verified kernel) ===");
    println!("{game}");
    for mv in moves {
        game.steer(mv);
        let step = game.tick().expect("valid tick");
        println!(
            "score={} len={} ate={} running={}",
            step.score,
            step.new_len,
            step.ate_food,
            matches!(step.status, GameStatus::Running)
        );
        println!("{game}");
        if !matches!(step.status, GameStatus::Running) {
            break;
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--demo") {
        run_demo();
        return;
    }
    let mut game = SnakeGame::new(12, 8).expect("valid board");
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    println!("ASCII Snake — enter w/a/s/d (or empty to continue), q to quit.");
    loop {
        print!("{game}score={} > ", game.score);
        let _ = stdout.flush();
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        match line.trim().to_ascii_lowercase().as_str() {
            "q" => break,
            "w" => game.steer(Dir::Up),
            "s" => game.steer(Dir::Down),
            "a" => game.steer(Dir::Left),
            "d" => game.steer(Dir::Right),
            "" => {}
            other => {
                println!("unknown command {other:?} (use w/a/s/d/q)");
                continue;
            }
        }
        match game.tick() {
            Ok(step) => match step.status {
                GameStatus::Running => {}
                GameStatus::Won => {
                    println!("{game}YOU WIN! score={}", step.score);
                    break;
                }
                GameStatus::CrashedWall => {
                    println!("{game}CRASHED (wall)! score={}", step.score);
                    break;
                }
                GameStatus::CrashedSelf => {
                    println!("{game}CRASHED (self)! score={}", step.score);
                    break;
                }
            },
            Err(e) => {
                eprintln!("kernel error {e}");
                break;
            }
        }
    }
}
