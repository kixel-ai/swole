use super::*;

const TIME: Duration = Duration::from_nanos(1);

#[test]
fn partitions_exactly_the_unconsumed_indices() {
	for n in 1..=32 {
		for workers in 1..=n + 1 {
			Iterations::verify(&Arc::default(), n, |mut iterations| {
				assert_eq!(iterations.next(), Some(0));
				assert_eq!(iterations.remaining(), n - 1);
				let shares: Vec<_> = iterations.split(workers as usize).collect();
				assert_eq!(shares.len(), workers as usize);
				for (worker, share) in shares.iter().enumerate() {
					let expected = (worker as u64..n - 1).step_by(workers as usize).count();
					assert_eq!(share.remaining(), expected as u64);
				}
				assert!(shares.into_iter().flatten().eq(1..n));
				TIME
			})
			.unwrap();
		}
	}
}

#[test]
fn workers_must_consume_all_their_shares() {
	let run = |limit| {
		Iterations::verify(&Arc::default(), 7, |iterations| {
			let mut shares = iterations.split(2);
			let first = shares.next().unwrap();
			let second = shares.next().unwrap();
			let worker = std::thread::spawn(move || second.take(limit).collect::<Vec<_>>());
			assert!(first.eq(0..4));
			assert_eq!(worker.join().unwrap().len(), limit);
			TIME
		})
	};
	assert_eq!(run(3), Ok(TIME));
	assert_eq!(run(2).unwrap_err(), "expected 7 iterations, ran 6");
}

#[test]
fn assigning_or_reading_a_count_does_not_run_it() {
	let error = Iterations::verify(&Arc::default(), 5, |iterations| {
		assert_eq!(iterations.remaining(), 5);
		let mut shares = iterations.split(3);
		assert!(shares.nth(1).unwrap().eq(2..4));
		TIME
	})
	.unwrap_err();
	assert_eq!(error, "expected 5 iterations, ran 2");
}

#[test]
#[should_panic(expected = "cannot split iterations among zero workers")]
fn refuses_no_workers() {
	let _ = Iterations::verify(&Arc::default(), 1, |iterations| {
		drop(iterations.split(0));
		TIME
	});
}
