// benches/log.rs
use std::hint::black_box; // also re-exported as swole::black_box
use swole::bench;

const LEVELS: &str = "INFO\nwarn\nError\n";
const REPEATS: usize = 256;

fn make_log() -> String {
    LEVELS.repeat(REPEATS)
}

#[bench(setup = make_log, bytes = LEVELS.len() * REPEATS)]
fn errors(log: &str) -> usize {
    let target = black_box("error");
    log.lines().filter(|line| line.eq_ignore_ascii_case(target)).count()
}

fn main() {
    swole::main();
}
