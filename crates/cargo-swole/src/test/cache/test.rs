use super::*;

#[test]
fn concurrent_manifest_updates_preserve_predictions() {
	let dir = crate::cargo::Scratch::create().unwrap();
	let open = || Store::bounded(dir.0.clone(), CAP, FRESH);
	let key = Key::new("task", &[], Default::default(), Default::default());
	let start = std::sync::Barrier::new(PREDICTIONS);
	// Independent runs share a cache directory and a task, but observe different inputs.
	std::thread::scope(|scope| {
		for n in 0..PREDICTIONS {
			let (start, key) = (&start, &key);
			let store = open();
			scope.spawn(move || {
				let input = Input {
					path: format!("{WORKSPACE}/input"),
					seen: format!("file:{n}"),
				};
				start.wait();
				store.store(key, &[input], &[n.to_string()], Duration::ZERO).unwrap();
			});
		}
	});
	let reader = open();
	for n in 0..PREDICTIONS {
		let hit = reader
			.lookup(&key, |_| Some(format!("file:{n}")), |_, lines| Some(lines.to_vec()))
			.unwrap();
		assert_eq!(hit, Some(vec![n.to_string()]));
	}
}
