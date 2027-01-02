use super::*;

fn entry(call: &str, errno: i32, path: &str) -> Entry {
	Entry {
		call: call.into(),
		errno,
		path: path.into(),
		flags: 0,
		detail: Detail::None,
		loader: false,
	}
}

fn link(path: &str, target: &str) -> Entry {
	Entry {
		detail: Detail::Target(target.into()),
		..entry("readlink", 0, path)
	}
}

#[cfg(unix)]
fn open(path: &str, resolved: &Path, stamp: Stamp) -> Entry {
	Entry {
		detail: Detail::Open {
			resolved: resolved.as_os_str().to_owned(),
			stamp,
		},
		..entry("open", 0, path)
	}
}

fn trace_of(entries: impl IntoIterator<Item = Entry>) -> Trace {
	let mut trace = Trace::default();
	for entry in entries {
		trace.files.insert(entry);
	}
	trace
}

#[cfg(swole_sim)]
#[test]
fn preserves_the_series_and_report_across_the_worker_boundary() {
	let raw = swolesim::adapter::Trace {
		env: BTreeMap::from([(
			"RUST_LOG".to_owned(),
			BTreeSet::from([None, Some("0000000000000005".to_owned())]),
		)]),
		first: BTreeMap::from([("RUST_LOG".to_owned(), BTreeSet::from([None]))]),
		files: [
			Entry {
				call: "readlink".into(),
				errno: 0,
				path: "/a b".into(),
				flags: 0,
				detail: Detail::Target("c/d -> e".into()),
				loader: false,
			},
			Entry {
				call: "faccessat".into(),
				errno: 13,
				path: "/a flags=0x1".into(),
				flags: 0x100,
				detail: Detail::Mode(4),
				loader: false,
			},
			Entry {
				call: "statx".into(),
				errno: 2,
				path: "/dev/sysgenid".into(),
				flags: 0,
				detail: Detail::Mask(2047),
				loader: false,
			},
		]
		.into_iter()
		.collect(),
		..Default::default()
	};
	let raw: swolesim::adapter::Trace = serde_json::from_slice(&serde_json::to_vec(&raw).unwrap()).unwrap();
	let trace = Trace::from(raw);
	assert_eq!(
		trace.files(Path::new("/checkout")),
		[
			"faccessat 13 /a flags=0x1 mode=4 flags=0x100",
			"readlink 0 /a b -> c/d -> e",
			"statx 2 /dev/sysgenid mask=2047 flags=0x0",
		]
	);
	let host = trace
		.host(
			&Roots::new(&BTreeMap::new(), Path::new("/checkout"), []),
			true,
			&mut Digests::new(),
		)
		.unwrap();
	let env = Env {
		host,
		run: trace.env,
		first: trace.first,
		..Env::default()
	};
	assert_eq!(env.hash().as_deref(), Some("916ed5d2"));
}

/// A file's digest enters every series that opens it, so its algorithm is pinned.
#[cfg(unix)]
#[test]
fn digests_a_file_with_a_pinned_hash() {
	let path = std::env::temp_dir().join(format!("swole-digest-{}", std::process::id()));
	std::fs::write(&path, "abc").unwrap();
	let digest = hash_contents(&mut std::fs::File::open(&path).unwrap()).unwrap();
	std::fs::remove_file(&path).unwrap();
	assert_eq!(
		digest,
		"6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
	);
}

#[test]
fn hashes_metadata_setup_saw_only_of_paths_the_run_and_its_checkout_do_not_own() {
	let digest = "0123";
	let trace = Trace {
		metadata: [
			"/etc/hosts",
			"/etc//hosts",
			"/proc/self/maps",
			"/my work/a/fixture.bin",
			"/build/release/out",
			"/tmp/scratch/x",
			"/my work/b/../a",
		]
		.into_iter()
		.map(|path| (OsString::from(path), digest.to_owned()))
		.collect(),
		layout: BTreeSet::from(["4567".to_owned()]),
		..Default::default()
	};
	let dirs = BTreeMap::from([(PathBuf::from("/build/release"), "profile/release".to_owned())]);
	let roots = Roots::new(&dirs, Path::new("/my work"), [PathBuf::from("/tmp/scratch")]);
	assert_eq!(
		trace.host(&roots, true, &mut Digests::new()).unwrap(),
		BTreeSet::from([
			"layout digest=4567".to_owned(),
			format!("metadata /etc/hosts digest={digest}"),
			format!("metadata /etc//hosts digest={digest}"),
			format!("metadata /proc/self/maps digest={digest}"),
		])
	);
}

#[cfg(unix)]
#[test]
fn names_the_host_paths_by_call_errno_and_target_leaving_out_the_run_and_the_build() {
	let trace = trace_of([
		entry("statx", 2, "/dev/sysgenid"),
		Entry {
			flags: 524288,
			..entry("open", 0, "/proc/cpuinfo")
		},
		entry("open", 0, "/my work/a/fixture.bin"),
		entry("open", 0, "/build/release/build/a-0f/out/gen"),
		entry("open", 0, "/nix/store/abc-glibc/lib/ld.so"),
		entry("open", 0, "/proc/4242/status"),
		entry("open", 0, "/proc/1x/status"),
		entry("open", 0, "/sys/fs/cgroup/user.slice/quest-gate-1.scope/cpu.max"),
		link("/etc/localtime", "/usr/share/zoneinfo/UTC"),
		link("/etc/static", "/nix/store/abc-etc/etc"),
		entry("readlink", 2, "/etc/missing"),
	]);
	let dirs = BTreeMap::from([(PathBuf::from("/build/release"), "profile/release".to_owned())]);
	let outside = Roots::new(&dirs, Path::new("/my work"), [std::env::temp_dir()]);
	// The call, errno, and a link's target a host owns; no mode, flags, or contents.
	assert_eq!(
		trace.host(&outside, true, &mut Digests::new()).unwrap(),
		BTreeSet::from([
			"open 0 /proc/1x/status".to_owned(),
			"open 0 /proc/cpuinfo".to_owned(),
			"readlink 0 /etc/localtime -> /usr/share/zoneinfo/UTC".to_owned(),
			"readlink 0 /etc/static".to_owned(),
			"readlink 2 /etc/missing".to_owned(),
			"statx 2 /dev/sysgenid".to_owned(),
		])
	);
	// A path that exists where another host has none is another series, and the same reads
	// from another checkout are the same one.
	let host = |entries: Vec<Entry>| {
		let trace = trace_of(entries);
		Env {
			host: trace
				.host(
					&Roots::new(
						&BTreeMap::from([(PathBuf::from("/b"), "build".to_owned())]),
						Path::new("/a"),
						[std::env::temp_dir()],
					),
					true,
					&mut Digests::new(),
				)
				.unwrap(),
			..Env::default()
		}
	};
	let missing = host(vec![entry("statx", 2, "/dev/sysgenid")]);
	assert!(missing.hash().is_some());
	assert_ne!(missing.hash(), host(vec![entry("statx", 0, "/dev/sysgenid")]).hash());
	assert_eq!(
		missing,
		host(vec![entry("statx", 2, "/dev/sysgenid"), entry("open", 0, "/a/x")])
	);
	assert_eq!(host(vec![entry("open", 0, "/a/x")]).hash(), None);
	assert_eq!(
		host(vec![entry("open", 0, "/a/x")]),
		host(vec![entry("open", 0, "/b/y")])
	);
	for read in [
		entry("open", 0, "/tmp/.tmpAbC123"),
		link("/proc/self", "4242"),
		link("/proc/thread-self", "4242/task/4243"),
		entry("socket", 0, "/"),
		entry("fork", 0, "/"),
		entry("statx", 2, "/a/sub/../../a/x"),
	] {
		assert_eq!(host(vec![read.clone()]).hash(), None, "{read:?}");
	}
	let sibling = host(vec![entry("statx", 2, "/work/one/../bench.conf")]);
	assert!(sibling.hash().is_some());
	assert_eq!(sibling, host(vec![entry("statx", 2, "/work/two/../bench.conf")]));
	// A `..` follows the directory a link reaches, as the host does.
	let scratch = std::env::temp_dir().join(format!("swole-landing-{}", std::process::id()));
	std::fs::create_dir_all(scratch.join("mnt/shared")).unwrap();
	std::os::unix::fs::symlink(scratch.join("mnt/shared"), scratch.join("shared")).unwrap();
	let landed = landing(&scratch.join("shared/../repo/x"));
	let real = scratch.canonicalize().unwrap();
	std::fs::remove_dir_all(&scratch).unwrap();
	assert_eq!(landed, real.join("mnt/repo/x"));
	// A look at `/proc/self` stays in the reported reads, though no series names it.
	let trace = trace_of([link("/proc/self", "4242")]);
	assert_eq!(trace.files(Path::new("/checkout")), ["readlink 0 /proc/self -> 4242"]);
	assert_eq!(
		host(vec![link("/cfg/static", "../nix/store/abc-etc/etc")]),
		host(vec![link("/cfg/static", "/nix/store/abc-etc/etc")])
	);
}

#[test]
fn distinguishes_build_aliases_and_omits_launch_aliases() {
	let owned = BTreeMap::from([
		(PathBuf::from("/build/release"), "profile/release".to_owned()),
		(PathBuf::from("/tmp/checkout"), "checkout".to_owned()),
	]);
	let roots = Roots::new(
		&owned,
		Path::new("/tmp/checkout"),
		[PathBuf::from("/tmp/checkout/scratch")],
	);
	assert_eq!(
		roots.alias(Path::new("/build/release/input")).as_deref(),
		Some("profile/release/input")
	);
	assert_eq!(
		roots.alias(Path::new("/tmp/checkout/input")).as_deref(),
		Some("checkout/input")
	);
	assert_eq!(roots.alias(Path::new("/tmp/checkout/scratch/run-123/input")), None);
	assert_eq!(roots.alias(Path::new("/tmp/run-123/input")), None);
}

#[test]
fn aliases_distinguish_invocation_and_checkout_and_ignore_member_versions() {
	// Forward-slash literals, since `join` would add a `\` on Windows.
	let owned = BTreeMap::from([
		(PathBuf::from("/src/project"), "checkout".to_owned()),
		(
			PathBuf::from("/src/project/crates/sweep"),
			"package/sweep@1.0.1".to_owned(),
		),
	]);
	let roots = Roots::new(&owned, Path::new("/work/driver"), [PathBuf::from("/scratch")]);
	let aliases = [
		"/work/driver/input.bin",
		"/src/project/input.bin",
		"/src/project/crates/sweep/input.bin",
	]
	.map(|p| roots.alias(Path::new(p)).unwrap());
	assert_eq!(
		aliases,
		[
			"invocation/input.bin",
			"checkout/input.bin",
			"checkout/crates/sweep/input.bin"
		]
	);
}

#[cfg(unix)]
#[test]
fn omits_scratch_aliases_reached_through_a_checkout_symlink() {
	let base = std::env::temp_dir()
		.canonicalize()
		.unwrap()
		.join(format!("swole-alias-{}", std::process::id()));
	let repo = base.join("repo");
	let scratch = base.join("scratch");
	std::fs::create_dir_all(&repo).unwrap();
	std::fs::create_dir_all(scratch.join("run-123")).unwrap();
	std::os::unix::fs::symlink(&scratch, repo.join("staging")).unwrap();
	let owned = BTreeMap::from([(repo.clone(), "checkout".to_owned())]);
	let roots = Roots::new(&owned, &repo, [scratch.clone()]);
	let alias = roots.alias(&repo.join("staging/run-123/fixture"));
	std::fs::remove_dir_all(base).unwrap();
	assert_eq!(alias, None);
}

#[cfg(unix)]
#[test]
fn leaves_only_the_reported_profiles_tmp_to_the_build() {
	// Cargo reports units through the symlinked profile; its `tmp` is beside the link.
	let base = std::env::temp_dir()
		.canonicalize()
		.unwrap()
		.join(format!("swole-profile-link-{}", std::process::id()));
	let real = base.join("artifacts/release");
	std::fs::create_dir_all(real.join("deps")).unwrap();
	std::fs::create_dir_all(base.join("target")).unwrap();
	std::os::unix::fs::symlink(&real, base.join("target/release")).unwrap();
	let mut units = Units::default();
	units
		.note(&serde_json::json!({
			"reason": "compiler-artifact",
			"package_id": "p",
			"filenames": [base.join("target/release/deps/b-0b")],
		}))
		.unwrap();
	let scratch = units.scratch();
	let owned = units.outputs();
	std::fs::remove_dir_all(&base).unwrap();
	assert_eq!(scratch, BTreeSet::from([base.join("target/tmp")]));
	assert!(owned.contains_key(&real), "{owned:?}");

	// Fixed paths outside every scratch root, so the trace check holds wherever the build is.
	let owned = BTreeMap::from([
		(
			PathBuf::from("/swole-build/target/release"),
			"profile/release".to_owned(),
		),
		(
			PathBuf::from("/swole-build/artifacts/release"),
			"profile/release".to_owned(),
		),
	]);
	let roots = Roots::new(
		&owned,
		Path::new("/checkout"),
		[PathBuf::from("/swole-build/target/tmp")],
	);
	let host = |path: &str| {
		let trace = trace_of([open(path, Path::new(path), Stamp::Regular("0".repeat(112)))]);
		trace.host(&roots, true, &mut Digests::new())
	};
	assert_eq!(host("/swole-build/target/tmp/fixture"), Ok(BTreeSet::new()));
	// The symlink's target directory's `tmp` is no profile's `CARGO_TARGET_TMPDIR`.
	let beside = host("/swole-build/artifacts/tmp/fixture");
	assert!(beside.is_err(), "{beside:?}");
}

#[cfg(unix)]
#[test]
fn verifies_both_the_file_and_the_path_setup_used() {
	let dir = std::env::current_exe()
		.unwrap()
		.with_file_name(format!("swole-open-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).unwrap();
	let first = dir.join("first");
	let other = dir.join("other");
	let link = dir.join("link");
	let checkout = dir.join("checkout");
	let scratch = dir.join("scratch");
	std::fs::create_dir_all(&checkout).unwrap();
	std::fs::create_dir_all(&scratch).unwrap();
	std::fs::write(&first, "first").unwrap();
	std::fs::write(&other, "other").unwrap();
	std::os::unix::fs::symlink(&first, &link).unwrap();
	let resolved = first.canonicalize().unwrap();
	let expected = stamp(&first.metadata().unwrap());
	let stamp = Stamp::Regular(expected.clone());
	let opened = Opened {
		requested: &link,
		resolved: &resolved,
		stamp: &stamp,
	};
	assert!(opened.digest(&mut Digests::new()).is_ok());
	std::fs::remove_file(&link).unwrap();
	std::os::unix::fs::symlink(&other, &link).unwrap();
	assert!(
		opened
			.digest(&mut Digests::new())
			.unwrap_err()
			.contains("no longer resolves")
	);
	// A descriptor link names swole's own descriptor here, so only the file it reached counts.
	let descriptor = Opened {
		requested: Path::new("/dev/fd/9"),
		..opened
	};
	assert!(descriptor.digest(&mut Digests::new()).is_ok() && descriptor.current(&expected));
	let trace = trace_of([open("/dev/fd/9", &resolved, stamp.clone())]);
	let owned = BTreeMap::new();
	let roots = Roots::new(&owned, &checkout, [scratch.clone()]);
	let mut digests = Digests::new();
	let host = trace.host(&roots, true, &mut digests).unwrap();
	let digest = format!("open 0 {} digest=", path_text(descriptor.resolved));
	assert!(
		host.len() == 1 && host.first().unwrap().starts_with(&digest),
		"{host:?}"
	);
	// Canonical ownership under a temporary root: a real target inside it is launch-owned, while
	// a symlinked target resolving outside it still hashes its external file.
	let real_target = scratch.join("real/target");
	std::fs::create_dir_all(&real_target).unwrap();
	let nested = real_target.join("fixture");
	std::fs::write(&nested, "nested").unwrap();
	let nested_resolved = nested.canonicalize().unwrap();
	let nested_stamp = Stamp::Regular(super::stamp(&nested.metadata().unwrap()));
	let external_target = dir.join("external-target");
	std::fs::create_dir_all(&external_target).unwrap();
	let linked_checkout = scratch.join("linked");
	std::fs::create_dir_all(&linked_checkout).unwrap();
	let linked_target = linked_checkout.join("target");
	std::os::unix::fs::symlink(&external_target, &linked_target).unwrap();
	let via_link = linked_target.join("fixture");
	std::fs::write(&via_link, "external").unwrap();
	let via_link_resolved = via_link.canonicalize().unwrap();
	let via_link_stamp = Stamp::Regular(super::stamp(&via_link.metadata().unwrap()));
	let scratch_link = dir.join("scratch-link");
	std::os::unix::fs::symlink(&scratch, &scratch_link).unwrap();
	for temp_root in [scratch, scratch_link] {
		let roots = Roots::new(&owned, &checkout, [temp_root]);
		assert!(roots.launch(&nested_resolved));
		assert!(!roots.launch(&via_link_resolved));
		let nested_host = trace_of([open("/dev/fd/9", &nested_resolved, nested_stamp.clone())])
			.host(&roots, true, &mut Digests::new())
			.unwrap();
		assert_eq!(nested_host, BTreeSet::from(["open 0 /dev/fd/9".to_owned()]));
		let external_host = trace_of([open("/dev/fd/9", &via_link_resolved, via_link_stamp.clone())])
			.host(&roots, true, &mut Digests::new())
			.unwrap();
		let expected_prefix = format!("open 0 {} digest=", path_text(&via_link_resolved));
		assert!(
			external_host.len() == 1 && external_host.first().unwrap().starts_with(&expected_prefix),
			"{external_host:?}"
		);
	}
	// A run streams each file once, so a digest it already took stands without a reread.
	let key = (resolved.clone(), expected.clone());
	digests.insert(key, "memo".to_owned());
	assert_eq!(descriptor.digest(&mut digests).unwrap(), "memo");
	// Yet each use still checks the file it stands for.
	std::fs::write(&first, "new contents").unwrap();
	assert!(
		descriptor
			.digest(&mut digests)
			.unwrap_err()
			.contains("identity changed")
	);
	assert!(
		opened
			.digest(&mut Digests::new())
			.unwrap_err()
			.contains("identity changed")
	);
	assert!(!descriptor.current(&expected));
	std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn verifies_a_file_opened_through_a_process_cwd_entry() {
	let path = PathBuf::from("/proc/4294967295/cwd/Cargo.toml");
	let resolved = std::env::current_dir().unwrap().join("Cargo.toml");
	let meta = resolved.metadata().unwrap();
	let expected = stamp(&meta);
	let opened = Opened {
		requested: &path,
		resolved: &resolved,
		stamp: &Stamp::Regular(expected.clone()),
	};
	assert!(opened.current(&expected));
}

#[test]
fn makes_paths_relative_under_a_root_with_spaces() {
	let trace = trace_of([entry("open", 0, "/my work/a b"), link("/my work/l", "/my work")]);
	assert_eq!(trace.files(Path::new("/my work")), ["open 0 a b", "readlink 0 l -> ."]);
}

#[test]
fn normalizes_only_the_launch_library_path() {
	// A read of the value the launch set labels its series by the value without the launch's
	// directory; a read of another value, a child's own, stays.
	let read = LibraryPathRead {
		traced: traced_hash(b"/tmp/swole-1/.lib/0:/opt/sdk/lib"),
		series: traced_hash(b"${swole-launch}/.lib/0:/opt/sdk/lib"),
	};
	let mut linked = Trace::default();
	linked.env.insert(
		"LD_LIBRARY_PATH".into(),
		BTreeSet::from([Some(read.traced.clone()), Some("0000000000000001".into())]),
	);
	linked
		.first
		.insert("LD_LIBRARY_PATH".into(), BTreeSet::from([Some(read.traced.clone())]));
	linked.linked_library_path(Some(&read));
	let values = BTreeSet::from([Some(read.series.clone()), Some("0000000000000001".to_owned())]);
	assert_eq!(linked.env["LD_LIBRARY_PATH"], values);
	assert_eq!(
		linked.first["LD_LIBRARY_PATH"],
		BTreeSet::from([Some(read.series.clone())])
	);
}

#[cfg(unix)]
#[test]
fn keeps_an_unhashed_open_to_its_requested_path() {
	// The descriptor's target differs with the terminal or pipe each run inherits.
	let trace = trace_of([
		open("/dev/stdin", Path::new("/dev/pts/3"), Stamp::Path),
		open("/dev/fd/0", Path::new("pipe:[48213]"), Stamp::Path),
	]);
	let owned = BTreeMap::new();
	let roots = Roots::new(&owned, Path::new("/checkout"), [std::env::temp_dir()]);
	assert_eq!(
		trace.host(&roots, true, &mut Digests::new()).unwrap(),
		BTreeSet::from(["open 0 /dev/fd/0".to_owned(), "open 0 /dev/stdin".to_owned()])
	);
}

#[test]
fn keeps_the_loaders_search_in_the_series_but_out_of_its_files() {
	let trace = trace_of([
		Entry {
			loader: true,
			flags: 524288,
			..entry("openat", 2, "/opt/lib/glibc-hwcaps/x86-64-v3/libc.so.6")
		},
		Entry {
			loader: true,
			..entry("fstatat", 2, "/etc/ld.so.cache")
		},
		entry("stat", 2, "/etc/missing"),
	]);
	assert_eq!(trace.files(Path::new("/checkout")), ["stat 2 /etc/missing"]);
	let owned = BTreeMap::new();
	let roots = Roots::new(&owned, Path::new("/checkout"), [std::env::temp_dir()]);
	// A probe that found another candidate splits the series as any other read does.
	assert_eq!(
		trace.host(&roots, true, &mut Digests::new()).unwrap(),
		BTreeSet::from([
			"fstatat 2 /etc/ld.so.cache".to_owned(),
			"openat 2 /opt/lib/glibc-hwcaps/x86-64-v3/libc.so.6".to_owned(),
			"stat 2 /etc/missing".to_owned(),
		])
	);
}

#[test]
fn hashes_only_the_code_objects_the_checkout_and_its_build_do_not_hold() {
	let trace = Trace {
		libraries: BTreeMap::from([
			(PathBuf::from("/usr/lib/libc.so.6"), "c".to_owned()),
			(PathBuf::from("/checkout/target/probe"), "p".to_owned()),
			(PathBuf::from("/build/release/libplugin.so"), "b".to_owned()),
		]),
		..Default::default()
	};
	let owned = BTreeMap::from([(PathBuf::from("/build"), "build".to_owned())]);
	let roots = Roots::new(&owned, Path::new("/checkout"), [std::env::temp_dir()]);
	assert_eq!(
		trace.host(&roots, true, &mut Digests::new()).unwrap(),
		BTreeSet::from(["library libc.so.6 digest=c".to_owned()])
	);
}

#[cfg(unix)]
#[test]
fn fails_an_exact_count_on_an_unresolved_open_even_under_the_checkout() {
	// SwoleSim could not resolve the descriptor, as for a path of PATH_MAX or more, so a
	// checkout link may still have reached an outside file.
	let trace = trace_of([open("/checkout/data.bin", Path::new("?"), Stamp::Unknown)]);
	let owned = BTreeMap::new();
	let roots = Roots::new(&owned, Path::new("/checkout"), [std::env::temp_dir()]);
	let err = trace.host(&roots, true, &mut Digests::new()).unwrap_err();
	assert!(err.contains("could not identify"), "{err}");
}

#[cfg(unix)]
#[test]
fn fails_an_exact_count_on_a_fixture_unlinked_before_its_open_was_identified() {
	let trace = trace_of([
		open("/fixture/x", Path::new("/fixture/x (deleted)"), Stamp::Unlinked),
		open("/dev/fd/5", Path::new("/fixture/#12 (deleted)"), Stamp::Unlinked),
	]);
	let owned = BTreeMap::new();
	let roots = Roots::new(&owned, Path::new("/checkout"), [std::env::temp_dir()]);
	let err = trace.host(&roots, true, &mut Digests::new()).unwrap_err();
	assert!(err.contains("unlinked before setup's open could identify it"), "{err}");
	// A sampled count keeps it marked, and a descriptor reopen of an unnamed file stays path-only.
	assert_eq!(
		trace.host(&roots, false, &mut Digests::new()).unwrap(),
		BTreeSet::from([
			"open 0 /fixture/x".to_owned(),
			"open 0 /fixture/x (deleted) opened-as=/fixture/x unverified".to_owned(),
			"open 0 /dev/fd/5".to_owned(),
		])
	);
}

#[cfg(unix)]
#[test]
fn keeps_hashed_paths_that_differ_only_in_non_utf8_bytes_apart() {
	use std::os::unix::ffi::OsStrExt;
	let names: BTreeSet<_> = [&b"/x/a\xfe"[..], b"/x/a\xff", b"/x/a\\xff"]
		.into_iter()
		.map(|name| {
			let path = Path::new(std::ffi::OsStr::from_bytes(name));
			let mut read = open("/alias", path, Stamp::Unknown);
			read.path = path.as_os_str().to_owned();
			let mut trace = trace_of([read]);
			trace.metadata.insert((path.into(), "digest".into()));
			let decoded: Trace = serde_json::from_slice(&serde_json::to_vec(&trace).unwrap()).unwrap();
			assert_eq!(trace, decoded);
			path_text(path)
		})
		.collect();
	assert_eq!(names.len(), 3, "{names:?}");
	let trace = trace_of([&b"/x/a\xfe"[..], b"/x/a\xff", b"/x/a\\xff"].into_iter().map(|name| {
		let path = Path::new(std::ffi::OsStr::from_bytes(name));
		let mut read = open("/alias", path, Stamp::Path);
		read.path = path.as_os_str().to_owned();
		read
	}));
	let host = trace
		.host(
			&Roots::new(&BTreeMap::new(), Path::new("/checkout"), []),
			true,
			&mut Digests::new(),
		)
		.unwrap();
	assert_eq!(host.len(), 3, "{host:?}");
}

#[test]
fn the_hash_follows_each_variable_and_value_and_is_none_without_any() {
	let none = Env::default();
	assert_eq!(none.hash(), None);
	assert_eq!(none.label("x86_64-0123456789ab"), "x86_64-0123456789ab");
	let set = |value: Option<&str>| Env {
		run: BTreeMap::from([("A".to_owned(), BTreeSet::from([value.map(str::to_owned)]))]),
		..Env::default()
	};
	let built = |line: &str| Env {
		build: BTreeSet::from([line.to_owned()]),
		..Env::default()
	};
	// The same values read, from another start.
	let both = BTreeSet::from([Some("1".to_owned()), Some("2".to_owned())]);
	let started = |value: &str| Env {
		run: BTreeMap::from([("A".to_owned(), both.clone())]),
		first: BTreeMap::from([("A".to_owned(), BTreeSet::from([Some(value.to_owned())]))]),
		..Env::default()
	};
	assert_ne!(started("1").hash(), started("2").hash());
	let hashes: BTreeSet<String> = [set(None), set(Some("1")), set(Some("2")), built("A"), built("A=1")]
		.iter()
		.map(|env| env.hash().unwrap())
		.collect();
	assert_eq!(hashes.len(), 5);
	assert!(
		set(None)
			.label("x86_64-0123456789ab")
			.starts_with("x86_64-0123456789ab env ")
	);
}

#[test]
fn reads_build_script_stdout_from_either_layout() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let out = scratch.0.join("out");
	let legacy = scratch.0.join("output");
	let v2 = scratch.0.join("run/stdout");
	let mut units = Units::default();
	units
		.note(&serde_json::json!({
			"reason": "build-script-executed",
			"package_id": "dep",
			"out_dir": out,
			"env": [],
		}))
		.unwrap();
	assert!(units.reruns().unwrap_err().contains(&legacy.display().to_string()));
	std::fs::write(&legacy, "cargo:rerun-if-env-changed=LEGACY\n").unwrap();
	assert_eq!(units.reruns().unwrap(), BTreeSet::from(["LEGACY".to_owned()]));
	std::fs::create_dir(v2.parent().unwrap()).unwrap();
	std::fs::write(&v2, "cargo::rerun-if-env-changed=V2\n").unwrap();
	assert_eq!(units.reruns().unwrap(), BTreeSet::from(["V2".to_owned()]));
	std::fs::write(&v2, [0xff]).unwrap();
	assert!(units.reruns().unwrap_err().contains(&v2.display().to_string()));
}

#[test]
fn names_the_profile_directories_the_build_wrote_under() {
	let mut units = Units::default();
	for file in [
		"/t/x/release/deps/liba-0a.rlib",
		"/t/x/release/deps/b-0b",
		"/ext/target/debug/build/c/0c/out/c-0c",
		"/ext/target/debug/build/d/0d/out/build_script_build",
	] {
		units
			.note(&serde_json::json!({ "reason": "compiler-artifact", "package_id": "p", "filenames": [file] }))
			.unwrap();
	}
	assert_eq!(
		units.outputs().into_keys().collect::<BTreeSet<_>>(),
		BTreeSet::from([PathBuf::from("/t/x/release"), PathBuf::from("/ext/target/debug")])
	);
	// A package's directory, wherever it is, is the build's too.
	units
		.note(&serde_json::json!({
			"reason": "compiler-artifact", "package_id": "p", "filenames": ["/t/x/release/deps/d-0d"],
			"manifest_path": "/home/u/foo/Cargo.toml",
		}))
		.unwrap();
	assert!(units.outputs().contains_key(Path::new("/home/u/foo")));
	// A path package's label leaves out its checkout, in either of Cargo's package ID formats.
	for (id, manifest) in [
		("path+file:///one/sweep#1.0.1", "/one/sweep/Cargo.toml"),
		("path+file:///two/crates/s#sweep@1.0.1", "/two/crates/s/Cargo.toml"),
		("sweep 1.0.1 (path+file:///three/sweep)", "/three/sweep/Cargo.toml"),
	] {
		let mut units = Units::default();
		units
			.note(&serde_json::json!({
				"reason": "compiler-artifact", "package_id": id, "filenames": ["/t/x/release/deps/d-0d"],
				"manifest_path": manifest,
			}))
			.unwrap();
		let dir = Path::new(manifest).parent().unwrap();
		assert_eq!(units.outputs()[dir], "package/sweep@1.0.1", "{id}");
	}
}

#[test]
fn finds_each_units_dep_info() {
	for (output, dep) in [
		("/t/deps/libfoo-0a.rlib", "/t/deps/foo-0a.d"),
		("/t/deps/libfoo-0a.rmeta", "/t/deps/foo-0a.d"),
		("/t/deps/libmacro-0a.so", "/t/deps/macro-0a.d"),
		("/t/deps/fixture-0a", "/t/deps/fixture-0a.d"),
		(
			"/t/release/build/foo/0a/out/build_script_build.exe",
			"/t/release/build/foo/0a/out/build_script_build.d",
		),
		(
			"/t/build/foo-0a/build-script-build.exe",
			"/t/build/foo-0a/build_script_build-0a.d",
		),
		(
			"/t/build/foo-bar-0a/build-script-build",
			"/t/build/foo-bar-0a/build_script_build-0a.d",
		),
		(
			"/t/build/foo-0a/build-script-main",
			"/t/build/foo-0a/build_script_main-0a.d",
		),
	] {
		assert_eq!(dep_info(Path::new(output)), Path::new(dep), "{output}");
	}
}

#[test]
fn follows_an_output_cargo_copied_up_to_the_one_rustc_wrote() {
	// Beside the test's own executable, in the build's target directory.
	let exe = std::env::current_exe().unwrap();
	let dir = exe.with_file_name(format!("swole-uplift-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&dir);
	let deps = dir.join("build/deps");
	std::fs::create_dir_all(&deps).unwrap();
	std::fs::create_dir_all(dir.join("build/examples")).unwrap();
	let mut artifacts = ArtifactDirs::default();
	artifacts
		.note(&serde_json::json!({ "filenames": [deps.join("my_tool-0a")] }))
		.unwrap();
	let found = |output: &str| artifacts.copied_dep_info("path+file:///tool#0.1.0", &dir.join(output));
	// A hyphenated binary, which rustc names with `_`, beside an older build's.
	std::fs::write(deps.join("my_tool-0a"), "new").unwrap();
	std::fs::write(deps.join("my_tool-0b"), "old").unwrap();
	std::fs::hard_link(deps.join("my_tool-0a"), dir.join("my-tool")).unwrap();
	assert_eq!(found("my-tool").unwrap(), deps.join("my_tool-0a.d"));
	// A path dylib, which carries no hash, copied across filesystems rather than linked.
	std::fs::write(deps.join("libfoo.so"), "dylib").unwrap();
	std::fs::write(dir.join("libfoo.so"), "dylib").unwrap();
	assert_eq!(found("libfoo.so").unwrap(), deps.join("foo.d"));
	// An example, which rustc writes beside the deps directory.
	std::fs::write(dir.join("build/examples/demo-0a"), "example").unwrap();
	std::fs::hard_link(dir.join("build/examples/demo-0a"), dir.join("demo")).unwrap();
	assert_eq!(found("demo").unwrap(), dir.join("build/examples/demo-0a.d"));
	// Compared a block at a time: past the first block, equal, or not at the last byte.
	let mut big = vec![7u8; 200_000];
	std::fs::write(dir.join("big-a"), &big).unwrap();
	std::fs::write(dir.join("big-b"), &big).unwrap();
	assert!(same_bytes(&dir.join("big-a"), &dir.join("big-b")).unwrap());
	*big.last_mut().unwrap() = 8;
	std::fs::write(dir.join("big-b"), &big).unwrap();
	assert!(!same_bytes(&dir.join("big-a"), &dir.join("big-b")).unwrap());
	std::fs::write(dir.join("unlinked"), "nothing like it").unwrap();
	assert!(found("unlinked").is_err());

	// A v2 uplift never reports the unit directory that contains the original.
	let dep = dir.join("v2/build/tool/0a/out");
	std::fs::create_dir_all(&dep).unwrap();
	std::fs::write(dep.join("my_tool"), "v2").unwrap();
	std::fs::hard_link(dep.join("my_tool"), dir.join("v2/my-tool")).unwrap();
	let mut artifacts = ArtifactDirs::default();
	artifacts
		.note(&serde_json::json!({ "filenames": [dir.join("v2/build/other/0b/out/libother.rlib")] }))
		.unwrap();
	for id in ["path+file:///tool#0.1.0", "path+file:///custom-dir#tool@0.1.0"] {
		assert_eq!(
			artifacts.copied_dep_info(id, &dir.join("v2/my-tool")).unwrap(),
			dep.join("my_tool.d")
		);
	}
	std::fs::remove_dir_all(&dir).unwrap();
}
