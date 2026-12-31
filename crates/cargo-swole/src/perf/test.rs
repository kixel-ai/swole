use super::*;

#[cfg(target_os = "linux")]
#[test]
fn probe_fits_the_same_group_beside_a_flexible_cpu_event() {
	use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

	std::thread::spawn(|| {
		let Ok(pmu) = Pmu::find() else { return };
		let cpu = pmu.cpus[0];
		let branches = Event::new(&pmu, "branches", 4);
		let blocker = match traced(&branches.attr(false), cpu as i32) {
			Ok(fd) => fd,
			Err(err) if unsupported(&err) || matches!(err.raw_os_error(), Some(EACCES | EPERM)) => return,
			Err(err) => panic!("cannot open a flexible CPU-wide counter: {err}"),
		};
		// SAFETY: the kernel returned a new descriptor, which nothing else owns.
		let blocker = unsafe { OwnedFd::from_raw_fd(blocker) };
		pin(&[cpu]).unwrap();
		// More counters than any PMU holds.
		let most = 32;
		let group = vec![branches; most];
		let fits = |n| match trial(&group[..n]) {
			Ok(fits) => fits,
			Err(err) if unsupported(&err) => false,
			Err(err) => panic!("cannot probe {n} branch counters: {err}"),
		};
		let slots = (1..=most).take_while(|&n| fits(n)).count();
		assert!(slots > 0 && slots < most, "probed {slots} branch counters");
		// SAFETY: the kernel returned this perf descriptor, and the flag is an integer.
		let enabled = unsafe { ioctl(blocker.as_raw_fd(), PERF_EVENT_IOC_ENABLE, 0) };
		assert_eq!(enabled, 0, "{}", std::io::Error::last_os_error());
		let still_fits = fits(slots);
		drop(blocker);
		assert!(
			still_fits,
			"a flexible CPU-wide event changed the fit of {slots} counters"
		);
	})
	.join()
	.unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn classifies_ring_mlock_permission_as_denied() {
	assert!(matches!(
		Sampling::ring_error("EPERM: mlock limit".into()),
		Unsampled::Mlock(_)
	));
	assert!(matches!(
		Sampling::ring_error("cannot map".into()),
		Unsampled::Unsupported(_)
	));
}

#[cfg(target_os = "linux")]
#[test]
fn explains_ring_mlock_denial_separately_from_perf_permissions() {
	let why = Unsampled::Mlock("EPERM: mlock limit".into()).why();
	assert!(why.contains("kernel.perf_event_mlock_kb"), "{why}");
}

#[cfg(target_os = "linux")]
#[test]
fn says_why_precise_cycles_cannot_be_sampled() {
	let refused = |errno| Sampling::refused(&std::io::Error::from_raw_os_error(errno), "cpu_core");
	// A host that lets a user sample only their own processes, and no CPU whole.
	for errno in [EACCES, EPERM] {
		let denied = refused(errno);
		assert!(matches!(denied, Unsampled::Denied(_)), "{denied:?}");
		let why = denied.why();
		assert!(
			why.starts_with("sampling cycles:pp needs kernel.perf_event_paranoid at most 0 or CAP_PERFMON"),
			"{why}"
		);
	}
	// A PMU with no precise sampling, as a VM's, refuses it as an event it lacks.
	for errno in [ENOENT, EOPNOTSUPP, EINVAL] {
		let Unsampled::Unsupported(why) = refused(errno) else {
			panic!("{:?}", refused(errno))
		};
		assert!(why.starts_with("PMU cpu_core takes no precise samples"), "{why}");
	}
	let Unsampled::Unsupported(why) = refused(16) else {
		panic!("{:?}", refused(16))
	};
	assert!(why.starts_with("cannot sample cycles:pp: "), "{why}");
}

#[test]
fn reads_and_writes_a_cpu_list() {
	assert_eq!(cpus("0-3,8,10-11\n").unwrap(), [0, 1, 2, 3, 8, 10, 11]);
	assert_eq!(cpus("").unwrap(), Vec::<usize>::new());
	assert!(cpus("0-x").is_err());
	assert_eq!(list(&[0, 1, 2, 3, 8, 10, 11]), "0-3,8,10-11");
	assert_eq!(list(&[]), "");
}

#[test]
fn reads_each_usage_a_harness_prints() {
	let unix = Usage::parse("1 2 3 - 5 6 7").unwrap();
	assert_eq!((unix.user_ns, unix.minor_faults, unix.major_faults), (1, None, Some(5)));
	let names: Vec<_> = unix.measures(1).into_iter().map(|measure| measure.name).collect();
	assert!(!names.iter().any(|name| name == "minor faults"), "{names:?}");
	assert_eq!(Usage::left_out(&unix.measures(1)), ["minor faults"]);
	let mut total = Usage::parse("1 2 3 4 5 6 7").unwrap();
	assert!(Usage::left_out(&total.measures(1)).is_empty());
	total.add(&unix);
	assert_eq!(total.minor_faults, None);
	let wrapped = Usage::parse(&format!("1 2 3 {} 5 6 7", u64::MAX - 2)).unwrap();
	assert_eq!(wrapped.minor_faults, None);
	let windows = Usage::parse("windows 1 2 3 4 5").unwrap();
	assert_eq!((windows.max_rss, windows.windows), (3, Some((4, 5))));
	assert!(Usage::left_out(&windows.measures(1)).is_empty());
	// Only a Unix record's minor faults may be unknown, and each record has its own arity.
	for fields in [
		"windows 1 2 3 4",
		"windows 1 2 3 4 5 6",
		"windows 1 2 3 - 5",
		"1 2 3 4 5 6",
		"1 2 - 4 5 6 7",
		"1 - 3 4 5 6 7",
		"1 2 3 4 5 6 7 8",
	] {
		assert!(Usage::parse(fields).is_err(), "{fields}");
	}
}

#[test]
fn reads_what_a_harness_counted() {
	let readings = |s: &str, n| readings(s.as_bytes(), n, &mut Default::default());
	let libc = "glibc 2.44 (build-id 133180439d23)";
	let out = format!(
		"swole libc {libc}\nswole threaded a.rs::g\nswole counted 4096 9 a.rs::f[1 2]\nswole ran a.rs::f[1 2]\nown \
		 output\nswole counted 12 0 a.rs::g\n"
	);
	assert_eq!(
		readings(&out, 2).unwrap(),
		[
			Reading {
				name: "a.rs::f[1 2]".to_owned(),
				values: vec![4096, 9],
				threaded: false,
				libc: Some(libc.to_owned()),
			},
			Reading {
				name: "a.rs::g".to_owned(),
				values: vec![12, 0],
				threaded: true,
				libc: Some(libc.to_owned()),
			}
		]
	);
	// A threaded case's harness reads no counters, and says it was threaded.
	assert_eq!(
		readings("\nswole libc static\nswole threaded a.rs::h\nswole ran a.rs::h\n", 2).unwrap(),
		[Reading {
			name: "a.rs::h".to_owned(),
			values: Vec::new(),
			threaded: true,
			libc: Some("static".to_owned()),
		}]
	);
	assert!(readings("swole counted 1 a.rs::f\n", 2).is_err());
	assert!(readings("swole counted x 1 a.rs::f\n", 2).is_err());
	assert!(readings("swole counted 1 2\n", 2).is_err());
}

#[test]
fn libc_identity_is_order_independent_and_conflicts_fail_closed() {
	let readings = |s: &str| readings(s.as_bytes(), 1, &mut Default::default());
	let out = "swole counted 7 a.rs::f\nswole libc static\n";
	assert_eq!(readings(out).unwrap()[0].libc.as_deref(), Some("static"));
	let err = readings("swole libc static\nswole libc glibc 2.44 (build-id 133180439d23)\n").unwrap_err();
	assert!(err.contains("conflicting libc"), "{err}");
}

#[test]
fn a_count_holds_each_counter_a_call_and_instructions_a_cycle() {
	let pmu = Pmu {
		name: "cpu".to_owned(),
		extended: 0,
		cpus: vec![0],
	};
	let events: Vec<Event> = EVENTS
		.iter()
		.map(|&(name, config)| Event::new(&pmu, name, config))
		.collect();
	let shown = |values: &[u64]| -> Vec<(String, f64)> {
		measures(&events, values, 2)
			.into_iter()
			.map(|measure| (measure.name, measure.value))
			.collect()
	};
	let named = |pairs: &[(&str, f64)]| -> Vec<(String, f64)> {
		pairs.iter().map(|&(name, value)| (name.to_owned(), value)).collect()
	};
	assert_eq!(
		shown(&[300, 100, 40, 4, 2]),
		named(&[
			("instructions:u", 150.0),
			("cycles:u", 50.0),
			("branches:u", 20.0),
			("branch-misses:u", 2.0),
			("cache-misses:u", 1.0),
			("IPC:u", 3.0),
		])
	);
	// No cycle counted, no ratio: it is left out of the count, not infinite.
	assert!(!shown(&[300, 0, 40, 4, 2]).iter().any(|(name, _)| name == "IPC:u"));
	assert!(derived("IPC:u") && !derived("cycles:u"));
}

#[test]
fn every_event_counts_user_space_alone_in_one_group_opened_stopped() {
	let pmu = Pmu {
		name: "cpu_core".to_owned(),
		extended: 4,
		cpus: vec![0],
	};
	let event = Event::new(&pmu, "cycles", 0);
	assert_eq!(event.name, "cycles:u");
	// Of the performance cores' PMU, on a hybrid host.
	assert_eq!(event.config, 4 << PERF_PMU_TYPE_SHIFT);
	for every_thread in [false, true] {
		let attr = event.attr(every_thread);
		assert_eq!(attr.kind, PERF_TYPE_HARDWARE);
		assert_eq!(
			attr.flags & (DISABLED | EXCLUDE_KERNEL | EXCLUDE_HV),
			DISABLED | EXCLUDE_KERNEL | EXCLUDE_HV
		);
		assert_eq!(attr.flags & INHERIT_THREADS != 0, every_thread);
	}
}

#[cfg(target_os = "linux")]
#[test]
fn arm_core_pmus_count_only_on_their_allowed_cpus() {
	let dir = crate::cargo::Scratch::create().unwrap();
	let device = |name: &str, kind: &str, file: &str, list: &str| {
		let path = dir.0.join(name);
		std::fs::create_dir(&path).unwrap();
		std::fs::write(path.join("type"), kind).unwrap();
		std::fs::write(path.join(file), list).unwrap();
	};
	device("arm_cmn_0", "8", "cpumask", "0");
	device("armv8_pmuv3_0", "7", "cpus", "0-3\n");
	let pmu = Pmu::find_in(&dir.0, vec![1, 3], |_| None).unwrap();
	assert_eq!(pmu.name, "armv8_pmuv3_0");
	assert_eq!(pmu.cpus, [1, 3]);
	assert_eq!(Event::new(&pmu, "instructions", 1).attr(false).config, 1);

	device("armv8_pmuv3_1", "9", "cpus", "4-7");
	let capacity = |cpu| Some(if cpu < 4 { 512 } else { 1024 });
	for allowed in [vec![1, 3, 4, 6], vec![0, 1, 3, 6, 7]] {
		let pmu = Pmu::find_in(&dir.0, allowed.clone(), capacity).unwrap();
		assert_eq!(pmu.name, "armv8_pmuv3_1");
		assert_eq!(pmu.cpus, allowed[allowed.len() - 2..]);
		assert_eq!(Event::new(&pmu, "instructions", 1).attr(false).config, (9 << 32) | 1);
	}
	// Restricting affinity does not turn two hardware PMUs into a generic one.
	let pmu = Pmu::find_in(&dir.0, vec![0], capacity).unwrap();
	assert_eq!(pmu.cpus, [0]);
	assert_eq!(pmu.extended, 7);
	let pmu = Pmu::find_in(&dir.0, vec![2, 4, 6], |_| None).unwrap();
	assert_eq!(pmu.cpus, [4, 6]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_vm_without_a_core_pmu_still_probes_generic_instructions() {
	let dir = crate::cargo::Scratch::create().unwrap();
	let pmu = Pmu::find_in(&dir.0, vec![2, 4], |_| None).unwrap();
	assert_eq!(pmu.name, "cpu");
	assert_eq!(pmu.cpus, [2, 4]);
	let event = Event::new(&pmu, "instructions", 1).attr(false);
	assert_eq!((event.kind, event.config), (PERF_TYPE_HARDWARE, 1));
	assert!(refused(&std::io::Error::from_raw_os_error(ENOENT)).contains("VM without its PMU"));
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
#[test]
fn arm_counters_never_enable_precise_sampling() {
	let Err(Unsampled::Unsupported(why)) = Sampling::precise() else {
		panic!("Arm cannot provide Intel PEBS or AMD IBS");
	};
	assert!(why.contains("x86_64 Linux"), "{why}");
}
