use std::sync::Mutex;
use swole::{bench, black_box};

#[bench]
fn fan_out() -> u64 {
    let total = Mutex::new(0_u64);
    std::thread::scope(|s| {
        for t in 0..4_u64 {
            let total = &total;
            s.spawn(move || {
                for chunk in 0..64_u64 {
                    let sum: u64 = (0..black_box(1_000_u64)).map(|n| (n + chunk) ^ t).sum();
                    *total.lock().unwrap() += sum;
                }
            });
        }
    });
    total.into_inner().unwrap()
}

fn main() {
    swole::main();
}
