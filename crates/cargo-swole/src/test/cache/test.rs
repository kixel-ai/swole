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

#[test]
fn manifest_lock_is_released_while_sweep_runs() {
	let dir = crate::cargo::Scratch::create().unwrap();
	// A zero cap forces the manifest write itself to start a sweep.
	let mut store = Store::bounded(dir.0.clone(), 0, FRESH);
	store.on_sweep = Some(|store| {
		// Probe first so a regression fails immediately instead of hanging the second writer.
		let lock = std::fs::File::open(store.dir.join("manifests.lock")).unwrap();
		lock.try_lock().unwrap();
		let lock = crate::lifecycle::LockedFile::new(lock);
		drop(lock);
		let other = Store::bounded(store.dir.clone(), 0, FRESH);
		other.update_manifest("task", |current| {
			let mut manifest = current.unwrap();
			manifest.version += 1;
			manifest
		});
	});
	store.update_manifest("task", |_| TaskActionManifest {
		version: 1,
		task: "task".to_owned(),
		predictions: Vec::new(),
	});
	assert_eq!(store.manifest("task").unwrap().version, 2);
}
