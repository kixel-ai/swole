use swole::bench;

#[bench]
fn parse() -> usize {
    std::fs::read_to_string("/etc/hostname").unwrap().len()
}

fn main() {
    swole::main();
}
