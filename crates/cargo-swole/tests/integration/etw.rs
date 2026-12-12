//! swole's hardware counts on Windows end to end, through its elevated ETW session: the harness's
//! threaded fixtures, whose workers a count holds; an elevated launch, whose build scripts and
//! benchmarks run unelevated; and an unelevated launch, which times by wall clock and says why it
//! counts nothing.

#![cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]

use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::process::{Command, Output};

use crate::common;
use common::scratch;

use serde_json::Value;
use windows_sys::Win32::{
	Foundation::{CloseHandle, GENERIC_ALL, HANDLE, HANDLE_FLAG_INHERIT, LUID, SetHandleInformation, WAIT_OBJECT_0},
	Security::{
		ACL, ACL_REVISION, AddAccessAllowedAce, AdjustTokenPrivileges, Authorization::ConvertStringSidToSidW,
		CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, DuplicateTokenEx, GetTokenInformation, InitializeAcl, LUA_TOKEN,
		LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, PSID, SE_SYSTEM_PROFILE_NAME, SID_AND_ATTRIBUTES,
		SecurityImpersonation, SetTokenInformation, TOKEN_ALL_ACCESS, TOKEN_DEFAULT_DACL, TOKEN_ELEVATION,
		TOKEN_MANDATORY_LABEL, TOKEN_OWNER, TOKEN_PRIVILEGES, TOKEN_USER, TokenDefaultDacl, TokenElevation,
		TokenIntegrityLevel, TokenOwner, TokenPrimary, TokenUser,
	},
	System::Diagnostics::Etw::EVENT_TRACE_PROPERTIES,
	System::SystemServices::SE_GROUP_INTEGRITY,
	System::Threading::{
		CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, GetExitCodeProcess, INFINITE, OpenProcessToken,
		PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW, WaitForSingleObject,
	},
};

const FIXTURES: [&str; 5] = ["alone", "spawned[10000]", "spawned[100000]", "handed", "pooled"];

/// `swole bench` of the harness's fixtures `FIXTURES` names, reported to `report`.
fn bench(dir: &Path, report: &Path) -> Command {
	let list = dir.join("benchmarks");
	let names: Vec<String> = FIXTURES
		.iter()
		.map(|name| format!("crates/swole/benches/fixture.rs::{name}\n"))
		.collect();
	std::fs::write(&list, names.concat()).unwrap();
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	command
		.arg("bench")
		.arg("--benchmarks")
		.arg(&list)
		.arg("--report")
		.arg(report)
		.args(["--", "-p", "swole", "--bench", "fixture"])
		.current_dir(env!("CARGO_MANIFEST_DIR"))
		// The target directory the other tests build the harness's fixtures in, apart from this
		// test's own.
		.env("CARGO_TARGET_DIR", common::tmpdir().join("harness-target"));
	command
}

fn succeeded(out: &Output) -> String {
	let err = String::from_utf8_lossy(&out.stderr).into_owned();
	assert!(out.status.success(), "{}\n{err}", String::from_utf8_lossy(&out.stdout));
	err
}

/// Each fixture's row of the report at `path`.
fn rows(path: &Path) -> Vec<Value> {
	let report: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
	FIXTURES
		.iter()
		.map(|name| report["benchmarks"][format!("crates/swole/benches/fixture.rs::{name}")].clone())
		.collect()
}

#[test]
fn counts_hardware_events_and_the_workers_of_each_call() {
	let dir = scratch("etw-counts");
	let report = dir.join("report.json");
	let err = succeeded(&bench(&dir, &report).output().unwrap());
	if let Some(why) = err
		.lines()
		.find_map(|line| line.strip_prefix("swole: no perf counters, since "))
	{
		eprintln!("skipped: this host counts no hardware events, since {why}");
		return;
	}
	assert!(
		err.contains("the edges ETW counts each call between hold about"),
		"{err}"
	);
	let rows = rows(&report);
	let instructions = |row: &Value| {
		row["head"]["instructions:uk"]["value"]
			.as_f64()
			.unwrap_or_else(|| panic!("{row}"))
	};
	let [alone, few, many, handed, pooled] = [0, 1, 2, 3, 4].map(|i| &rows[i]);
	// Its counts see only the calls they count, so no worker seen leaves its coverage unknown.
	assert!(alone.get("threaded").is_none(), "{alone}");
	// A call of a microsecond, whose counts are mostly the edges' own work, which no finding reads.
	assert!(
		alone["head"]["edge instructions:uk"]["value"].as_f64().is_some(),
		"{alone}"
	);
	assert!(
		err.contains("fixture.rs::alone: no diagnosis reads its counts"),
		"{err}"
	);
	for finding in alone["findings"].as_array().into_iter().flatten() {
		assert!(
			!["ll-misses", "low-ipc", "branch-misses"].contains(&finding["kind"].as_str().unwrap()),
			"{finding}"
		);
	}
	for row in [few, many, handed, pooled] {
		assert_eq!(row["threaded"], true, "{row}");
		assert!(row["head"]["IPC:uk"]["value"].as_f64().is_some(), "{row}");
	}
	// A worker's 90,000 more turns, each at least its add and its loop's branch, which counters
	// of the calling thread alone would miss.
	assert!(
		instructions(many) - instructions(few) > 180_000.0,
		"{} then {}",
		instructions(few),
		instructions(many)
	);
	// A worker there before the call, which spins 100,000 turns for it, and the system thread
	// pool's, which does the same.
	for row in [handed, pooled] {
		assert!(instructions(row) > 200_000.0, "{}", instructions(row));
	}
}

#[test]
fn an_unelevated_launch_times_by_wall_clock_and_says_why() {
	let dir = scratch("etw-unelevated");
	let report = dir.join("report.json");
	let out = unelevated(bench(&dir, &report), &dir);
	let err = succeeded(&out);
	assert!(
		err.contains("no perf counters, since Windows lets only an elevated process start the ETW session"),
		"{err}"
	);
	// Elevation grants the counters, so the run says so rather than that the host lacks them.
	assert!(
		err.contains("hint: this host limits the run (bench_counters denied, perf_kernel denied)"),
		"{err}"
	);
	let document: Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
	for check in document["capabilities"]["checks"].as_array().unwrap() {
		if ["bench_counters", "perf_kernel"].contains(&check["name"].as_str().unwrap()) {
			assert_eq!(check["state"], "denied", "{check}");
			assert!(
				check["fix"][0].as_str().unwrap().contains("elevated terminal"),
				"{check}"
			);
		}
	}
	let rows = rows(&report);
	for row in &rows {
		assert!(
			row["head"]["time"].is_object() && row["head"].get("instructions:uk").is_none(),
			"{row}"
		);
	}
	// Timed alone, the harness still sees each worker that ran inside a sample, one started and
	// joined there included, and no idle thread the loader added.
	assert!(rows[0].get("threaded").is_none(), "{}", rows[0]);
	for row in &rows[1..] {
		assert_eq!(row["threaded"], true, "{row}");
	}
}

#[test]
fn an_elevated_swole_builds_and_runs_benchmarks_unelevated() {
	if !elevated() {
		eprintln!("skipped: this test runs swole elevated, which this process is not");
		return;
	}
	// The layout of EVENT_TRACE_PROPERTIES the scratch project's check writes by hand.
	assert_eq!(size_of::<EVENT_TRACE_PROPERTIES>(), 120);
	assert_eq!(std::mem::offset_of!(EVENT_TRACE_PROPERTIES, LogFileMode), 64);
	assert_eq!(std::mem::offset_of!(EVENT_TRACE_PROPERTIES, LoggerNameOffset), 116);
	let dir = scratch("etw-unelevated-children");
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		dir.join("Cargo.toml"),
		format!(
			"[package]\nname = \"elevation\"\nedition = \"2024\"\n\n[workspace]\n\n[dev-dependencies]\nswole = {{ path = '{}' }}\n\n[[bench]]\nname = \"elevation\"\nharness = false\n",
			harness.display()
		),
	)
	.unwrap();
	std::fs::create_dir_all(dir.join("benches")).unwrap();
	std::fs::write(
		dir.join("benches/elevation.rs"),
		format!(
			"{CHECK}
{BENCH}"
		),
	)
	.unwrap();
	// Each shape of elevated token a terminal can hold, since the run's token and the broker's files
	// take their defaults from it: this process's own; UAC consent's, which leaves Administrators the
	// default owner; and the built-in Administrator's or one with UAC off, which leaves the account.
	let shapes = [
		("own", duplicate as fn() -> HANDLE),
		("consented", consented),
		("account-owned", || {
			let token = duplicate();
			owned_by(token, user());
			token
		}),
	];
	for (shape, token) in shapes {
		// A source of its own each run, so no build cache replays the build script rather than run it.
		let nonce = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.unwrap()
			.as_nanos();
		std::fs::write(
			dir.join("build.rs"),
			format!(
				"// {nonce}
{CHECK}
{BUILD}"
			),
		)
		.unwrap();
		let records = dir.join(format!("records-{shape}"));
		std::fs::create_dir_all(&records).unwrap();
		let swole = |args: &[&std::ffi::OsStr]| {
			let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
			command
				.args(args)
				.current_dir(&*dir)
				.env("CARGO_TARGET_DIR", dir.join("target"))
				.env("SWOLE_TEST_ELEVATION", &records);
			let out = run_as(token(), command, &dir);
			let err = String::from_utf8_lossy(&out.stderr).into_owned();
			assert!(
				out.status.success(),
				"{shape}: {}
{err}",
				String::from_utf8_lossy(&out.stdout)
			);
		};
		swole(&["list".as_ref()]);
		let report = dir.join("report.json");
		swole(&["bench".as_ref(), "--report".as_ref(), report.as_os_str()]);
		let mut kinds = std::collections::BTreeSet::new();
		for entry in std::fs::read_dir(&records).unwrap() {
			let entry = entry.unwrap();
			let name = entry.file_name().into_string().unwrap();
			let record = std::fs::read_to_string(entry.path()).unwrap();
			// Not elevated, refused a session for want of it (ERROR_ACCESS_DENIED), and refused the
			// right to re-ACL the broker's scratch directory.
			assert_eq!(record, "elevated=0 trace=5 scratch=refused", "{shape}: {name}");
			kinds.insert(name.split('-').next().unwrap().to_owned());
		}
		assert_eq!(
			kinds,
			["bench", "build"].map(str::to_owned).into(),
			"{shape}: {records:?}"
		);
	}
}

#[test]
fn a_terminal_elevated_through_uac_consent_counts() {
	if !elevated() {
		eprintln!("skipped: this test runs swole elevated, which this process is not");
		return;
	}
	let dir = scratch("etw-consented");
	let report = dir.join("report.json");
	let out = run_as(consented(), bench(&dir, &report), &dir);
	// Its unelevated run starts Cargo, though Administrators, which it holds for denying alone,
	// would own and alone be granted what that run creates.
	let err = succeeded(&out);
	// And the broker enables the profiling privilege the token holds disabled, which reading who
	// owns the counters takes.
	assert!(!err.contains("only an elevated process"), "{err}");
	assert!(!err.contains("elevated: no"), "{err}");
	if let Some(why) = err
		.lines()
		.find_map(|line| line.strip_prefix("swole: no perf counters, since "))
	{
		eprintln!("skipped counting: this host counts no hardware events, since {why}");
		return;
	}
	assert!(err.contains("elevated: yes"), "{err}");
	for row in rows(&report) {
		assert!(row["head"]["instructions:uk"]["value"].as_f64().is_some(), "{row}");
	}
}

/// Whether this process runs elevated.
fn elevated() -> bool {
	let mut elevation = TOKEN_ELEVATION::default();
	let mut len = 0;
	// SAFETY: the pseudo-handle names this process's token, and the buffer is a TOKEN_ELEVATION.
	let read = unsafe {
		GetTokenInformation(
			-4isize as HANDLE,
			TokenElevation,
			(&raw mut elevation).cast(),
			size_of::<TOKEN_ELEVATION>() as u32,
			&mut len,
		)
	};
	assert_ne!(read, 0, "{}", std::io::Error::last_os_error());
	elevation.TokenIsElevated != 0
}

/// What the scratch project's build script and benchmark each record where
/// `SWOLE_TEST_ELEVATION` says, in a file of its own: whether its token is elevated, and what
/// starting a real-time ETW session returned, which only an elevated process may.
const CHECK: &str = r#"use std::ffi::c_void;

#[link(name = "advapi32")]
unsafe extern "system" {
	fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
	fn GetTokenInformation(token: *mut c_void, class: i32, info: *mut c_void, len: u32, returned: *mut u32) -> i32;
	fn StartTraceW(handle: *mut u64, name: *const u16, properties: *mut c_void) -> u32;
	fn ControlTraceW(handle: u64, name: *const u16, properties: *mut c_void, code: u32) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
	fn GetCurrentProcess() -> *mut c_void;
	fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> *mut c_void;
	fn Process32FirstW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
	fn Process32NextW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
	fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void, disposition: u32, flags: u32, template: *mut c_void) -> *mut c_void;
	fn CloseHandle(handle: *mut c_void) -> i32;
	fn GetLastError() -> u32;
}

/// PROCESSENTRY32W.
#[repr(C)]
struct Entry {
	size: u32,
	usage: u32,
	process: u32,
	heap: usize,
	module: u32,
	threads: u32,
	parent: u32,
	priority: i32,
	flags: u32,
	exe: [u16; 260],
}

/// What opening, to re-ACL it, each broker scratch directory an ancestor of this process made
/// did: `open` once Windows allowed one, `refused` when it denied every one there, `missing`
/// when there was none. Each is named for the broker's PID and a count, since this process may
/// not list the Windows `Temp`: a name not there is not found, and one there but denied refused.
fn scratch() -> &'static str {
	let mut parents = std::collections::HashMap::new();
	unsafe {
		// TH32CS_SNAPPROCESS
		let snapshot = CreateToolhelp32Snapshot(2, 0);
		let mut entry: Entry = std::mem::zeroed();
		entry.size = size_of::<Entry>() as u32;
		let mut more = Process32FirstW(snapshot, &mut entry);
		while more != 0 {
			parents.insert(entry.process, entry.parent);
			more = Process32NextW(snapshot, &mut entry);
		}
		CloseHandle(snapshot);
	}
	let temp = std::path::Path::new(&std::env::var_os("SystemRoot").unwrap()).join("Temp");
	let (mut found, mut process) = (false, std::process::id());
	// The broker is at most a few generations up; a reused PID could otherwise loop.
	for _ in 0..16 {
		let Some(&parent) = parents.get(&process) else { break };
		process = parent;
		for n in 0..64 {
			let path: Vec<u16> = temp
				.join(format!("swole-scratch-{process}-{n}"))
				.to_string_lossy()
				.encode_utf16()
				.chain([0])
				.collect();
			// WRITE_DAC, sharing all, OPEN_EXISTING, and FILE_FLAG_BACKUP_SEMANTICS, which opens a directory.
			let handle = unsafe { CreateFileW(path.as_ptr(), 0x40000, 7, std::ptr::null_mut(), 3, 0x0200_0000, std::ptr::null_mut()) };
			if handle as isize != -1 {
				unsafe { CloseHandle(handle) };
				return "open";
			}
			// ERROR_ACCESS_DENIED
			found |= unsafe { GetLastError() } == 5;
		}
	}
	if found { "refused" } else { "missing" }
}

fn record(kind: &str) {
	let Some(dir) = std::env::var_os("SWOLE_TEST_ELEVATION") else {
		return;
	};
	let name: Vec<u16> = "swole-elevation-check".encode_utf16().chain([0]).collect();
	let mut properties = [0u64; 64];
	unsafe {
		let mut token = std::ptr::null_mut();
		// TOKEN_QUERY
		assert_ne!(OpenProcessToken(GetCurrentProcess(), 8, &mut token), 0);
		let (mut elevated, mut len) = (0u32, 0u32);
		// TokenElevation
		assert_ne!(GetTokenInformation(token, 20, (&raw mut elevated).cast(), 4, &mut len), 0);
		let bytes = properties.as_mut_ptr().cast::<u8>();
		// Wnode.BufferSize, ClientContext (the performance counter), and Flags (WNODE_FLAG_TRACED_GUID).
		bytes.cast::<u32>().write(512);
		bytes.add(40).cast::<u32>().write(1);
		bytes.add(44).cast::<u32>().write(0x20000);
		// LogFileMode (EVENT_TRACE_REAL_TIME_MODE), then LoggerNameOffset, past the properties.
		bytes.add(64).cast::<u32>().write(0x100);
		bytes.add(116).cast::<u32>().write(120);
		let mut handle = 0;
		let status = StartTraceW(&mut handle, name.as_ptr(), properties.as_mut_ptr().cast());
		if status == 0 {
			// EVENT_TRACE_CONTROL_STOP
			ControlTraceW(handle, std::ptr::null(), properties.as_mut_ptr().cast(), 1);
		}
		let path = std::path::Path::new(&dir).join(format!("{kind}-{}", std::process::id()));
		std::fs::write(path, format!("elevated={elevated} trace={status} scratch={}", scratch())).unwrap();
	}
}
"#;

const BUILD: &str = r#"fn main() {
	println!("cargo::rerun-if-changed=build.rs");
	record("build");
}
"#;

const BENCH: &str = r#"fn setup() -> u64 {
	record("bench");
	1000
}

#[swole::bench(setup = setup)]
fn checked(n: &u64) -> u64 {
	(0..std::hint::black_box(*n)).sum()
}

fn main() {
	swole::main();
}
"#;

/// Runs `command` as this account does from a terminal it did not elevate: under a token with
/// the Administrators group for denying alone, no privilege but change notify, and medium
/// integrity, as swole's own unelevated run does; its output in files under `dir`.
fn unelevated(command: Command, dir: &Path) -> Output {
	// SAFETY: every handle and buffer outlives the calls that use it, and each handle opened here
	// is closed.
	unsafe {
		let mut own: HANDLE = std::ptr::null_mut();
		assert_ne!(OpenProcessToken(-1isize as HANDLE, TOKEN_ALL_ACCESS, &mut own), 0);
		let administrators = sid("S-1-5-32-544");
		let deny = SID_AND_ATTRIBUTES {
			Sid: administrators,
			Attributes: 0,
		};
		let mut token: HANDLE = std::ptr::null_mut();
		assert_ne!(
			CreateRestrictedToken(
				own,
				LUA_TOKEN | DISABLE_MAX_PRIVILEGE,
				1,
				&deny,
				0,
				std::ptr::null(),
				0,
				std::ptr::null(),
				&mut token
			),
			0,
			"{}",
			std::io::Error::last_os_error()
		);
		CloseHandle(own);
		let label = TOKEN_MANDATORY_LABEL {
			Label: SID_AND_ATTRIBUTES {
				Sid: sid("S-1-16-8192"),
				Attributes: SE_GROUP_INTEGRITY as u32,
			},
		};
		assert_ne!(
			SetTokenInformation(
				token,
				TokenIntegrityLevel,
				(&raw const label).cast(),
				size_of::<TOKEN_MANDATORY_LABEL>() as u32
			),
			0,
			"{}",
			std::io::Error::last_os_error()
		);
		// As swole's own unelevated run is, the account owns and is granted what it creates, which
		// an elevated token through UAC consent leaves to Administrators.
		owned_by(token, user());
		run_as(token, command, dir)
	}
}

/// Makes `owner` the owner and, beside SYSTEM, the sole grantee of what `token` creates.
fn owned_by(token: HANDLE, owner: PSID) {
	// SAFETY: the token is open for all access, and the SIDs and the ACL outlive the calls.
	unsafe {
		let owner_info = TOKEN_OWNER { Owner: owner };
		assert_ne!(
			SetTokenInformation(
				token,
				TokenOwner,
				(&raw const owner_info).cast(),
				size_of::<TOKEN_OWNER>() as u32
			),
			0,
			"{}",
			std::io::Error::last_os_error()
		);
		let mut acl = [0u32; 64];
		let acl = acl.as_mut_ptr().cast::<ACL>();
		assert_ne!(InitializeAcl(acl, 256, ACL_REVISION), 0);
		for grantee in [owner, sid("S-1-5-18")] {
			assert_ne!(AddAccessAllowedAce(acl, ACL_REVISION, GENERIC_ALL, grantee), 0);
		}
		let dacl = TOKEN_DEFAULT_DACL { DefaultDacl: acl };
		assert_ne!(
			SetTokenInformation(
				token,
				TokenDefaultDacl,
				(&raw const dacl).cast(),
				size_of::<TOKEN_DEFAULT_DACL>() as u32
			),
			0,
			"{}",
			std::io::Error::last_os_error()
		);
	}
}

/// The SID of the account this process runs as, which lives as long as the test.
fn user() -> PSID {
	// TOKEN_USER and its SID, aligned for it since it is made of u64s, never freed.
	let buffer: &'static mut [u64; 16] = Box::leak(Box::new([0; 16]));
	let mut len = 0;
	// SAFETY: the pseudo-handle names this process's token, and the buffer is as long as it says.
	unsafe {
		assert_ne!(
			GetTokenInformation(-4isize as HANDLE, TokenUser, buffer.as_mut_ptr().cast(), 128, &mut len),
			0,
			"{}",
			std::io::Error::last_os_error()
		);
		(*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid
	}
}

/// A primary copy of this process's token, which the caller closes.
fn duplicate() -> HANDLE {
	// SAFETY: the pseudo-handle names this process, and the token opened here is closed.
	unsafe {
		let mut own: HANDLE = std::ptr::null_mut();
		assert_ne!(OpenProcessToken(-1isize as HANDLE, TOKEN_ALL_ACCESS, &mut own), 0);
		let mut token: HANDLE = std::ptr::null_mut();
		assert_ne!(
			DuplicateTokenEx(
				own,
				TOKEN_ALL_ACCESS,
				std::ptr::null(),
				SecurityImpersonation,
				TokenPrimary,
				&mut token
			),
			0,
			"{}",
			std::io::Error::last_os_error()
		);
		CloseHandle(own);
		token
	}
}

/// This process's elevated token as a terminal's UAC consent gives it, whatever elevated this
/// process: `SeSystemProfilePrivilege` held but disabled, and Administrators the owner and, beside
/// SYSTEM, the sole grantee of what it creates.
fn consented() -> HANDLE {
	let token = duplicate();
	// SAFETY: the token is open for all access, and every buffer outlives the call that uses it.
	unsafe {
		let mut privileges = TOKEN_PRIVILEGES {
			PrivilegeCount: 1,
			Privileges: [LUID_AND_ATTRIBUTES {
				Luid: LUID::default(),
				Attributes: 0,
			}],
		};
		assert_ne!(
			LookupPrivilegeValueW(
				std::ptr::null(),
				SE_SYSTEM_PROFILE_NAME,
				&mut privileges.Privileges[0].Luid
			),
			0
		);
		assert_ne!(
			AdjustTokenPrivileges(token, 0, &privileges, 0, std::ptr::null_mut(), std::ptr::null_mut()),
			0,
			"{}",
			std::io::Error::last_os_error()
		);
		owned_by(token, sid("S-1-5-32-544"));
		token
	}
}

/// The SID `text` names, which lives as long as the test.
fn sid(text: &str) -> PSID {
	let mut sid = std::ptr::null_mut();
	let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
	// SAFETY: the string is terminated; the SID is never freed.
	assert_ne!(unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) }, 0);
	sid
}

/// Runs `command` under `token`, which it closes, and waits for it: its output, in files under
/// `dir`.
fn run_as(token: HANDLE, command: Command, dir: &Path) -> Output {
	let quote = |arg: &std::ffi::OsStr| format!("\"{}\"", arg.to_string_lossy());
	let line: Vec<String> = std::iter::once(quote(command.get_program()))
		.chain(command.get_args().map(quote))
		.collect();
	let mut line: Vec<u16> = line.join(" ").encode_utf16().chain([0]).collect();
	let mut env: std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString> = std::env::vars_os().collect();
	for (key, value) in command.get_envs() {
		env.insert(key.to_owned(), value.unwrap().to_owned());
	}
	let mut block: Vec<u16> = Vec::new();
	for (key, value) in &env {
		block.extend(key.encode_wide());
		block.push(b'=' as u16);
		block.extend(value.encode_wide());
		block.push(0);
	}
	block.push(0);
	let cwd: Vec<u16> = command
		.get_current_dir()
		.unwrap()
		.as_os_str()
		.encode_wide()
		.chain([0])
		.collect();
	let (stdout, stderr) = (dir.join("stdout"), dir.join("stderr"));
	let files = [&stdout, &stderr].map(|path| std::fs::File::create(path).unwrap());
	// SAFETY: every handle and buffer outlives the calls that use it, and each handle opened here
	// is closed.
	unsafe {
		for file in &files {
			SetHandleInformation(file.as_raw_handle() as HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
		}
		let startup = STARTUPINFOW {
			cb: size_of::<STARTUPINFOW>() as u32,
			dwFlags: STARTF_USESTDHANDLES,
			hStdInput: std::ptr::null_mut(),
			hStdOutput: files[0].as_raw_handle() as HANDLE,
			hStdError: files[1].as_raw_handle() as HANDLE,
			..Default::default()
		};
		let mut process = PROCESS_INFORMATION::default();
		assert_ne!(
			CreateProcessAsUserW(
				token,
				std::ptr::null(),
				line.as_mut_ptr(),
				std::ptr::null(),
				std::ptr::null(),
				1,
				CREATE_UNICODE_ENVIRONMENT,
				block.as_ptr().cast(),
				cwd.as_ptr(),
				&startup,
				&mut process
			),
			0,
			"{}",
			std::io::Error::last_os_error()
		);
		assert_eq!(WaitForSingleObject(process.hProcess, INFINITE), WAIT_OBJECT_0);
		let mut code = 0;
		assert_ne!(GetExitCodeProcess(process.hProcess, &mut code), 0);
		for handle in [process.hProcess, process.hThread, token] {
			CloseHandle(handle);
		}
		drop(files);
		Output {
			status: std::os::windows::process::ExitStatusExt::from_raw(code),
			stdout: std::fs::read(&stdout).unwrap(),
			stderr: std::fs::read(&stderr).unwrap(),
		}
	}
}
