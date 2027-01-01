use swole::bench;

#[bench]
fn checksum() -> u32 {
    [1_u32, 2, 3, 4].iter().sum()
}

fn main() {
    swole::main();
}
