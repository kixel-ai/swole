//! Where the capturing runner keeps captured Cargo environments on Windows, out of other
//! accounts' reach.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::{
	Foundation::{
		DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_INSUFFICIENT_BUFFER, GENERIC_ALL, GENERIC_WRITE, HANDLE,
		INVALID_HANDLE_VALUE, LUID, LocalFree, WAIT_OBJECT_0,
	},
	Security::{
		ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, AddAccessAllowedAce, AdjustTokenPrivileges,
		Authorization::{
			ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
			GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
		},
		CreateRestrictedToken, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE, GetAce, GetLengthSid,
		GetTokenInformation, INHERIT_ONLY_ACE, InitializeAcl, LUA_TOKEN, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
		OWNER_SECURITY_INFORMATION, PSID, SE_PRIVILEGE_ENABLED, SE_SYSTEM_PROFILE_NAME, SECURITY_ATTRIBUTES,
		SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_PRIVILEGES, TOKEN_ASSIGN_PRIMARY,
		TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL,
		TOKEN_OWNER, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenDefaultDacl, TokenElevation, TokenIntegrityLevel,
		TokenOwner, TokenUser,
	},
	Storage::FileSystem::{
		CreateDirectoryW, DELETE, FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, WRITE_DAC, WRITE_OWNER,
	},
	System::{
		Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
		Environment::GetCommandLineW,
		JobObjects::{
			AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
			JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
		},
		SystemInformation::{GetSystemCpuSetInformation, GetSystemWindowsDirectoryW, SYSTEM_CPU_SET_INFORMATION},
		SystemServices::SECURITY_MANDATORY_MEDIUM_RID,
		SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, SE_GROUP_INTEGRITY},
		Threading::{
			CREATE_SUSPENDED, CreateProcessAsUserW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
			GetCurrentProcess, GetExitCodeProcess, GetProcessAffinityMask, GetProcessGroupAffinity, INFINITE,
			InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess, OpenProcessToken,
			PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread,
			STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, SetProcessAffinityMask, TerminateProcess,
			UpdateProcThreadAttribute, WaitForSingleObject,
		},
	},
	UI::Shell::GetUserProfileDirectoryW,
};

// GetCurrentProcessToken() is the Windows SDK pseudo-handle for the process access token.
const PROCESS_TOKEN: HANDLE = -4isize as HANDLE;

/// Accounts besides this one that may replace any directory: SYSTEM, Administrators, and
/// TrustedInstaller, which owns the Windows directory. OWNER RIGHTS is the owner, which is
/// checked on its own.
const TRUSTED: [&str; 4] = [
	"S-1-5-18",
	"S-1-5-32-544",
	"S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
	"S-1-3-4",
];

/// The directory to create a capture directory in, resolved, so no link on the way can lead
/// elsewhere later, as a DOS or UNC path, which build scripts a probe compiles there need: the
/// user profile, which Windows manages for this account, or for an account run without one, as
/// `runas /noprofile` does, `TEMP`, either once only this account and the system can replace it
/// or what holds it.
pub(crate) fn capture_parent() -> Result<PathBuf, String> {
	ordinary(&choose(profile_directory(), std::env::temp_dir())?)
}

/// `canonical`, a verbatim path, as the DOS or UNC path Git and build scripts need, once it
/// still names the same directory, since verbatim components can have other Win32 semantics.
pub(crate) fn ordinary(canonical: &Path) -> Result<PathBuf, String> {
	let raw = canonical
		.to_str()
		.ok_or_else(|| format!("{} is not UTF-8", canonical.display()))?;
	let ordinary = if let Some(share) = raw.strip_prefix(r"\\?\UNC\") {
		PathBuf::from(format!(r"\\{share}"))
	} else {
		PathBuf::from(raw.strip_prefix(r"\\?\").unwrap_or(raw))
	};
	if !ordinary.is_absolute() || ordinary.canonicalize().ok().as_deref() != Some(canonical) {
		return Err(format!(
			"{} cannot be named by a DOS or UNC path for Git and Cargo",
			canonical.display()
		));
	}
	Ok(ordinary)
}

fn choose(profile: std::io::Result<PathBuf>, temp: PathBuf) -> Result<PathBuf, String> {
	let missing = match profile {
		Ok(profile) => match profile.canonicalize() {
			Ok(real) if real.is_dir() => {
				return guarded(&real)
					.map_err(|e| format!("the Windows user profile cannot hold captured environments: {e}"));
			}
			Ok(_) => {
				return Err(format!(
					"the Windows user profile {} is not a directory",
					profile.display()
				));
			}
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => format!("{} does not exist", profile.display()),
			Err(e) => {
				return Err(format!(
					"cannot read the Windows user profile {}: {e}",
					profile.display()
				));
			}
		},
		Err(e) => e.to_string(),
	};
	guarded(&temp).map_err(|e| {
		format!("this account has no Windows user profile ({missing}), and TEMP cannot hold captured environments: {e}")
	})
}

/// `dir` resolved, once only this account, its owner, and the system can rename, delete, or
/// re-ACL it or any directory holding it, so no other account can replace a directory created
/// in it.
fn guarded(dir: &Path) -> Result<PathBuf, String> {
	let dir = dir
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
	let user = user_sid().map_err(|e| format!("cannot read this account's SID: {e}"))?;
	for (i, ancestor) in dir.ancestors().enumerate() {
		let mut rights = WRITE_DAC | WRITE_OWNER | FILE_DELETE_CHILD | GENERIC_ALL;
		// A volume's root cannot be renamed, so deleting it replaces nothing.
		if ancestor.parent().is_some() {
			rights |= DELETE;
		}
		// Writing the data or attributes of the directory a capture directory is created in
		// allows making it a mount point once it is empty. A directory holding another never is.
		if i == 0 {
			rights |= FILE_WRITE_DATA | FILE_WRITE_ATTRIBUTES | GENERIC_WRITE;
		}
		replaceable(ancestor, &user, rights, false).map_err(|e| {
			if i == 0 {
				e
			} else {
				format!("{e}, and holds {}", dir.display())
			}
		})?;
	}
	Ok(dir)
}

/// Creates `dir` owner-only, or where it already is, fails unless no account besides this one
/// and the system has any access to it or what it holds, so a directory swole keeps across runs
/// in one other accounts may add to, as its cache in `TEMP`, stays this account's.
pub(crate) fn kept_directory(dir: &Path) -> Result<(), String> {
	match private_directory(dir) {
		Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
		created => return created.map_err(|e| format!("cannot create {}: {e}", dir.display())),
	}
	let user = user_sid().map_err(|e| format!("cannot read this account's SID: {e}"))?;
	replaceable(dir, &user, u32::MAX, true).map_err(|e| format!("{} is not this account's alone: {e}", dir.display()))
}

/// Fails if an account besides `user` and the trusted ones owns `dir` or holds any of `rights`
/// on it, or with `inherited`, on what it holds.
fn replaceable(dir: &Path, user: &str, rights: u32, inherited: bool) -> Result<(), String> {
	let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
	let mut owner: PSID = std::ptr::null_mut();
	let mut dacl: *mut ACL = std::ptr::null_mut();
	let mut descriptor = std::ptr::null_mut();
	// SAFETY: the path is terminated, and the owner and DACL point into the descriptor, which
	// lives until the LocalFree below.
	let status = unsafe {
		GetNamedSecurityInfoW(
			path.as_ptr(),
			SE_FILE_OBJECT,
			OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
			&mut owner,
			std::ptr::null_mut(),
			&mut dacl,
			std::ptr::null_mut(),
			&mut descriptor,
		)
	};
	if status != 0 {
		return Err(format!(
			"cannot read {}'s ACL: {}",
			dir.display(),
			std::io::Error::from_raw_os_error(status as i32)
		));
	}
	let trusted = |sid: &str| sid == user || TRUSTED.contains(&sid);
	let checked = (|| {
		let owner = sid_string(owner).map_err(|e| format!("cannot read {}'s owner: {e}", dir.display()))?;
		if !trusted(&owner) {
			return Err(format!("{} is owned by {owner}", dir.display()));
		}
		if dacl.is_null() {
			return Err(format!(
				"{} has no ACL, so every account has full access",
				dir.display()
			));
		}
		// SAFETY: the DACL is a valid ACL in the descriptor.
		let count = unsafe { (*dacl).AceCount };
		for index in 0..u32::from(count) {
			let mut ace = std::ptr::null_mut();
			// SAFETY: the index is within the ACL's count, and the ACE lives in the descriptor.
			if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
				return Err(format!(
					"cannot read {}'s ACL: {}",
					dir.display(),
					std::io::Error::last_os_error()
				));
			}
			// SAFETY: every ACE starts with its header.
			let header = unsafe { *(ace as *const ACE_HEADER) };
			if u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE
				|| (!inherited && header.AceFlags & INHERIT_ONLY_ACE as u8 != 0)
			{
				continue;
			}
			if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE {
				return Err(format!(
					"{}'s ACL has an entry of type {}, which swole cannot evaluate",
					dir.display(),
					header.AceType
				));
			}
			let ace = ace as *const ACCESS_ALLOWED_ACE;
			// SAFETY: an allowed ACE's SID starts at its SidStart field.
			let (mask, sid) = unsafe { ((*ace).Mask, std::ptr::addr_of!((*ace).SidStart) as PSID) };
			if mask & rights == 0 {
				continue;
			}
			let sid = sid_string(sid).map_err(|e| format!("cannot read {}'s ACL: {e}", dir.display()))?;
			if !trusted(&sid) {
				return Err(format!("{sid} may replace {} (access mask {mask:#x})", dir.display()));
			}
		}
		Ok(())
	})();
	// SAFETY: GetNamedSecurityInfoW allocated the descriptor with LocalAlloc.
	unsafe { LocalFree(descriptor) };
	checked
}

/// The SID of the account this process runs as.
fn user_sid() -> std::io::Result<String> {
	token_sid(PROCESS_TOKEN, TokenUser)
}

/// The SID `token`'s `class`, `TokenUser` or `TokenIntegrityLevel`, holds, as a string: each is a
/// SID and its attributes, as TOKEN_USER and TOKEN_MANDATORY_LABEL lay them out alike.
fn token_sid(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> std::io::Result<String> {
	let mut len = 0;
	// SAFETY: the first call asks for the buffer length, the second fills a buffer that long,
	// aligned for TOKEN_USER since it is made of u64s.
	unsafe {
		GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut len);
		let mut buffer = vec![0u64; (len as usize).div_ceil(8)];
		if GetTokenInformation(token, class, buffer.as_mut_ptr().cast(), len, &mut len) == 0 {
			return Err(std::io::Error::last_os_error());
		}
		sid_string((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid)
	}
}

fn sid_string(sid: PSID) -> std::io::Result<String> {
	let mut string = std::ptr::null_mut();
	// SAFETY: the SID is valid, and the string is terminated and LocalAlloc'd.
	unsafe {
		if ConvertSidToStringSidW(sid, &mut string) == 0 {
			return Err(std::io::Error::last_os_error());
		}
		let len = (0..).take_while(|&i| *string.add(i) != 0).count();
		let sid = String::from_utf16_lossy(std::slice::from_raw_parts(string, len));
		LocalFree(string.cast());
		Ok(sid)
	}
}

/// Windows manages this profile for the current token. A user-supplied TEMP may be shared
/// and grant other accounts the right to replace child directories by name.
fn profile_directory() -> std::io::Result<PathBuf> {
	let mut len = 0;
	// SAFETY: the first call asks for the buffer length including the NUL, the second fills it.
	unsafe {
		GetUserProfileDirectoryW(PROCESS_TOKEN, std::ptr::null_mut(), &mut len);
		let error = std::io::Error::last_os_error();
		if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) || len == 0 {
			return Err(error);
		}
		let mut path = vec![0; len as usize];
		if GetUserProfileDirectoryW(PROCESS_TOKEN, path.as_mut_ptr(), &mut len) == 0 {
			return Err(std::io::Error::last_os_error());
		}
		Ok(PathBuf::from(OsString::from_wide(&path[..len as usize - 1])))
	}
}

/// Creates `dir` with an inheritable owner-only ACL, failing if it exists, so captured
/// environment variables stay private whatever its parent grants.
pub(crate) fn private_directory(dir: &Path) -> std::io::Result<()> {
	directory(dir, windows_sys::w!("D:P(A;OICI;FA;;;OW)"))
}

/// Creates `dir` for SYSTEM and Administrators alone, which a token with Administrators for
/// denying alone, as swole's unelevated run holds, cannot open. Its owner, which is this account
/// where the elevated token's default owner is, as the built-in Administrator's or one with UAC
/// off, holds only READ_CONTROL (OWNER RIGHTS), so the run never re-ACLs it by the owner's implicit
/// WRITE_DAC, whether or not Windows withholds that from the run's token.
pub(crate) fn administrators_directory(dir: &Path) -> std::io::Result<()> {
	directory(dir, ADMINISTRATORS)
}

const ADMINISTRATORS: *const u16 = windows_sys::w!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;RC;;;OW)");

/// The Windows directory's `Temp`, by the system's own word rather than a variable: a directory
/// whose entries, and what holds it, only administrators may replace, unlike a user profile,
/// whose own account may rename any entry of it, as an unelevated build script can.
pub(crate) fn system_temp() -> Result<PathBuf, String> {
	let mut buffer = vec![0u16; 1024];
	// SAFETY: the buffer is as long as it says.
	let len = unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
	if len == 0 || len >= buffer.len() {
		return Err(format!(
			"cannot find the Windows directory: {}",
			std::io::Error::last_os_error()
		));
	}
	Ok(PathBuf::from(OsString::from_wide(&buffer[..len])).join("Temp"))
}

fn directory(dir: &Path, sddl: *const u16) -> std::io::Result<()> {
	let path: Vec<u16> = verbatim(dir)?.as_os_str().encode_wide().chain([0]).collect();
	let mut descriptor = std::ptr::null_mut();
	// SAFETY: both input strings are terminated. The converted descriptor lives through creation.
	unsafe {
		if ConvertStringSecurityDescriptorToSecurityDescriptorW(
			sddl,
			SDDL_REVISION_1,
			&mut descriptor,
			std::ptr::null_mut(),
		) == 0
		{
			return Err(std::io::Error::last_os_error());
		}
		let security = SECURITY_ATTRIBUTES {
			nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
			lpSecurityDescriptor: descriptor,
			bInheritHandle: 0,
		};
		let result = if CreateDirectoryW(path.as_ptr(), &security) != 0 {
			Ok(())
		} else {
			Err(std::io::Error::last_os_error())
		};
		LocalFree(descriptor);
		result
	}
}

/// `dir`, an absolute DOS or UNC path such as [`ordinary`] gives, in its extended-length form,
/// so creating a directory deep in a profile is not held to `MAX_PATH`.
fn verbatim(dir: &Path) -> std::io::Result<PathBuf> {
	let raw = dir.as_os_str().to_string_lossy();
	if raw.starts_with(r"\\?\") {
		return Ok(dir.to_path_buf());
	}
	let relative = dir
		.components()
		.any(|part| matches!(part, std::path::Component::CurDir | std::path::Component::ParentDir));
	if !dir.is_absolute() || relative || raw.contains('/') {
		return Err(std::io::Error::other(format!(
			"{} is not an absolute DOS or UNC path",
			dir.display()
		)));
	}
	Ok(PathBuf::from(match raw.strip_prefix(r"\\") {
		Some(share) => format!(r"\\?\UNC\{share}"),
		None => format!(r"\\?\{raw}"),
	}))
}

/// The CPUs swole times and counts a benchmark on: on a hybrid host, the performance cores of
/// the first processor group swole may run on, so every pass runs on one kind of core, as the
/// counts' events mean one microarchitecture's; none on a host with one kind, whose scheduler
/// may place a benchmark anywhere.
pub(crate) fn hybrid_cores() -> Result<Option<Vec<usize>>, String> {
	if primary_group()? != Some(0) {
		return Ok(None);
	}
	let (performance, hybrid) = performance()?;
	Ok(hybrid.then_some(performance))
}

/// The processor group Windows runs swole in, whose CPUs its affinity mask covers: the first,
/// unless the host has more than 64 logical processors, and none when swole spans several.
pub(crate) fn primary_group() -> Result<Option<u16>, String> {
	let mut groups = [0u16; 4];
	let mut count = groups.len() as u16;
	// SAFETY: the buffer holds as many groups as `count` says.
	if unsafe { GetProcessGroupAffinity(GetCurrentProcess(), &mut count, groups.as_mut_ptr()) } == 0 {
		let e = std::io::Error::last_os_error();
		if e.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER as i32) {
			return Ok(None);
		}
		return Err(format!("cannot read the processor groups swole runs in: {e}"));
	}
	Ok(match &groups[..usize::from(count)] {
		[group] => Some(*group),
		_ => None,
	})
}

/// The first processor group's CPUs swole may run on of its highest efficiency class, the
/// performance cores of a hybrid host, and whether the host has another class. Swole must run in
/// that group, as [`primary_group`] says, for its affinity mask to name them.
pub(crate) fn performance() -> Result<(Vec<usize>, bool), String> {
	let (mut process, mut system) = (0usize, 0usize);
	// SAFETY: the pseudo-handle names this process, and both masks are writable.
	if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system) } == 0 {
		return Err(format!(
			"cannot read the CPUs swole may run on: {}",
			std::io::Error::last_os_error()
		));
	}
	let cpus: Vec<(u8, usize)> = cpu_sets()?
		.into_iter()
		.filter(|&(_, index)| process & 1 << index != 0)
		.collect();
	let Some(&(best, _)) = cpus.iter().max() else {
		return Err("swole may run on none of the first processor group's CPUs".to_owned());
	};
	let hybrid = cpus.iter().any(|&(class, _)| class != best);
	let mut performance: Vec<usize> = cpus
		.into_iter()
		.filter(|&(class, _)| class == best)
		.map(|(_, index)| index)
		.collect();
	performance.sort_unstable();
	Ok((performance, hybrid))
}

/// Each CPU of the first processor group, by its efficiency class and logical index, which an
/// affinity mask covers.
pub(crate) fn cpu_sets() -> Result<Vec<(u8, usize)>, String> {
	let mut len = 0;
	// SAFETY: the first call asks for the length, the second fills a buffer that long, aligned
	// for SYSTEM_CPU_SET_INFORMATION since it is made of u64s.
	let mut buffer = unsafe {
		GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut len, std::ptr::null_mut(), 0);
		let mut buffer = vec![0u64; (len as usize).div_ceil(8)];
		if GetSystemCpuSetInformation(buffer.as_mut_ptr().cast(), len, &mut len, std::ptr::null_mut(), 0) == 0 {
			return Err(format!("cannot list the CPU sets: {}", std::io::Error::last_os_error()));
		}
		buffer
	};
	let base = buffer.as_mut_ptr().cast::<u8>();
	let mut cpus = Vec::new();
	let mut offset = 0;
	while offset < len as usize {
		// SAFETY: each entry lies within what Windows wrote, and a CPU set entry's union holds its CpuSet.
		let (size, set) = unsafe {
			let info = &*base.add(offset).cast::<SYSTEM_CPU_SET_INFORMATION>();
			(info.Size as usize, info.Anonymous.CpuSet)
		};
		let index = usize::from(set.LogicalProcessorIndex);
		if set.Group == 0 && index < usize::BITS as usize {
			cpus.push((set.EfficiencyClass, index));
		}
		if size == 0 {
			break;
		}
		offset += size;
	}
	Ok(cpus)
}

/// Pins `child`, which started suspended, to `cpus`, then lets it run; or ends it, so none of its
/// threads runs elsewhere.
pub(crate) fn pin(child: &mut std::process::Child, cpus: &[usize]) -> Result<(), String> {
	let process = child.as_raw_handle() as HANDLE;
	let pinned = set_affinity(process, cpus).and_then(|()| crate::inject::resume(process));
	if let Err(err) = pinned {
		let _ = child.kill();
		let _ = child.wait();
		return Err(err);
	}
	Ok(())
}

/// Pins `process`, which has not yet run, to `cpus`.
pub(crate) fn set_affinity(process: HANDLE, cpus: &[usize]) -> Result<(), String> {
	if cpus.iter().any(|&cpu| cpu >= usize::BITS as usize) {
		return Err(format!(
			"cannot pin a process to CPUs {cpus:?}, past the first processor group"
		));
	}
	let mask = cpus.iter().fold(0usize, |mask, &cpu| mask | 1 << cpu);
	// SAFETY: a process handle the caller holds open.
	if unsafe { SetProcessAffinityMask(process, mask) } == 0 {
		return Err(format!(
			"cannot pin it to CPUs {}: {}",
			crate::perf::list(cpus),
			std::io::Error::last_os_error()
		));
	}
	Ok(())
}

/// Enables this process's `SeSystemProfilePrivilege`, which reading who owns the counters takes.
/// A UAC-consented token holds it disabled; a token without it is left as is, for the probe to
/// report denied.
pub(crate) fn enable_profiling() -> Result<(), String> {
	let mut token: HANDLE = std::ptr::null_mut();
	// SAFETY: the pseudo-handle names this process, and the token out is closed by drop.
	if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token) } == 0 {
		return Err(format!(
			"cannot open swole's token to enable profiling: {}",
			std::io::Error::last_os_error()
		));
	}
	let token = owned(token);
	let mut privileges = TOKEN_PRIVILEGES {
		PrivilegeCount: 1,
		Privileges: [LUID_AND_ATTRIBUTES {
			Luid: LUID::default(),
			Attributes: SE_PRIVILEGE_ENABLED,
		}],
	};
	// SAFETY: the name is terminated, and the LUID out lives in `privileges`.
	if unsafe {
		LookupPrivilegeValueW(
			std::ptr::null(),
			SE_SYSTEM_PROFILE_NAME,
			&mut privileges.Privileges[0].Luid,
		)
	} == 0
	{
		return Err(format!(
			"cannot look up SeSystemProfilePrivilege: {}",
			std::io::Error::last_os_error()
		));
	}
	// SAFETY: the token is open to adjust privileges, and the state is one privilege long.
	let adjusted = unsafe {
		AdjustTokenPrivileges(
			token.as_raw_handle() as HANDLE,
			0,
			&privileges,
			0,
			std::ptr::null_mut(),
			std::ptr::null_mut(),
		)
	};
	// It succeeds without the privilege, then says so through the last error, which the probe
	// reports in its own words.
	let err = std::io::Error::last_os_error();
	if adjusted == 0 {
		return Err(format!("cannot enable SeSystemProfilePrivilege: {err}"));
	}
	Ok(())
}

/// Whether this process's token is elevated.
pub(crate) fn elevated() -> Result<bool, String> {
	token_elevated(PROCESS_TOKEN)
}

/// Whether `token` is elevated.
fn token_elevated(token: HANDLE) -> Result<bool, String> {
	let mut elevation = TOKEN_ELEVATION::default();
	let mut len = 0;
	// SAFETY: the token is open for query, and the buffer is a TOKEN_ELEVATION.
	let read = unsafe {
		GetTokenInformation(
			token,
			TokenElevation,
			(&raw mut elevation).cast(),
			size_of::<TOKEN_ELEVATION>() as u32,
			&mut len,
		)
	};
	if read == 0 {
		return Err(format!(
			"cannot read whether swole runs elevated: {}",
			std::io::Error::last_os_error()
		));
	}
	Ok(elevation.TokenIsElevated != 0)
}

/// `handle`, which this module opened, closed once dropped.
fn owned(handle: HANDLE) -> OwnedHandle {
	// SAFETY: a handle this module opened, which nothing else owns.
	unsafe { OwnedHandle::from_raw_handle(handle) }
}

/// A SID `ConvertStringSidToSidW` allocated, freed once dropped.
struct Sid(PSID);

impl Sid {
	fn parse(text: &str) -> Result<Self, String> {
		let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
		let mut sid = std::ptr::null_mut();
		// SAFETY: the string is terminated, and the SID out is freed by drop.
		if unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) } == 0 {
			return Err(format!("cannot parse SID {text}: {}", std::io::Error::last_os_error()));
		}
		Ok(Self(sid))
	}
}

impl Drop for Sid {
	fn drop(&mut self) {
		// SAFETY: ConvertStringSidToSidW allocated it with LocalAlloc.
		unsafe { LocalFree(self.0) };
	}
}

/// This process's token as an unelevated one of the same account: Administrators for denying
/// alone (`LUA_TOKEN`), every privilege but change notify dropped, and medium integrity. Windows
/// starts no ETW session for it, and it needs no privilege to launch under, with UAC on or off,
/// unlike the linked token UAC splits off, which an elevated process gets only to identify with.
fn restricted_token() -> Result<OwnedHandle, String> {
	let mut own: HANDLE = std::ptr::null_mut();
	// SAFETY: the pseudo-handle names this process, and the token out is closed by drop.
	if unsafe {
		OpenProcessToken(
			GetCurrentProcess(),
			TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT,
			&mut own,
		)
	} == 0
	{
		return Err(format!(
			"cannot open swole's token: {}",
			std::io::Error::last_os_error()
		));
	}
	let own = owned(own);
	let administrators = Sid::parse("S-1-5-32-544")?;
	let deny = SID_AND_ATTRIBUTES {
		Sid: administrators.0,
		Attributes: 0,
	};
	let mut token: HANDLE = std::ptr::null_mut();
	// SAFETY: the SID outlives the call, and the token out is closed by drop.
	if unsafe {
		CreateRestrictedToken(
			own.as_raw_handle() as HANDLE,
			LUA_TOKEN | DISABLE_MAX_PRIVILEGE,
			1,
			&deny,
			0,
			std::ptr::null(),
			0,
			std::ptr::null(),
			&mut token,
		)
	} == 0
	{
		return Err(format!(
			"cannot restrict swole's token: {}",
			std::io::Error::last_os_error()
		));
	}
	let token = owned(token);
	let medium = Sid::parse("S-1-16-8192")?;
	let label = TOKEN_MANDATORY_LABEL {
		Label: SID_AND_ATTRIBUTES {
			Sid: medium.0,
			Attributes: SE_GROUP_INTEGRITY as u32,
		},
	};
	// SAFETY: the label and its SID outlive the call.
	if unsafe {
		SetTokenInformation(
			token.as_raw_handle() as HANDLE,
			TokenIntegrityLevel,
			(&raw const label).cast(),
			size_of::<TOKEN_MANDATORY_LABEL>() as u32,
		)
	} == 0
	{
		return Err(format!(
			"cannot lower the restricted token's integrity: {}",
			std::io::Error::last_os_error()
		));
	}
	// A UAC-elevated token makes Administrators the owner and sole grantee, besides SYSTEM, of what
	// it creates, which leaves the run, where Administrators only deny, unable to start a process.
	// The account owns and is granted what the run creates instead, as an unelevated token's is.
	let user = Sid::parse(&user_sid().map_err(|e| format!("cannot read swole's account: {e}"))?)?;
	let system = Sid::parse("S-1-5-18")?;
	let owner = TOKEN_OWNER { Owner: user.0 };
	// SAFETY: the owner's SID outlives the call.
	if unsafe {
		SetTokenInformation(
			token.as_raw_handle() as HANDLE,
			TokenOwner,
			(&raw const owner).cast(),
			size_of::<TOKEN_OWNER>() as u32,
		)
	} == 0
	{
		return Err(format!(
			"cannot make the account the restricted token's owner: {}",
			std::io::Error::last_os_error()
		));
	}
	let sids = [user.0, system.0];
	// SAFETY: both SIDs are valid.
	let len = size_of::<ACL>()
		+ sids
			.iter()
			.map(|&sid| size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>() + unsafe { GetLengthSid(sid) } as usize)
			.sum::<usize>();
	// u32s, so the ACL is aligned as Windows requires.
	let mut acl = vec![0u32; len.div_ceil(4)];
	let acl = acl.as_mut_ptr().cast::<ACL>();
	// SAFETY: the buffer holds `len` bytes, room for the header and both ACEs.
	unsafe {
		if InitializeAcl(acl, len as u32, ACL_REVISION) == 0
			|| sids
				.iter()
				.any(|&sid| AddAccessAllowedAce(acl, ACL_REVISION, GENERIC_ALL, sid) == 0)
		{
			return Err(format!(
				"cannot build the restricted token's default DACL: {}",
				std::io::Error::last_os_error()
			));
		}
	}
	let dacl = TOKEN_DEFAULT_DACL { DefaultDacl: acl };
	// SAFETY: the ACL outlives the call.
	if unsafe {
		SetTokenInformation(
			token.as_raw_handle() as HANDLE,
			TokenDefaultDacl,
			(&raw const dacl).cast(),
			size_of::<TOKEN_DEFAULT_DACL>() as u32,
		)
	} == 0
	{
		return Err(format!(
			"cannot set the restricted token's default DACL: {}",
			std::io::Error::last_os_error()
		));
	}
	Ok(token)
}

/// An inheritable copy of `handle`, for [`relaunch`] to hand on.
pub(crate) fn inheritable(handle: HANDLE) -> Result<OwnedHandle, String> {
	let mut copy: HANDLE = std::ptr::null_mut();
	// SAFETY: duplicates a handle this process holds into itself, owned by the result.
	if unsafe {
		DuplicateHandle(
			GetCurrentProcess(),
			handle,
			GetCurrentProcess(),
			&mut copy,
			0,
			1,
			DUPLICATE_SAME_ACCESS,
		)
	} == 0
	{
		return Err(format!(
			"cannot copy a handle to hand on: {}",
			std::io::Error::last_os_error()
		));
	}
	Ok(owned(copy))
}

/// A process [`relaunch`] started, and the job that ends it and all it started once this process
/// closes it, however this process ends.
pub(crate) struct Relaunched {
	process: OwnedHandle,
	job: OwnedHandle,
}

impl Relaunched {
	/// Whether `process` is the run or one it started, which its job holds.
	pub(crate) fn holds(&self, process: &OwnedHandle) -> Result<bool, String> {
		let mut held = 0;
		// SAFETY: both handles are open, the process's with query access.
		if unsafe {
			IsProcessInJob(
				process.as_raw_handle() as HANDLE,
				self.job.as_raw_handle() as HANDLE,
				&mut held,
			)
		} == 0
		{
			return Err(format!(
				"cannot tell whether swole's unelevated run started a process: {}",
				std::io::Error::last_os_error()
			));
		}
		Ok(held != 0)
	}

	/// Waits for it to exit, and its exit code.
	pub(crate) fn wait(self) -> Result<u32, String> {
		let process = self.process.as_raw_handle() as HANDLE;
		// SAFETY: the process's handle, open until self drops.
		if unsafe { WaitForSingleObject(process, INFINITE) } != WAIT_OBJECT_0 {
			return Err(format!(
				"cannot wait for swole's unelevated run: {}",
				std::io::Error::last_os_error()
			));
		}
		let mut code = 0;
		// SAFETY: as above.
		if unsafe { GetExitCodeProcess(process, &mut code) } == 0 {
			return Err(format!(
				"cannot read the exit code of swole's unelevated run: {}",
				std::io::Error::last_os_error()
			));
		}
		Ok(code)
	}
}

/// Runs this executable again with this process's command line under [`restricted_token`], on
/// this console and standard handles, with only those and `inherit` for it to inherit: no other
/// handle this process holds reaches it.
pub(crate) fn relaunch(inherit: &[HANDLE]) -> Result<Relaunched, String> {
	let token = restricted_token()?;
	let exe = std::env::current_exe().map_err(|e| format!("cannot find swole's executable: {e}"))?;
	let exe: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
	// SAFETY: the process's command line, terminated, which lives as long as the process.
	let mut line: Vec<u16> = unsafe {
		let line = GetCommandLineW();
		let len = (0..).take_while(|&i| *line.add(i) != 0).count();
		std::slice::from_raw_parts(line, len)
			.iter()
			.copied()
			.chain([0])
			.collect()
	};
	// Inheritable copies of the standard handles, which the list below admits alone with `inherit`.
	let mut copies = Vec::new();
	let mut standard = [std::ptr::null_mut(); 3];
	for (slot, which) in standard
		.iter_mut()
		.zip([STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE])
	{
		// SAFETY: reads this process's standard handle.
		let handle = unsafe { GetStdHandle(which) };
		if handle.is_null() || handle == INVALID_HANDLE_VALUE {
			continue;
		}
		let copy = inheritable(handle)?;
		*slot = copy.as_raw_handle() as HANDLE;
		copies.push(copy);
	}
	let handles: Vec<HANDLE> = copies
		.iter()
		.map(|copy| copy.as_raw_handle() as HANDLE)
		.chain(inherit.iter().copied())
		.collect();
	let mut size = 0;
	// SAFETY: the first call asks for the size of a list of one attribute.
	unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
	let mut list = vec![0u64; size.div_ceil(8)];
	let attributes: LPPROC_THREAD_ATTRIBUTE_LIST = list.as_mut_ptr().cast();
	// SAFETY: the list is as large as Windows asked for, and `handles` outlives its use below.
	unsafe {
		if InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) == 0 {
			return Err(format!(
				"cannot list the handles to hand on: {}",
				std::io::Error::last_os_error()
			));
		}
		if UpdateProcThreadAttribute(
			attributes,
			0,
			PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
			handles.as_ptr().cast(),
			handles.len() * size_of::<HANDLE>(),
			std::ptr::null_mut(),
			std::ptr::null(),
		) == 0
		{
			let err = std::io::Error::last_os_error();
			DeleteProcThreadAttributeList(attributes);
			return Err(format!("cannot list the handles to hand on: {err}"));
		}
	}
	let startup = STARTUPINFOEXW {
		StartupInfo: STARTUPINFOW {
			cb: size_of::<STARTUPINFOEXW>() as u32,
			dwFlags: STARTF_USESTDHANDLES,
			hStdInput: standard[0],
			hStdOutput: standard[1],
			hStdError: standard[2],
			..Default::default()
		},
		lpAttributeList: attributes,
	};
	let mut process = PROCESS_INFORMATION::default();
	// SAFETY: every buffer and handle outlives the call, and the list names only inheritable handles.
	let created = unsafe {
		CreateProcessAsUserW(
			token.as_raw_handle() as HANDLE,
			exe.as_ptr(),
			line.as_mut_ptr(),
			std::ptr::null(),
			std::ptr::null(),
			1,
			// Suspended until it is in its job, so nothing it starts escapes it.
			EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED,
			std::ptr::null(),
			std::ptr::null(),
			(&raw const startup).cast(),
			&mut process,
		)
	};
	let err = std::io::Error::last_os_error();
	// SAFETY: the list was initialized above.
	unsafe { DeleteProcThreadAttributeList(attributes) };
	if created == 0 {
		return Err(format!("cannot run swole unelevated: {err}"));
	}
	let (thread, process) = (owned(process.hThread), owned(process.hProcess));
	let job = killed_with(&process);
	if let Err(err) = job {
		// SAFETY: the suspended process's own handle.
		unsafe { TerminateProcess(process.as_raw_handle() as HANDLE, 1) };
		return Err(err);
	}
	// SAFETY: the suspended process's first thread.
	if unsafe { ResumeThread(thread.as_raw_handle() as HANDLE) } == u32::MAX {
		return Err(format!(
			"cannot start swole's unelevated run: {}",
			std::io::Error::last_os_error()
		));
	}
	Ok(Relaunched { process, job: job? })
}

/// A job holding `process`, which ends it and everything it starts once its last handle closes.
fn killed_with(process: &OwnedHandle) -> Result<OwnedHandle, String> {
	// SAFETY: an unnamed job, closed by drop.
	let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
	if job.is_null() {
		return Err(format!("cannot create a job: {}", std::io::Error::last_os_error()));
	}
	let job = owned(job);
	let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
	limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
	// SAFETY: the limits are the class's structure, and both handles are open.
	unsafe {
		if SetInformationJobObject(
			job.as_raw_handle() as HANDLE,
			JobObjectExtendedLimitInformation,
			(&raw const limits).cast(),
			size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
		) == 0 || AssignProcessToJobObject(job.as_raw_handle() as HANDLE, process.as_raw_handle() as HANDLE) == 0
		{
			return Err(format!(
				"cannot hold swole's unelevated run in a job: {}",
				std::io::Error::last_os_error()
			));
		}
	}
	Ok(job)
}

/// `process`, open so its ID names it until dropped, once it runs as this account unelevated,
/// at medium integrity or lower: a process swole's unelevated run could open itself, so counting
/// it tells the run nothing it could not read already.
pub(crate) fn unelevated_process(id: u32) -> Result<OwnedHandle, String> {
	// SAFETY: opens a process by ID for query alone, closed by drop.
	let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
	if process.is_null() {
		return Err(format!("cannot open process {id}: {}", std::io::Error::last_os_error()));
	}
	let process = owned(process);
	let mut token: HANDLE = std::ptr::null_mut();
	// SAFETY: the process is open, and the token out is closed by drop.
	if unsafe { OpenProcessToken(process.as_raw_handle() as HANDLE, TOKEN_QUERY, &mut token) } == 0 {
		return Err(format!(
			"cannot read process {id}'s token: {}",
			std::io::Error::last_os_error()
		));
	}
	let token = owned(token);
	let token = token.as_raw_handle() as HANDLE;
	let read = |e: std::io::Error| format!("cannot read process {id}'s token: {e}");
	let user = token_sid(token, TokenUser).map_err(read)?;
	if user != user_sid().map_err(read)? {
		return Err(format!("process {id} runs as another account, {user}"));
	}
	if token_elevated(token)? {
		return Err(format!("process {id} runs elevated"));
	}
	let integrity = token_sid(token, TokenIntegrityLevel).map_err(read)?;
	let medium = integrity
		.strip_prefix("S-1-16-")
		.and_then(|rid| rid.parse::<u32>().ok())
		.is_some_and(|rid| rid <= SECURITY_MANDATORY_MEDIUM_RID as u32);
	if !medium {
		return Err(format!("process {id} runs above medium integrity ({integrity})"));
	}
	Ok(process)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn scratch() -> crate::cargo::Scratch {
		crate::cargo::Scratch::create().unwrap()
	}

	#[test]
	fn private_temp() {
		let scratch = scratch();
		let temp = scratch.0.join("temp");
		private_directory(&temp).unwrap();
		let real = temp.canonicalize().unwrap();
		assert_eq!(guarded(&temp).unwrap(), real);
		let missing = std::io::Error::from_raw_os_error(2);
		assert_eq!(choose(Err(missing), temp.clone()).unwrap(), real);
		// A profile path that does not exist is a profile never provisioned.
		assert_eq!(choose(Ok(scratch.0.join("profile")), temp.clone()).unwrap(), real);
		// A provisioned profile wins over TEMP.
		assert_eq!(
			choose(Ok(scratch.0.clone()), temp.clone()).unwrap(),
			scratch.0.canonicalize().unwrap()
		);
	}

	#[test]
	fn creates_past_max_path() {
		let scratch = scratch();
		let mut deep = scratch.0.clone();
		while deep.as_os_str().len() < 300 {
			deep.push("a-long-directory-name");
			std::fs::create_dir(verbatim(&deep).unwrap()).unwrap();
		}
		private_directory(&deep.join("swole-scratch")).unwrap();
		assert_eq!(verbatim(Path::new(r"\\h\s\d")).unwrap(), Path::new(r"\\?\UNC\h\s\d"));
	}

	#[test]
	fn shared_temp() {
		let scratch = scratch();
		let missing = || Err(std::io::Error::from_raw_os_error(2));
		// Everyone may delete what the directory holds, so may replace a capture directory.
		let shared = scratch.0.join("shared");
		directory(&shared, windows_sys::w!("D:P(A;OICI;FA;;;OW)(A;;0x40;;;WD)")).unwrap();
		let err = choose(missing(), shared.clone()).unwrap_err();
		assert!(
			err.contains("has no Windows user profile") && err.contains("S-1-1-0 may replace"),
			"{err}"
		);
		// Everyone may rename what holds TEMP.
		let held = scratch.0.join("renamable");
		directory(&held, windows_sys::w!("D:P(A;OICI;FA;;;OW)(A;;SD;;;WD)")).unwrap();
		private_directory(&held.join("temp")).unwrap();
		let err = guarded(&held.join("temp")).unwrap_err();
		assert!(
			err.contains("S-1-1-0 may replace") && err.contains("and holds"),
			"{err}"
		);
		// Everyone may make an empty TEMP a mount point to a directory it controls.
		let redirectable = scratch.0.join("redirectable");
		directory(&redirectable, windows_sys::w!("D:P(A;OICI;FA;;;OW)(A;;0x100;;;WD)")).unwrap();
		let err = guarded(&redirectable).unwrap_err();
		assert!(err.contains("S-1-1-0 may replace"), "{err}");
		// A null DACL grants every account everything.
		let open = scratch.0.join("open");
		directory(&open, windows_sys::w!("D:NO_ACCESS_CONTROL")).unwrap();
		let err = guarded(&open).unwrap_err();
		assert!(err.contains("has no ACL"), "{err}");
	}

	#[test]
	fn keeps_a_directory_no_other_account_reaches() {
		let scratch = scratch();
		let kept = scratch.0.join("kept");
		kept_directory(&kept).unwrap();
		// Its own, made on an earlier run.
		kept_directory(&kept).unwrap();
		// Made first under an ACL that lets another account read it.
		let planted = scratch.0.join("planted");
		directory(&planted, windows_sys::w!("D:P(A;OICI;FA;;;OW)(A;;FR;;;WD)")).unwrap();
		let err = kept_directory(&planted).unwrap_err();
		assert!(
			err.contains("is not this account's alone") && err.contains("S-1-1-0"),
			"{err}"
		);
		// Everyone may modify what it holds, though not it.
		let inherited = scratch.0.join("inherited");
		directory(
			&inherited,
			windows_sys::w!("D:P(A;OICI;FA;;;OW)(A;OICIIO;0x1301bf;;;WD)"),
		)
		.unwrap();
		let err = kept_directory(&inherited).unwrap_err();
		assert!(err.contains("S-1-1-0"), "{err}");
	}
}
