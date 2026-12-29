use swole::bench;
#[bench] fn derived() -> Vec<u8> { vec![0; if env!("IS_PROBE") == "true" { 8 } else { 64 }] }
fn main() { swole::main() }
