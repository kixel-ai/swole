use super::*;

#[test]
fn stack_limit_checks_the_launch_platform() {
	let check = stack();
	assert_eq!(check.name, "stack_limit");
	#[cfg(target_os = "linux")]
	assert!(matches!(check.state, State::Available | State::Denied), "{check:?}");
	#[cfg(target_os = "macos")]
	{
		assert!(matches!(check.state, State::Available | State::Denied), "{check:?}");
		assert!(check.detail.contains("ARG_MAX"), "{check:?}");
	}
	#[cfg(not(unix))]
	assert_eq!(check.state, State::Unsupported);
}

#[cfg(unix)]
#[test]
fn arg_max_must_hold_the_whole_padded_launch() {
	let launch = crate::bench::LAUNCH as libc::c_long;
	let probe = |limit| arg_max(Check::new("stack_limit", &["bench"], ""), limit);
	assert_eq!(probe(launch).state, State::Available);
	assert_eq!(probe(launch - 1).state, State::Denied);
	assert_eq!(probe(-1).state, State::Indeterminate);
}

#[cfg(target_os = "linux")]
#[test]
fn missing_pmu_and_missing_permissions_have_distinct_remedies() {
	let mut host = perf::Host {
		paranoid: Some(2),
		perfmon: false,
		pmus: vec!["software".to_owned()],
		perf: Err("VM without its PMU passed through".to_owned()),
	};
	let checks = timed(&host).unwrap();
	assert_eq!(checks[0].state, State::Unsupported);
	assert!(checks[0].detail.contains("PMU passed through"));
	assert!(checks[0].fix.is_empty());
	assert_eq!(document(None, &checks)["degraded"], json!(["bench_counters"]));
	host.paranoid = Some(3);
	host.perf = Err("above 2".to_owned());
	let checks = timed(&host).unwrap();
	assert_eq!(checks[0].state, State::Denied);
	assert!(checks[0].fix.contains(&paranoid(2)));
	assert!(hint(&checks).unwrap().contains("swole doctor"));
}

#[cfg(swole_sim)]
#[test]
fn arm_features_follow_each_guest_bit() {
	for (name, bit) in [
		("crc32", 7),
		("atomics", 8),
		("asimdrdm", 12),
		("sha3", 17),
		("asimddp", 20),
		("sha512", 21),
	] {
		for host in [0x32_11fbu64, 0x32_11fb ^ (1 << bit)] {
			let cpu = format!("hwcap: {host:016x}\nhwcap2: 0000000000000000\n");
			let hidden = crate::fingerprint::hidden_cpu_features(&cpu, &cpu);
			assert!(!hidden.contains(&name));
			assert!(simulator(&cpu).contains(&format!("AT_HWCAP {host:#x},")));
			let full = "hwcap: 00000000003211fb\n";
			assert_eq!(
				crate::fingerprint::hidden_cpu_features(full, &cpu).contains(&name),
				host & (1 << bit) == 0
			);
		}
	}
}

#[cfg(swole_sim)]
#[test]
fn simulator_names_what_the_fingerprint_pins() {
	let check = sim_cpu_features();
	for pinned in [crate::swolesim::BACKEND, crate::swolesim::POLICY] {
		assert!(check.detail.contains(pinned), "{check:?}");
	}
	#[cfg(target_arch = "aarch64")]
	{
		// SAFETY: getauxval only reads this process's own vector.
		let guest = unsafe { libc::getauxval(libc::AT_HWCAP) } & 0x32_11fb;
		let caps = format!(", AT_HWCAP {guest:#x}, AT_HWCAP2 0x0)");
		assert!(check.detail.contains(&caps), "{check:?}");
	}
	#[cfg(target_arch = "x86_64")]
	assert!(!check.detail.contains("AT_HWCAP"), "{check:?}");
}

/// Hiding the random sources is by design and hides no path an instruction set picks.
#[test]
fn hidden_random_sources_leave_the_cpu_available() {
	for random in [&["rdrand", "rdseed"][..], &["rng"]] {
		let check = hidden(random);
		assert_eq!(check.state, State::Available, "{check:?}");
		assert!(check.detail.contains(&random.join(", ")), "{check:?}");
	}
	assert_eq!(hidden(&["atomics", "rng"]).state, State::Unsupported);
}
