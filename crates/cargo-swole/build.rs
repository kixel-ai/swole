//! Builds preload.rs, the library swole preloads into every counted process, on macOS
//! interpose.rs, the one it inserts into an allocation pass, and test_interpose.rs, the one
//! `swole test` inserts into a test, and on Windows inject.rs, the one it injects into an
//! allocation pass, which swole embeds: each is a cdylib, which Cargo cannot build as a dependency
//! of a binary.

use std::path::PathBuf;
use std::process::Command;

/// Each library swole embeds, and the cfgs it is built with: the whole library; the one that only
/// counts threads; and each of them also counting heap allocations, for the allocation pass beside
/// a count (`quick`'s and `sim`'s) and beside a time (`bench`'s), which macOS builds from
/// interpose.rs instead. The sim library also reports the loader of each Valgrind guest.
const LIBRARIES: [(&str, &[&str]); 5] = [
	("preload.so", &[]),
	("threads.so", &["--cfg=threads"]),
	("heap.so", &["--cfg=heap"]),
	("heap-threads.so", &["--cfg=heap", "--cfg=threads"]),
	("sim.so", &["--cfg=sim"]),
];

fn main() {
	println!("cargo::rustc-check-cfg=cfg(swole_supported)");
	for source in [
		"preload.rs",
		"allocs.rs",
		"trace.rs",
		"stat.rs",
		"test_shim.rs",
		"interpose.rs",
		"test_interpose.rs",
		"inject.rs",
		"mapped_libc.rs",
		"emulate.rs",
	] {
		println!("cargo::rerun-if-changed={source}");
	}
	let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
	let target = std::env::var("TARGET").expect("Cargo sets TARGET");
	let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
	let build = |name: &str, source: &str, args: &[&str]| {
		let output = Command::new(&rustc)
			.args([
				"--crate-type=cdylib",
				"--crate-name=swole_preload",
				"--edition=2024",
				"-Cpanic=abort",
				"-Copt-level=3",
				"-Cstrip=debuginfo",
				"--error-format=short",
				"--target",
				&target,
			])
			.args(args)
			.arg("-o")
			.arg(out.join(name))
			.arg(source)
			.output()
			.expect("rustc runs");
		let stderr = String::from_utf8_lossy(&output.stderr);
		assert!(
			output.status.success(),
			"building {source} as {name} failed ({}):\n{stderr}",
			output.status
		);
		// Cargo hides a build script's output, and shows its warnings only in swole's own
		// workspace, where `just check` fails on them.
		for line in stderr.lines().filter(|line| !line.ends_with("emitted")) {
			println!("cargo::warning={name}: {line}");
		}
	};
	let empty = |name: &str| std::fs::write(out.join(name), []).expect("OUT_DIR is writable");
	if matches!(
		target.as_str(),
		"x86_64-unknown-linux-gnu" | "aarch64-unknown-linux-gnu"
	) {
		build(
			"test-preload.so",
			"preload.rs",
			&["-Clinker=rust-lld", "-Clinker-flavor=ld.lld", "--cfg=test_shim"],
		);
	} else {
		empty("test-preload.so");
	}
	match target.as_str() {
		"x86_64-unknown-linux-gnu" => {
			for (name, cfgs) in LIBRARIES {
				// Its bytes enter the fingerprint, so nothing of where it was built may: no debug
				// info, and the toolchain's own lld rather than the host's C compiler, which may add
				// a search path of the build's, as Nix's does.
				let args = [&["-Clinker=rust-lld", "-Clinker-flavor=ld.lld"], cfgs].concat();
				build(name, "preload.rs", &args);
			}
		}
		// macOS's `bench` inserts the interposer into its allocation pass, which counts threads
		// too, and `test` inserts its own, apart, so the allocation series keep their names.
		target if target.ends_with("-apple-darwin") => {
			for (name, _) in LIBRARIES {
				if name != "heap-threads.so" {
					empty(name);
				}
			}
			build(LIBRARIES[3].0, "interpose.rs", &[]);
			build("test-interpose.dylib", "test_interpose.rs", &[]);
		}
		// Windows has `bench` alone too, whose allocation pass injects a library that counts
		// threads too. Linked by the toolchain's lld, with `raw-dylib` imports and no C runtime, so
		// it builds wherever the target's standard library is, as Linux's cross-clippy needs; and
		// reproducibly, since its hash names the allocation series.
		"x86_64-pc-windows-msvc" => {
			for (name, _) in LIBRARIES {
				if name != "heap-threads.so" {
					empty(name);
				}
			}
			build(
				LIBRARIES[3].0,
				"inject.rs",
				&[
					"-Clinker=rust-lld",
					"-Clinker-flavor=lld-link",
					"-Cdebuginfo=0",
					"-Clink-arg=/ENTRY:DllMain",
					"-Clink-arg=/NODEFAULTLIB",
					"-Clink-arg=/DEBUG:NONE",
					"-Clink-arg=/Brepro",
				],
			);
		}
		// `test` and wall-clock `bench` can run without a preload. `quick` requires
		// rdpmc and `sim` requires the x86_64 CPU fingerprint.
		"aarch64-unknown-linux-gnu" => {
			for (name, _) in LIBRARIES {
				empty(name);
			}
		}
		// Every other target leaves swole_supported unset, so the binaries fail with their own
		// compile_error!, which crabx's pipeline reads as the target ruled out.
		_ => return,
	}
	println!("cargo::rustc-cfg=swole_supported");
}
