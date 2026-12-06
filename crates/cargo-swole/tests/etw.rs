//! swole's hardware counts on Windows end to end, through its elevated ETW session: the harness's
//! threaded fixtures, whose workers a count holds, and an unelevated launch, which times by wall
//! clock and says why it counts nothing.

#![cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]

use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::process::{Command, Output};

mod common;
use common::scratch;

use serde_json::Value;
use windows_sys::Win32::{
	Foundation::{CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0},
	Security::{
		Authorization::ConvertStringSidToSidW, CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, SID_AND_ATTRIBUTES,
		SetTokenInformation, TOKEN_ALL_ACCESS, TOKEN_MANDATORY_LABEL, TokenIntegrityLevel,
	},
	System::SystemServices::SE_GROUP_INTEGRITY,
	System::Threading::{
		CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, GetExitCodeProcess, INFINITE, OpenProcessToken,
		PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW, WaitForSingleObject,
	},
};

const FIXTURES: [&str; 4] = ["alone", "spawned[10000]", "spawned[100000]", "handed"];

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
	let [alone, few, many, handed] = [0, 1, 2, 3].map(|i| &rows[i]);
	// Its counts see only the calls they count, so no worker seen leaves its coverage unknown.
	assert!(alone.get("threaded").is_none(), "{alone}");
	for row in [few, many, handed] {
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
	// A worker there before the call, which spins 100,000 turns for it.
	assert!(instructions(handed) > 200_000.0, "{}", instructions(handed));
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
	for row in rows(&report) {
		assert!(
			row["head"]["time"].is_object() && row["head"].get("instructions:uk").is_none(),
			"{row}"
		);
	}
}

/// Runs `command` as this account does from a terminal it did not elevate: under a token with
/// the Administrators group for denying alone, no privilege but change notify, and medium
/// integrity; its output in files under `dir`.
fn unelevated(command: Command, dir: &Path) -> Output {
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
		let mut own: HANDLE = std::ptr::null_mut();
		assert_ne!(OpenProcessToken(-1isize as HANDLE, TOKEN_ALL_ACCESS, &mut own), 0);
		let mut administrators = std::ptr::null_mut();
		let sid: Vec<u16> = "S-1-5-32-544".encode_utf16().chain([0]).collect();
		assert_ne!(ConvertStringSidToSidW(sid.as_ptr(), &mut administrators), 0);
		let deny = SID_AND_ATTRIBUTES {
			Sid: administrators,
			Attributes: 0,
		};
		let mut token: HANDLE = std::ptr::null_mut();
		assert_ne!(
			CreateRestrictedToken(
				own,
				DISABLE_MAX_PRIVILEGE,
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
		let mut medium = std::ptr::null_mut();
		let sid: Vec<u16> = "S-1-16-8192".encode_utf16().chain([0]).collect();
		assert_ne!(ConvertStringSidToSidW(sid.as_ptr(), &mut medium), 0);
		let label = TOKEN_MANDATORY_LABEL {
			Label: SID_AND_ATTRIBUTES {
				Sid: medium,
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
		for handle in [process.hProcess, process.hThread, token, own] {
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
