//! Native Linux setup in a fresh single-threaded helper, after mbx reserves the batch's CPU.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use landlock::{
	ABI, Access, AccessFs, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
	RulesetStatus,
};

pub(super) fn exec(args: &[String]) -> Result<(), String> {
	let [batch, workspace, preload, trace, executable, args @ ..] = args else {
		return Err("invalid native test batch".into());
	};
	let batch = Path::new(batch);
	let mut command = Command::new(executable);
	command.args(args);
	super::preload::scrub(&mut command);
	let marker = super::preload::witness(batch, preload)?;
	// The preload appends what each process of the batch observes, so every process inherits it, created
	// before the mounts outside TMPDIR turn read-only.
	let trace = if trace.is_empty() {
		None
	} else {
		let trace = File::options()
			.append(true)
			.create_new(true)
			.open(batch.join("trace"))
			.map_err(|e| format!("cannot create the cache trace: {e}"))?;
		Some(trace)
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
		private_mounts(&tmp).map_err(|e| format!("cannot make the test filesystem read-only outside TMPDIR: {e}. Enable private mount namespaces or pass --no-sandbox"))?;
		filesystem(
			Path::new(workspace),
			Path::new(executable),
			preload,
			&tmp,
			env.get("LD_LIBRARY_PATH"),
		)
		.map_err(|e| {
			format!("cannot restrict the test filesystem: {e}. Enable Landlock ABI 2 or newer or pass --no-sandbox")
		})?;
	}
	if let Some(trace) = &trace {
		use std::os::unix::fs::MetadataExt;
		let fd = trace.as_raw_fd();
		let id = trace
			.metadata()
			.map_err(|e| format!("cannot read the cache trace: {e}"))?;
		// SAFETY: a live descriptor of this process, which every process of the batch inherits.
		if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } == -1 {
			return Err(format!("cannot pass the cache trace: {}", io::Error::last_os_error()));
		}
		command
			.env("SWOLE_TEST_TRACE_FD", fd.to_string())
			.env("SWOLE_TEST_TRACE_ID", format!("{}:{}", id.dev(), id.ino()));
	}
	if let Some(marker) = &marker {
		// A batch outside the sandbox shares the host's scratch and ports.
		super::preload::load(&mut command, marker, preload, executable, args, workspace.is_empty())?;
	}
	let error = command.exec();
	Err(format!("cannot execute test {executable}: {error}"))
}

/// The step of the test sandbox a host refused.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Step {
	/// Unprivileged user, network, IPC, and mount namespaces.
	Namespaces,
	/// Read-only mounts outside scratch, in the new mount namespace.
	Mounts,
	/// Landlock ABI 2's filesystem policy.
	Landlock,
}

/// The hidden argument that runs this executable as [`probe`]'s child.
pub(crate) const PROBE: &str = "__sandbox";

impl Step {
	/// The exit status a probe's child ends with when this step fails.
	fn code(self) -> u8 {
		match self {
			Self::Namespaces => 2,
			Self::Mounts => 3,
			Self::Landlock => 4,
		}
	}
}

/// Sets up the sandbox in this process, as [`exec`] does before a batch, and exits: [`PROBE`]'s
/// child, with the failed step's status and its error on stderr.
pub(crate) fn probe_here() -> std::process::ExitCode {
	let tmp = std::env::temp_dir();
	let result = (|| {
		let workspace = std::env::current_dir().map_err(|e| (Step::Namespaces, e.to_string()))?;
		let exe = std::env::current_exe().map_err(|e| (Step::Namespaces, e.to_string()))?;
		namespaces().map_err(|e| (Step::Namespaces, e.to_string()))?;
		private_mounts(&tmp).map_err(|e| (Step::Mounts, e.to_string()))?;
		filesystem(&workspace, &exe, "", &tmp, None).map_err(|e| (Step::Landlock, e.to_string()))
	})();
	match result {
		Ok(()) => std::process::ExitCode::SUCCESS,
		Err((step, why)) => {
			eprint!("{why}");
			std::process::ExitCode::from(step.code())
		}
	}
}

/// Whether this host lets a batch set up the sandbox `swole test` runs it in, tried in a child of
/// `helper`, the executable batches run through, whose confinement, such as an AppArmor profile,
/// decides it. The outer error is the probe's own.
pub(crate) fn probe(helper: &Path) -> Result<Result<(), (Step, String)>, String> {
	let out = Command::new(helper)
		.arg(PROBE)
		.stdin(std::process::Stdio::null())
		.output()
		.map_err(|e| format!("cannot run {} to probe the test sandbox: {e}", helper.display()))?;
	let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
	Ok(match out.status.code() {
		Some(0) => Ok(()),
		Some(code) => match [Step::Namespaces, Step::Mounts, Step::Landlock]
			.into_iter()
			.find(|step| i32::from(step.code()) == code)
		{
			Some(step) => Err((step, why)),
			None => return Err(format!("the test sandbox probe failed ({}): {why}", out.status)),
		},
		None => {
			return Err(format!(
				"the test sandbox probe ended abnormally ({}): {why}",
				out.status
			));
		}
	})
}

fn namespaces() -> io::Result<()> {
	// SAFETY: these calls affect only this single-threaded batch launcher.
	let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
	// SAFETY: the namespace setup runs before worker threads exist and only changes this child.
	if unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNET | libc::CLONE_NEWIPC | libc::CLONE_NEWNS) } == -1
	{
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

/// Protects metadata operations outside scratch, including chmod and utimensat, which Landlock
/// does not mediate. Every inherited submount and every alias must be read-only too.
fn private_mounts(tmp: &Path) -> io::Result<()> {
	fn attributes(path: &CStr, flags: u32, set: u64, clear: u64) -> io::Result<()> {
		let attr = libc::mount_attr {
			attr_set: set,
			attr_clr: clear,
			propagation: 0,
			userns_fd: 0,
		};
		// SAFETY: path and the kernel ABI structure remain live for the syscall.
		if unsafe {
			libc::syscall(
				libc::SYS_mount_setattr,
				libc::AT_FDCWD,
				path.as_ptr(),
				flags,
				&attr,
				size_of_val(&attr),
			)
		} < 0
		{
			return Err(io::Error::last_os_error());
		}
		Ok(())
	}
	let tmp = CString::new(tmp.as_os_str().as_bytes())?;
	let recursive = libc::AT_RECURSIVE as u32;
	// No mount event from this namespace may propagate to its parent.
	// SAFETY: MS_PRIVATE takes just the live target string and ignores the null arguments.
	if unsafe {
		libc::mount(
			std::ptr::null(),
			c"/".as_ptr(),
			std::ptr::null(),
			libc::MS_PRIVATE | libc::MS_REC,
			std::ptr::null(),
		)
	} < 0
	{
		return Err(io::Error::last_os_error());
	}
	// The new bind mount gives scratch its own mount flags. Its parent and the rest of the
	// namespace stay read-only, even when the caller put TMPDIR inside the workspace.
	// SAFETY: MS_BIND takes two live paths and ignores filesystem type and data.
	if unsafe {
		libc::mount(
			tmp.as_ptr(),
			tmp.as_ptr(),
			std::ptr::null(),
			libc::MS_BIND,
			std::ptr::null(),
		)
	} < 0
	{
		return Err(io::Error::last_os_error());
	}
	attributes(c"/", recursive, libc::MOUNT_ATTR_RDONLY, 0)?;
	attributes(&tmp, 0, 0, libc::MOUNT_ATTR_RDONLY)
}

fn filesystem(
	workspace: &Path,
	executable: &Path,
	preload: &str,
	tmp: &Path,
	libraries: Option<&String>,
) -> Result<(), Box<dyn std::error::Error>> {
	// ABI 2 handles writes, creation, deletion and cross-directory renames. Truncation needs
	// ABI 3, but the read-only mounts already refuse it outside scratch.
	let abi = ABI::V2;
	let all = AccessFs::from_all(abi);
	let read = AccessFs::from_read(abi);
	let mut rules = Ruleset::default()
		.set_compatibility(CompatLevel::HardRequirement)
		.handle_access(all)?
		.create()?;
	let mut paths = vec![
		(workspace.to_path_buf(), false),
		(executable.to_path_buf(), false),
		(std::env::current_dir()?, false),
	];
	if !preload.is_empty() {
		paths.push((preload.into(), false));
	}
	for dir in [
		"/lib",
		"/lib64",
		"/usr/lib",
		"/usr/lib64",
		"/bin",
		"/usr/bin",
		"/nix/store",
		"/usr/local/lib",
		"/usr/local/lib64",
		"/etc/ld.so.cache",
		"/etc/hosts",
		"/etc/host.conf",
		"/etc/nsswitch.conf",
		"/etc/resolv.conf",
		"/etc/gai.conf",
		"/etc/ssl/certs",
		"/etc/pki/tls/certs",
		"/proc/self/fd",
	] {
		let dir = Path::new(dir);
		match dir.try_exists() {
			Ok(true) => paths.push((dir.to_owned(), true)),
			Ok(false) => {}
			Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
			Err(error) => return Err(error.into()),
		}
	}
	if let Some(libraries) = libraries {
		for dir in std::env::split_paths(libraries) {
			if dir.is_absolute() {
				match dir.try_exists() {
					Ok(true) => paths.push((dir, true)),
					Ok(false) => {}
					Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
					Err(error) => return Err(error.into()),
				}
			}
		}
	}
	for (path, optional) in paths {
		let access = if path.is_dir() {
			read
		} else {
			read & !landlock::BitFlags::from(AccessFs::ReadDir)
		};
		let Some(fd) = optional_path_fd(&path, optional)? else {
			continue;
		};
		rules = rules.add_rule(PathBeneath::new(fd, access))?;
	}
	// These character devices discard writes. They do not expose writable host files.
	for device in ["/dev/null", "/dev/zero", "/dev/full"] {
		let path = Path::new(device);
		match path.try_exists() {
			Ok(true) => {
				let Some(fd) = optional_path_fd(path, true)? else {
					continue;
				};
				rules = rules.add_rule(PathBeneath::new(fd, AccessFs::ReadFile | AccessFs::WriteFile))?;
			}
			Ok(false) => {}
			Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
			Err(error) => return Err(error.into()),
		}
	}
	let status = rules
		.add_rule(PathBeneath::new(PathFd::new(tmp)?, all))?
		.restrict_self()?;
	if status.ruleset != RulesetStatus::FullyEnforced {
		return Err("Landlock did not enforce the full filesystem policy".into());
	}
	Ok(())
}

fn optional_path_permission_denied(error: &io::Error) -> bool {
	error.kind() == io::ErrorKind::PermissionDenied
}

fn optional_path_fd(path: &Path, optional: bool) -> Result<Option<PathFd>, landlock::PathFdError> {
	match PathFd::new(path) {
		Ok(fd) => Ok(Some(fd)),
		Err(landlock::PathFdError::OpenCall { source, .. }) if optional && optional_path_permission_denied(&source) => {
			Ok(None)
		}
		Err(error) => Err(error),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn optional_host_path_permission_denied_is_skipped() {
		assert!(optional_path_permission_denied(&io::Error::from_raw_os_error(
			libc::EACCES
		)));
		assert!(!optional_path_permission_denied(&io::Error::from_raw_os_error(
			libc::ENOENT
		)));
	}

	#[test]
	#[cfg(unix)]
	fn optional_mode_zero_host_path_is_skipped() {
		use std::os::unix::fs::PermissionsExt;
		let scratch = crate::cargo::Scratch::create().unwrap();
		let parent = scratch.0.join("unreadable");
		let child = parent.join("lib");
		std::fs::create_dir_all(&parent).unwrap();
		std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o0)).unwrap();
		let result = optional_path_fd(&child, true);
		std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
		assert!(result.as_ref().unwrap().is_none(), "{result:?}");
	}
}
