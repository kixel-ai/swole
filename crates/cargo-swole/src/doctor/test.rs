use super::*;

fn host(paranoid: Option<i32>, perfmon: bool, why: &str) -> perf::Host {
	perf::Host {
		paranoid,
		perfmon,
		pmus: Vec::new(),
		perf: Err(why.to_owned()),
	}
}

fn exe(grant: &str) -> Executable {
	Executable {
		path: PathBuf::from(grant),
		perfmon: false,
		grant: PathBuf::from(grant),
		note: None,
	}
}

#[test]
fn a_paranoid_kernel_denies_every_counter_and_says_how_to_grant_each() {
	let host3 = host(Some(3), false, "above 2");
	let swole = exe("/usr/bin/swole");
	let counted = bench_counters(&host3, &swole, true);
	let sampled = sampling(&host3, &swole, Err(perf::Unsampled::Denied("denied".to_owned())));
	// Each needs its own level: user space's counters 2, sampling whole CPUs 0.
	for (check, level) in [(&counted, 2), (&sampled, 0)] {
		assert_eq!(check.state, State::Denied, "{check:?}");
		assert_eq!(
			check.fix,
			["sudo setcap cap_perfmon=ep /usr/bin/swole".to_owned(), paranoid(level)],
			"{check:?}"
		);
	}
	assert!(counted.detail.contains("above 2"), "{counted:?}");
	// With the capability, or no perf events at all, no setting grants them.
	for host in [host(Some(3), true, "no PMU"), host(None, false, "no perf events")] {
		for check in [
			bench_counters(&host, &swole, true),
			sampling(&host, &swole, Err(perf::Unsampled::Unsupported("no PMU".to_owned()))),
		] {
			assert_eq!(check.state, State::Unsupported, "{check:?}");
			assert!(check.fix.is_empty(), "{check:?}");
		}
	}
	// A target swole counts nothing on, as aarch64 Linux, is unsupported however paranoid.
	let elsewhere = bench_counters(&host3, &swole, false);
	assert_eq!(elsewhere.state, State::Unsupported, "{elsewhere:?}");
	assert!(elsewhere.fix.is_empty(), "{elsewhere:?}");
}

// A host that already grants sampling, yet refuses it, as a default Podman container's seccomp
// does: no setting is left to suggest, so the check cannot say denied.
#[cfg(not(windows))]
#[test]
fn a_refusal_the_host_already_grants_is_indeterminate() {
	let swole = exe("/usr/bin/swole");
	for granted in [host(Some(0), false, "paranoid 0"), host(Some(2), true, "CAP_PERFMON")] {
		let sampled = sampling(
			&granted,
			&swole,
			Err(perf::Unsampled::Denied(
				"Operation not permitted (os error 1)".to_owned(),
			)),
		);
		assert_eq!(sampled.state, State::Indeterminate, "{sampled:?}");
		assert!(sampled.fix.is_empty(), "{sampled:?}");
		assert!(
			sampled.detail.contains("(Operation not permitted (os error 1))"),
			"{sampled:?}"
		);
	}
}

#[test]
fn cargo_swole_is_told_to_grant_and_run_swole() {
	let mut cargo = exe("/usr/bin/cargo-swole");
	cargo.grant = PathBuf::from("/usr/bin/swole");
	assert_eq!(
		cargo.grant(),
		["sudo setcap cap_perfmon=ep /usr/bin/swole, then run `swole`, not `cargo swole`"]
	);
}

#[test]
fn a_nix_store_executable_is_granted_through_a_wrapper() {
	let fix = exe("/nix/store/abc-swole/bin/swole").grant();
	assert!(fix[0].contains("security.wrappers.swole"), "{fix:?}");
	assert!(!fix[0].contains("setcap"), "{fix:?}");
}

#[test]
fn off_linux_objdump_is_unsupported_with_nothing_to_install() {
	let check = objdump(false);
	assert_eq!(check.state, State::Unsupported, "{check:?}");
	assert!(check.fix.is_empty(), "{check:?}");
	assert!(check.detail.contains("Linux alone"), "{check:?}");
}

#[test]
fn hidden_cpu_features_degrade_sim_with_nothing_to_grant() {
	assert_eq!(hidden(&[]).state, State::Available);
	let check = hidden(&["sha", "gfni"]);
	assert_eq!(check.state, State::Unsupported);
	assert!(check.detail.contains("sha, gfni"), "{check:?}");
	assert!(check.fix.is_empty());
}

#[test]
fn hints_and_documents_only_what_is_not_available() {
	let available = hidden(&[]);
	let checks = [available, hidden(&["sha"])];
	// Nothing a host grants changes what SwoleSim hides, so no hint.
	assert_eq!(hint(&checks), None);
	// Denied by `perf_event_paranoid`.
	let counted = bench_counters(&host(Some(3), false, "above 2"), &exe("/usr/bin/swole"), true);
	let hint = hint(&[checks[1].clone(), counted]).unwrap();
	assert!(hint.starts_with("hint: "), "{hint}");
	assert!(hint.contains("(bench_counters denied)"), "{hint}");
	assert!(hint.contains("`swole doctor`"), "{hint}");
	let document = document(None, &checks);
	assert_eq!(document["schema_version"], 3);
	assert_eq!(document["degraded"], json!(["sim_cpu_features"]));
	assert_eq!(document["checks"][1]["state"], "unsupported");
	assert!(document.get("executable").is_none(), "{document}");
	let exe = exe("/usr/bin/swole");
	assert_eq!(
		super::document(Some(&exe), &checks)["executable"],
		json!({ "path": "/usr/bin/swole", "cap_perfmon": false })
	);
}
