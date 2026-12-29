use super::*;

#[test]
fn worker_invariant_failures_keep_the_source_location() {
	// The worker hook exits immediately. Run it in a child of the test harness.
	const CHILD: &str = "SWOLE_TEST_WORKER_PANIC";
	if std::env::var_os(CHILD).is_some() {
		install_panic_hook();
		Cpuid::default().flat(0);
		return;
	}
	let out = Command::new(std::env::current_exe().unwrap())
		.args(["--exact", std::thread::current().name().unwrap()])
		.env(CHILD, "1")
		.output()
		.unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert_eq!(out.status.code(), Some(125), "{stderr}");
	assert!(
		stderr.contains("panicked at ") && stderr.contains("swolesim/mod.rs:"),
		"{stderr}"
	);
	assert!(
		stderr.contains("CPUID leaf 0x0 is not flat") && !stderr.contains("hint:"),
		"{stderr}"
	);
}

#[test]
fn only_measuring_images_must_share_one_libc() {
	let mut images = ["static", "build-id deadbeef"].map(|libc| Report {
		libc: libc.to_owned(),
		..Default::default()
	});
	images[1].dumps.push(Dump::default());
	assert_eq!(measured_libc(&images).unwrap().as_deref(), Some("build-id deadbeef"));
	images[0].dumps.push(Dump::default());
	assert!(measured_libc(&images).unwrap_err().contains("different libc builds"));
}

/// What glibc's `handle_intel` reads for a cache level and type through leaf 0x4 (0 past the
/// last), enumerating until a null type as it does, and its size in bytes.
fn intel(cpu: &Cpuid, level: u32, kind: u32) -> u32 {
	for sub in 0.. {
		let [a, b, c, _] = cpu.get(4, sub);
		if a & 0x1f == 0 {
			return 0;
		}
		if (a >> 5) & 7 == level && (a & 0x1f == kind || level > 1) {
			return ((b >> 22) + 1) * (((b >> 12) & 0x3ff) + 1) * ((b & 0xfff) + 1) * (c + 1);
		}
	}
	unreachable!()
}

/// glibc's `handle_amd` sizes from `0x8000_001d`, and from the legacy leaves before it.
fn amd(cpu: &Cpuid, sub: u32) -> u32 {
	let [_, b, c, _] = cpu.get(0x8000_001d, sub);
	if c == 0 {
		return 0;
	}
	((b >> 22) + 1) * ((b & 0xfff) + 1) * (c + 1)
}

fn synthesized() -> Cpuid {
	Cpuid(cache_leaves().into_iter().collect())
}

#[test]
fn cache_leaves_describe_the_simulated_caches() {
	let cpu = synthesized();
	let (l1, ll) = (sim::L1.0, sim::LL.0);
	// Leaf 0x2's single round defers to leaf 0x4.
	assert_eq!(cpu.get(2, 0)[0] & 0xff, 1);
	assert_eq!(cpu.get(2, 0)[0] >> 8 & 0xff, 0xff);
	assert_eq!(
		[
			intel(&cpu, 1, 1),
			intel(&cpu, 1, 2),
			intel(&cpu, 2, 3),
			intel(&cpu, 3, 3)
		],
		[l1, l1, ll, 0]
	);
	assert_eq!(
		[amd(&cpu, 0), amd(&cpu, 1), amd(&cpu, 2), amd(&cpu, 3)],
		[l1, l1, ll, 0]
	);
	let [_, _, l1d, l1i] = cpu.get(0x8000_0005, 0);
	assert_eq!(
		[l1d >> 24 << 10, l1i >> 24 << 10, l1d >> 16 & 0xff, l1d & 0xff],
		[l1, l1, sim::L1.1, 64]
	);
	let [_, _, l2, l3] = cpu.get(0x8000_0006, 0);
	assert_eq!([l2 >> 16 << 10, l2 >> 12 & 0xf, l2 & 0xff, l3], [ll, 8, 64, 0]);
	// No sharing, so no thread count divides a threshold.
	assert_eq!(cpu.get(4, 2)[0] >> 14 & 0xfff, 0);
	assert_eq!(cpu.get(4, 0)[2] + 1, l1 / 64 / sim::L1.1);
}

#[test]
fn indexed_leaves_read_zero_past_their_last_subleaf() {
	let cpu = synthesized();
	assert_eq!(cpu.get(4, 3), [0; 4]);
	assert_eq!(cpu.get(0x8000_001d, 64), [0; 4]);
	assert_eq!(cpu.get(0x8000_0006, 5), cpu.get(0x8000_0006, 0));
	assert_eq!(cpu.get(0x1234, 0), [0; 4]);
}

#[test]
fn host_leaves_keep_flat_and_indexed_apart() {
	assert_eq!(leaf_from(vec![[1, 2, 3, 4]; 64]), Leaf::Flat([1, 2, 3, 4]));
	let mut subs = vec![[0; 4]; 64];
	subs[0] = [1, 0, 0, 0];
	subs[2] = [2, 0, 0, 0];
	assert_eq!(leaf_from(subs), Leaf::Indexed(vec![[1, 0, 0, 0], [0; 4], [2, 0, 0, 0]]));
}

#[test]
fn guest_cpuid_is_described_with_synthesized_cache_leaves() {
	let cpu = cpuid();
	assert_eq!(cpu.get(4, 0), synthesized().get(4, 0));
	let text = cpu_description(&cpu);
	assert!(text.contains("00000004.2 "), "{text}");
	assert!(!text.contains("00000004.3 "), "{text}");
	let [_, b, c, d] = cpu.get(0, 0);
	if [b, d, c] == vendor(b"AuthenticAMD") {
		assert!(cpu.get(0x8000_0000, 0)[0] >= 0x8000_001d);
		assert_ne!(cpu.get(0x8000_0001, 0)[2] & 1 << 22, 0);
	}
}

/// Every feature bit the guest's CPUID clears is one `sim` names when the host has it, so a
/// benchmark gated on it is skipped with its reason rather than vanishing unexplained.
#[test]
fn every_hidden_feature_is_named() {
	for (leaf, sub, regs) in [(1, 0, &[2][..]), (7, 0, &[1, 2, 3]), (7, 1, &[0, 3])] {
		let kept = pinned(leaf, sub, [u32::MAX; 4]);
		for &reg in regs {
			for bit in (0..32).filter(|bit| kept[reg] >> bit & 1 == 0) {
				assert!(
					crate::fingerprint::FEATURES
						.iter()
						.any(|&(_, l, s, r, b)| (l, s, r, b) == (leaf, sub, reg, bit)),
					"CPUID {leaf:#x}.{sub} register {reg} bit {bit} is hidden but unnamed"
				);
			}
		}
	}
}

#[test]
fn mbx_worker_reserves_one_cpu() {
	let command = worker_command(Path::new("/bin/swole"), Some(Path::new("/bin/mbx")));
	let args: Vec<_> = command
		.get_args()
		.map(|arg| arg.to_string_lossy().into_owned())
		.collect();
	assert_eq!(
		args,
		vec!["reserve", "--cpus", "1", "--", "/bin/swole", GRANTED, WORKER]
	);
}
