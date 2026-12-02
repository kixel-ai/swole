//! Native Linux setup in a fresh single-threaded helper, after mbx reserves the batch's CPU.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use landlock::{
	ABI, Access, AccessFs, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
	RulesetStatus,
};

pub(super) fn exec(args: &[String]) -> Result<(), String> {
	let [batch, workspace, preload, warp, executable, args @ ..] = args else {
		return Err("invalid native test batch".into());
	};
	let batch = Path::new(batch);
	let mut command = Command::new(executable);
	command
		.args(args)
		.env_remove("SWOLE_TEST_WARP")
		.env_remove("SWOLE_TEST_LOADED_FD");
	let marker = if preload.is_empty() {
		None
	} else {
		let marker =
			File::create_new(batch.join("loaded")).map_err(|e| format!("cannot create preload witness: {e}"))?;
		Some(marker)
	};
	if !workspace.is_empty() {
		let tmp = batch.join("tmp");
		let env_file = batch.join("env.json");
		let bytes = fs::read(&env_file).map_err(|e| format!("cannot read batch environment: {e}"))?;
		let env: BTreeMap<String, String> =
			serde_json::from_slice(&bytes).map_err(|e| format!("invalid batch environment: {e}"))?;
		fs::create_dir(&tmp).map_err(|e| format!("cannot create batch TMPDIR: {e}"))?;
		command
			.env_clear()
			.envs(&env)
			.env("TMPDIR", &tmp)
			.env("CARGO_TARGET_TMPDIR", &tmp)
			.env("HOME", &tmp);
		if std::env::var_os("MBX_SCHED_DISABLE").is_some() {
			command.env("MBX_SCHED_DISABLE", "1");
		}
		namespaces().map_err(|e| {
			format!(
				"cannot set up the test namespaces: {e}. Allow unprivileged user namespaces for swole or pass --no-sandbox"
			)
		})?;
		filesystem(
			Path::new(workspace),
			Path::new(executable),
			preload,
			&tmp,
			env.get("LD_LIBRARY_PATH"),
		)
		.map_err(|e| {
			format!("cannot restrict the test filesystem: {e}. Enable Landlock ABI 3 or newer or pass --no-sandbox")
		})?;
	}
	if let Some(marker) = &marker {
		let fd = marker.as_raw_fd();
		// SAFETY: a live writable descriptor, inherited only until the preload constructor closes it.
		if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } == -1 {
			return Err(format!("cannot pass preload witness: {}", io::Error::last_os_error()));
		}
		command
			.env("LD_PRELOAD", preload)
			.env("SWOLE_TEST_LOADED_FD", fd.to_string());
		if !warp.is_empty() {
			command.env("SWOLE_TEST_WARP", warp);
		}
	}
	let error = command.exec();
	Err(format!("cannot execute test {executable}: {error}"))
}

fn namespaces() -> io::Result<()> {
	// SAFETY: these calls affect only this single-threaded batch launcher.
	let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
	if unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNET | libc::CLONE_NEWIPC) } == -1 {
		return Err(io::Error::last_os_error());
	}
	fn map(path: &str, value: String) -> io::Result<()> {
		fs::write(path, value).map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))
	}
	map("/proc/self/uid_map", format!("{uid} {uid} 1"))?;
	map("/proc/self/setgroups", "deny".into())?;
	map("/proc/self/gid_map", format!("{gid} {gid} 1"))?;
	// SAFETY: the fresh network namespace has only lo. Both ioctls take this initialized ifreq.
	unsafe {
		let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
		if fd == -1 {
			return Err(io::Error::last_os_error());
		}
		let fd = OwnedFd::from_raw_fd(fd);
		let mut interface: libc::ifreq = std::mem::zeroed();
		interface.ifr_name[0] = b'l' as _;
		interface.ifr_name[1] = b'o' as _;
		if libc::ioctl(fd.as_raw_fd(), libc::SIOCGIFFLAGS, &mut interface) == -1 {
			return Err(io::Error::last_os_error());
		}
		interface.ifr_ifru.ifru_flags |= libc::IFF_UP as libc::c_short;
		if libc::ioctl(fd.as_raw_fd(), libc::SIOCSIFFLAGS, &interface) == -1 {
			return Err(io::Error::last_os_error());
		}
		// A test started by root must also lose the namespace setup capabilities on exec.
		if libc::prctl(
			libc::PR_SET_SECUREBITS,
			libc::SECBIT_NOROOT | libc::SECBIT_NOROOT_LOCKED,
			0,
			0,
			0,
		) == -1
		{
			return Err(io::Error::last_os_error());
		}
		// Landlock applies to new opens. A scheduler or caller may have left descriptors
		// open from outside this namespace; only stdio and our constructor witness survive.
		if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) == -1 {
			return Err(io::Error::last_os_error());
		}
	}
	Ok(())
}

fn filesystem(
	workspace: &Path,
	executable: &Path,
	preload: &str,
	tmp: &Path,
	libraries: Option<&String>,
) -> Result<(), Box<dyn std::error::Error>> {
	// ABI 3 handles truncation as well as writes, creation, deletion and cross-directory renames.
	let abi = ABI::V3;
	let all = AccessFs::from_all(abi);
	let read = AccessFs::from_read(abi);
	let mut rules = Ruleset::default()
		.set_compatibility(CompatLevel::HardRequirement)
		.handle_access(all)?
		.create()?;
	let mut paths = vec![
		workspace.to_path_buf(),
		executable.to_path_buf(),
		std::env::current_dir()?,
	];
	if !preload.is_empty() {
		paths.push(preload.into());
	}
	for dir in [
		"/lib",
		"/lib64",
		"/usr/lib",
		"/usr/lib64",
		"/bin",
		"/usr/bin",
		"/nix/store",
		"/etc/ld.so.cache",
		"/dev/null",
		"/dev/zero",
	] {
		let dir = Path::new(dir);
		if dir.try_exists()? {
			paths.push(dir.to_owned());
		}
	}
	if let Some(libraries) = libraries {
		for dir in std::env::split_paths(libraries) {
			if dir.is_absolute() && dir.try_exists()? {
				paths.push(dir);
			}
		}
	}
	for path in paths {
		let access = if path.is_dir() {
			read
		} else {
			read & !landlock::BitFlags::from(AccessFs::ReadDir)
		};
		rules = rules.add_rule(PathBeneath::new(PathFd::new(&path)?, access))?;
	}
	let status = rules
		.add_rule(PathBeneath::new(PathFd::new(tmp)?, all))?
		.restrict_self()?;
	if status.ruleset != RulesetStatus::FullyEnforced {
		return Err("Landlock did not enforce the full filesystem policy".into());
	}
	Ok(())
}
