//! Builds preload.rs, the libraries swole preloads into a timed process, on macOS
//! interpose.rs, the one it inserts into an allocation pass, and test_interpose.rs, the one
//! `swole test` inserts into a test, which swole embeds: each is a cdylib, which Cargo cannot build
//! as a dependency of a binary.

use std::path::PathBuf;
use std::process::Command;

/// Each library swole embeds, and the cfgs it is built with: the one that only counts threads, and
/// that one also counting heap allocations, for `bench`'s allocation pass, which macOS builds from
/// interpose.rs instead.
const LIBRARIES: [(&str, &[&str]); 2] = [
	("threads.so", &["--cfg=threads"]),
	("heap-threads.so", &["--cfg=heap", "--cfg=threads"]),
];

fn main() {
	println!("cargo::rustc-check-cfg=cfg(swole_supported)");
	for source in [
		"preload.rs",
		"allocs.rs",
		"test_shim.rs",
		"interpose.rs",
		"test_interpose.rs",
		"mapped_libc.rs",
		"pinned.rs",
		"lock.rs",
	] {
		println!("cargo::rerun-if-changed={source}");
	}
	let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
	let target = std::env::var("TARGET").expect("Cargo sets TARGET");
	let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
	// Each library to build: its name, its source, and the flags it takes beyond the shared ones.
	let mut builds: Vec<(&str, &str, Vec<&str>)> = Vec::new();
	let empty = |name: &str| std::fs::write(out.join(name), []).expect("OUT_DIR is writable");
	if matches!(
		target.as_str(),
		"x86_64-unknown-linux-gnu" | "aarch64-unknown-linux-gnu"
	) {
		builds.push((
			"test-preload.so",
			"preload.rs",
			vec!["-Clinker=rust-lld", "-Clinker-flavor=ld.lld", "--cfg=test_shim"],
		));
	} else {
		empty("test-preload.so");
	}
	match target.as_str() {
		"x86_64-unknown-linux-gnu" => {
			for (name, cfgs) in LIBRARIES {
				// Nothing of where it was built may enter its bytes: no debug info, and the
				// toolchain's own lld rather than the host's C compiler, which may add a search path
				// of the build's, as Nix's does.
				let args = [&["-Clinker=rust-lld", "-Clinker-flavor=ld.lld"], cfgs].concat();
				builds.push((name, "preload.rs", args));
			}
		}
		// macOS's `bench` inserts the interposer into its allocation pass, which counts threads
		// too, and `test` inserts its own, apart, so the allocation series keep their names.
		target if target.ends_with("-apple-darwin") => {
			const INTERPOSED: &str = "heap-threads.so";
			for (name, _) in LIBRARIES {
				if name != INTERPOSED {
					empty(name);
				}
			}
			builds.push((INTERPOSED, "interpose.rs", Vec::new()));
			builds.push(("test-interpose.dylib", "test_interpose.rs", Vec::new()));
		}
		// `test` and wall-clock `bench` can run without a preload. `sim` requires the x86_64 CPU
		// fingerprint; Windows has wall-clock `bench` alone.
		"aarch64-unknown-linux-gnu" | "x86_64-pc-windows-msvc" => {
			for (name, _) in LIBRARIES {
				empty(name);
			}
		}
		// Every other target leaves swole_supported unset, so the binaries fail with their own
		// compile_error!, which crabx's pipeline reads as the target ruled out.
		_ => return,
	}
	// The builds are independent, so they run at once; their output is read in order, so the
	// warnings Cargo shows come out the same every run.
	let (rustc, target, out) = (&rustc, &target, &out);
	let outputs = std::thread::scope(|scope| {
		let running: Vec<_> = builds
			.iter()
			.map(|(name, source, args)| {
				// Each thread reads its own child's pipes, so a full pipe never stalls it.
				scope.spawn(move || {
					Command::new(rustc)
						.args([
							"--crate-type=cdylib",
							"--crate-name=swole_preload",
							"--edition=2024",
							"-Cpanic=abort",
							"-Copt-level=3",
							"-Cstrip=debuginfo",
							"--error-format=short",
							"--target",
							target,
						])
						.args(args)
						.arg("-o")
						.arg(out.join(name))
						.arg(source)
						.output()
						.expect("rustc runs")
				})
			})
			.collect();
		running
			.into_iter()
			.map(|thread| thread.join().expect("rustc's output is read"))
			.collect::<Vec<_>>()
	});
	for ((name, source, _), output) in builds.iter().zip(outputs) {
		let stderr = String::from_utf8_lossy(&output.stderr);
		assert!(
			output.status.success(),
			"building {source} as {name} failed ({}):\n{stderr}",
			output.status
		);
		// Cargo hides a build script's output, and shows its warnings only in swole's own
		// workspace, where `just test` and `just clippy` fail on them.
		for line in stderr.lines().filter(|line| !line.ends_with("emitted")) {
			println!("cargo::warning={name}: {line}");
		}
	}
	println!("cargo::rustc-cfg=swole_supported");
}
