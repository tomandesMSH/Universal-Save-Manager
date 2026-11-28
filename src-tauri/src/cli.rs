//! Headless entry points, used before the GUI starts:
//!
//!   usm launch <game> [-- <command...>]   snapshot, run, snapshot again
//!   usm snapshot <game> [label]           take one snapshot

use crate::launch;
use crate::plugin::Registry;
use crate::snapshot;

pub fn run(args: &[String]) -> Option<i32> {
    let cmd = args.first()?.as_str();
    if !matches!(cmd, "launch" | "snapshot") {
        return None;
    }
    let Some(game_id) = args.get(1) else {
        launch::log(&format!("`{cmd}` needs a game id"));
        return Some(2);
    };
    let reg = Registry::load();
    let game = match reg.game(game_id) {
        Ok(g) => g,
        Err(e) => {
            launch::log(&format!("{e:#}"));
            // Still start the game: a typo in the launch option mustn't
            // make it unplayable.
            if cmd == "launch" {
                if let Some(i) = args.iter().position(|a| a == "--") {
                    let rest = &args[i + 1..];
                    if let Some((exe, a)) = rest.split_first() {
                        return Some(std::process::Command::new(exe).args(a).status().ok().and_then(|s| s.code()).unwrap_or(1));
                    }
                }
            }
            return Some(2);
        }
    };
    Some(match cmd {
        "launch" => {
            let rest = match args.iter().position(|a| a == "--") {
                Some(i) => &args[i + 1..],
                None => &args[2..],
            };
            launch::wrap(game, rest)
        }
        _ => {
            let label = args.get(2..).map(|a| a.join(" ")).filter(|l| !l.is_empty());
            match snapshot::take(game, "manual", label.as_deref().unwrap_or("Snapshot from command line")) {
                Ok(s) => {
                    launch::log(&format!("{game_id}: snapshot {}", s.map(|s| s.short_id).unwrap_or_else(|| "skipped (no changes)".into())));
                    0
                }
                Err(e) => {
                    launch::log(&format!("{game_id}: {e:#}"));
                    1
                }
            }
        }
    })
}
