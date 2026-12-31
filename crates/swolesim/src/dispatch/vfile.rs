use super::*;

pub(super) struct VirtualFile {
	pub(super) path: &'static str,
	pub(super) len: usize,
	/// Whether its contents are the same on every host, so a measured call may read it too.
	pub(super) pinned: bool,
}

/// The filesystems the guest's kernel registers, a stock x86-64 Linux's, in place of the host's,
/// whose modules and configuration differ.
const PROC_FILESYSTEMS: &[u8] =
	b"nodev\tsysfs\nnodev\ttmpfs\nnodev\tbdev\nnodev\tproc\nnodev\tcgroup\nnodev\tcgroup2\n\
nodev\tdevtmpfs\nnodev\tdebugfs\nnodev\ttracefs\nnodev\tsecurityfs\nnodev\tsockfs\nnodev\tbpf\n\
nodev\tpipefs\nnodev\tramfs\nnodev\thugetlbfs\nnodev\tdevpts\n\text3\n\text2\n\text4\n\
nodev\tautofs\nnodev\tmqueue\nnodev\toverlay\n\txfs\n\tbtrfs\n\tvfat\n";

/// `/proc/stat` as the guest's one CPU would show it, having spent no time.
const PROC_STAT: &[u8] = b"cpu  0 0 0 0 0 0 0 0 0 0
cpu0 0 0 0 0 0 0 0 0 0 0
intr 0
ctxt 0
btime 0
processes 1
procs_running 1
procs_blocked 0
softirq 0 0 0 0 0 0 0 0 0 0 0
";

/// `/proc/meminfo` as a fresh x86_64 16 GiB host with no swap would show it, all of it free, with
/// every field a current kernel writes so a parser that wants one finds it: what
/// cargo-swole's fingerprint describes this as 16 GiB total and available with no swap.
/// `CommitLimit` is half of it, as no swap and Linux's
/// default `overcommit_ratio` make it.
const PROC_MEMINFO: &[u8] = b"MemTotal:       16777216 kB
MemFree:        16777216 kB
MemAvailable:   16777216 kB
Buffers:               0 kB
Cached:                0 kB
SwapCached:            0 kB
Active:                0 kB
Inactive:              0 kB
Active(anon):          0 kB
Inactive(anon):        0 kB
Active(file):          0 kB
Inactive(file):        0 kB
Unevictable:           0 kB
Mlocked:               0 kB
SwapTotal:             0 kB
SwapFree:              0 kB
Zswap:                 0 kB
Zswapped:              0 kB
Dirty:                 0 kB
Writeback:             0 kB
AnonPages:             0 kB
Mapped:                0 kB
Shmem:                 0 kB
KReclaimable:          0 kB
Slab:                  0 kB
SReclaimable:          0 kB
SUnreclaim:            0 kB
KernelStack:           0 kB
PageTables:            0 kB
SecPageTables:         0 kB
NFS_Unstable:          0 kB
Bounce:                0 kB
WritebackTmp:          0 kB
CommitLimit:     8388608 kB
Committed_AS:          0 kB
VmallocTotal:   34359738367 kB
VmallocUsed:           0 kB
VmallocChunk:          0 kB
Percpu:                0 kB
HardwareCorrupted:       0 kB
AnonHugePages:         0 kB
ShmemHugePages:        0 kB
ShmemPmdMapped:        0 kB
FileHugePages:         0 kB
FilePmdMapped:         0 kB
HugePages_Total:       0
HugePages_Free:        0
HugePages_Rsvd:        0
HugePages_Surp:        0
Hugepagesize:       2048 kB
Hugetlb:               0 kB
DirectMap4k:           0 kB
DirectMap2M:           0 kB
DirectMap1G:           0 kB
";

pub(super) const GUEST_MEMORY_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// The reported path and fixed contents of a kernel file SwoleSim supplies to the guest.
pub(super) fn pinned_file(name: &[u8]) -> Option<(&'static str, &'static [u8])> {
	Some(match name {
		b"/proc/self/cgroup" | b"/proc/thread-self/cgroup" => ("/proc/self/cgroup", b""),
		b"/proc/filesystems" => ("/proc/filesystems", PROC_FILESYSTEMS),
		b"/proc/meminfo" => ("/proc/meminfo", PROC_MEMINFO),
		b"/proc/stat" => ("/proc/stat", PROC_STAT),
		b"/proc/sys/vm/overcommit_memory" => ("/proc/sys/vm/overcommit_memory", b"0\n"),
		b"/sys/devices/system/cpu/online" => ("/sys/devices/system/cpu/online", b"0\n"),
		b"/sys/devices/system/cpu/possible" => ("/sys/devices/system/cpu/possible", b"0\n"),
		_ => return None,
	})
}

/// Whether `name` is the guest's own command line, by `self`, `thread-self`, or its process id
/// `pid`. Another process's stays the host's, which fails loudly as any other `/proc` read.
pub(super) fn own_cmdline(name: &[u8], pid: u64) -> bool {
	let Some(rest) = name
		.strip_prefix(b"/proc/")
		.and_then(|rest| rest.strip_suffix(b"/cmdline"))
	else {
		return false;
	};
	rest == b"self" || rest == b"thread-self" || rest == pid.to_string().as_bytes()
}

pub(super) fn own_maps(name: &[u8], pid: u64) -> bool {
	let Some(rest) = name
		.strip_prefix(b"/proc/")
		.and_then(|rest| rest.strip_suffix(b"/maps"))
	else {
		return false;
	};
	rest == pid.to_string().as_bytes()
}

pub(super) fn virtual_file(fds: &mut HashMap<i32, VirtualFile>, path: &'static str, contents: &[u8], pinned: bool) -> i64 {
	use std::io::Seek;
	use std::os::fd::{FromRawFd, IntoRawFd};
	// SAFETY: a NUL-terminated name for a new private descriptor.
	let fd = unsafe { libc::memfd_create(c"swolesim-guest-file".as_ptr(), libc::MFD_CLOEXEC) };
	assert!(fd >= 0, "cannot create {path}");
	// SAFETY: we own this fresh descriptor until handing it to the guest.
	let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
	file.write_all(contents)
		.unwrap_or_else(|e| panic!("cannot write {path}: {e}"));
	file.rewind().expect("cannot rewind virtual file");
	fds.insert(
		fd,
		VirtualFile {
			path,
			len: contents.len(),
			pinned,
		},
	);
	i64::from(file.into_raw_fd())
}

pub(super) fn virtual_stat(file: &VirtualFile, output: u64, extended: bool) -> i64 {
	fixed_stat(output, extended, libc::S_IFREG | 0o444, file.len as u64)
}

/// The one shape every stream the worker launched with shows the guest, whether the runner
/// captured it with a pipe or a zygote child's file: an empty pipe.
pub(super) fn stream_stat(output: u64, extended: bool) -> i64 {
	fixed_stat(output, extended, libc::S_IFIFO | 0o600, 0)
}

/// [`stream_stat`]'s filesystem.
pub(super) fn stream_statfs(output: u64) -> i64 {
	// SAFETY: the guest provided the syscall's ABI output buffer, and zeroes are a valid `statfs`.
	unsafe {
		let mut stat: libc::statfs = std::mem::zeroed();
		// `PIPEFS_MAGIC` in linux/magic.h, which libc does not name.
		stat.f_type = 0x5049_5045;
		stat.f_bsize = guest_mem::PAGE as i64;
		stat.f_frsize = guest_mem::PAGE as i64;
		stat.f_namelen = 255;
		(output as *mut libc::statfs).write_unaligned(stat);
	}
	0
}

fn fixed_stat(output: u64, extended: bool, mode: u32, size: u64) -> i64 {
	// SAFETY: the guest provided the syscall's ABI output buffer.
	unsafe {
		if extended {
			let mut stat: libc::statx = std::mem::zeroed();
			stat.stx_mask = libc::STATX_BASIC_STATS;
			stat.stx_mode = mode as u16;
			stat.stx_nlink = 1;
			stat.stx_size = size;
			stat.stx_blksize = guest_mem::PAGE as u32;
			(output as *mut libc::statx).write_unaligned(stat);
		} else {
			let mut stat: libc::stat = std::mem::zeroed();
			stat.st_mode = mode;
			stat.st_nlink = 1;
			stat.st_size = size as i64;
			stat.st_blksize = guest_mem::PAGE as i64;
			(output as *mut libc::stat).write_unaligned(stat);
		}
	}
	0
}
