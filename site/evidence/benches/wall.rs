// The same function under Criterion, for the A/A comparison.
use criterion::{Criterion, criterion_group, criterion_main};
use std::hint::black_box;

fn errors(log: &str) -> usize {
    let target = black_box("error");
    log.lines().filter(|line| line.eq_ignore_ascii_case(target)).count()
}

fn bench(c: &mut Criterion) {
    let log = "INFO\nwarn\nError\n".repeat(256);
    c.bench_function("errors", |b| b.iter(|| errors(black_box(&log))));
}

criterion_group!(benches, bench);
criterion_main!(benches);
