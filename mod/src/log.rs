//! The map's lines in the game's log (the original used the game's `log` crate): stderr, which
//! the launcher keeps in the game's log.
pub fn warn(line: &str) {
    eprintln!("[worldmap] WARN {line}");
}

pub fn info(line: &str) {
    eprintln!("[worldmap] INFO {line}");
}
