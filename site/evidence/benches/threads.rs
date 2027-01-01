use swole::{bench, black_box};

#[bench]
fn fan_out() -> u64 {
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..4)
            .map(|t| s.spawn(move || (0..black_box(2000_u64)).map(|n| n ^ t).sum::<u64>()))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).sum()
    })
}

fn main() {
    swole::main();
}
