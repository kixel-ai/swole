use swole::bench;

#[bench(args = [16, 4096], setup = |n| vec![1_u8; n])]
fn sum(data: &[u8]) -> u64 {
    data.iter().map(|&byte| u64::from(byte)).sum()
}

fn main() {
    swole::main();
}
