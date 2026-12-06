//! Native Linux setup in a fresh single-threaded helper, after mbx reserves the batch's CPU.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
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
	let [batch, workspace, preload, warp, trace, executable, args @ ..] = args else {
		return Err("invalid native test batch".into());
	};
	let batch = Path::new(batch);
	let mut command = Command::new(executable);
	command
		.args(args)
		.env_remove("SWOLE_TEST_SEED")
		.env_remove("SWOLE_TEST_WARP")
		.env_remove("SWOLE_TEST_LOADED_FD")
		.env_remove("SWOLE_TEST_TRACE_FD")
		.env_remove("SWOLE_TEST_TRACE_ID");
	let marker = if preload.is_empty() {
		None
	} else {
		let marker =
			File::create_new(batch.join("loaded")).map_err(|e| format!("cannot create preload witness: {e}"))?;
		Some(marker)
	};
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
		let fd = marker.as_raw_fd();
		// SAFETY: a live writable descriptor, inherited only until the preload constructor closes it.
		if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } == -1 {
			return Err(format!("cannot pass preload witness: {}", io::Error::last_os_error()));
		}
		command
			.env("LD_PRELOAD", preload)
			.env("SWOLE_TEST_LOADED_FD", fd.to_string());
		if workspace.is_empty() {
			// Batches sharing host scratch and ports need distinct, replayable random streams.
			let mut seed = DefaultHasher::new();
			Path::new(executable).file_name().hash(&mut seed);
			args.hash(&mut seed);
			command.env("SWOLE_TEST_SEED", seed.finish().to_string());
		}
		if !warp.is_empty() {
			command.env("SWOLE_TEST_WARP", warp);
		}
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

/// Whether this host lets a batch set up the sandbox `swole test` runs it in, as [`exec`] does:
/// its namespaces, the read-only mounts outside scratch, and Landlock, tried in a child that exits
/// after, so nothing outside it changes. Call it only while no other thread runs, since the child
/// allocates after the fork. The outer error is the probe's own.
pub(crate) fn probe() -> Result<Result<(), (Step, String)>, String> {
	use std::io::{Read, Write};
	let tmp = std::env::temp_dir();
	let workspace = std::env::current_dir().map_err(|e| format!("cannot read the working directory: {e}"))?;
	let exe = std::env::current_exe().map_err(|e| format!("cannot locate swole itself: {e}"))?;
	let (mut reader, mut writer) = io::pipe().map_err(|e| format!("cannot probe the test sandbox: {e}"))?;
	// SAFETY: the caller runs no other thread, so the child may allocate.
	let pid = unsafe { libc::fork() };
	if pid == 0 {
		drop(reader);
		let result = namespaces()
			.map_err(|e| (1, e.to_string()))
			.and_then(|()| private_mounts(&tmp).map_err(|e| (2, e.to_string())))
			.and_then(|()| filesystem(&workspace, &exe, "", &tmp, None).map_err(|e| (3, e.to_string())));
		let code = match result {
			Ok(()) => 0,
			Err((code, why)) => {
				let _ = writer.write_all(why.as_bytes());
				code
			}
		};
		// SAFETY: ends the child without running the parent's exit handlers.
		unsafe { libc::_exit(code) };
	}
	if pid == -1 {
		return Err(format!("cannot probe the test sandbox: {}", io::Error::last_os_error()));
	}
	drop(writer);
	let mut why = String::new();
	let read = reader.read_to_string(&mut why);
	let mut status = 0;
	// SAFETY: the child just forked, which only this waits for.
	while unsafe { libc::waitpid(pid, &mut status, 0) } == -1 {
		let err = io::Error::last_os_error();
		if err.kind() != io::ErrorKind::Interrupted {
			return Err(format!("cannot probe the test sandbox: {err}"));
		}
	}
	read.map_err(|e| format!("cannot probe the test sandbox: {e}"))?;
	Ok(match libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status)) {
		Some(0) => Ok(()),
		Some(1) => Err((Step::Namespaces, why)),
		Some(2) => Err((Step::Mounts, why)),
		Some(3) => Err((Step::Landlock, why)),
		_ => return Err(format!("the test sandbox probe ended abnormally ({status})")),
	})
}

fn namespaces() -> io::Result<()> {
	// SAFETY: these calls affect only this single-threaded batch launcher.
	let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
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
	// These character devices discard writes. They do not expose writable host files.
	for device in ["/dev/null", "/dev/zero", "/dev/full"] {
		let path = Path::new(device);
		if path.try_exists()? {
			rules = rules.add_rule(PathBeneath::new(
				PathFd::new(path)?,
				AccessFs::ReadFile | AccessFs::WriteFile,
			))?;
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
