use super::*;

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

/// A kernel file SwoleSim supplies to the guest.
pub(super) struct KernelFile {
	pub(super) path: &'static str,
	contents: Vec<u8>,
	/// Whether its contents are the same on every host, so a measured call may read it too.
	pub(super) pinned: bool,
}

/// The kernel file at `guest` that SwoleSim supplies, if it does.
pub(super) fn kernel_file(d: &Dbt, guest: &path::GuestPath) -> Option<KernelFile> {
	let (path, contents) = match guest.bytes() {
		b"/proc/self/maps" => {
			return Some(KernelFile {
				path: "/proc/self/maps",
				contents: d.mem.proc_maps().into_bytes(),
				pinned: false,
			});
		}
		// The image's own argv, which its stack already holds.
		b"/proc/self/cmdline" => ("/proc/self/cmdline", &d.cmdline[..]),
		b"/proc/self/cgroup" => ("/proc/self/cgroup", &b""[..]),
		b"/proc/filesystems" => ("/proc/filesystems", PROC_FILESYSTEMS),
		b"/proc/meminfo" => ("/proc/meminfo", PROC_MEMINFO),
		b"/proc/stat" => ("/proc/stat", PROC_STAT),
		b"/proc/sys/vm/overcommit_memory" => ("/proc/sys/vm/overcommit_memory", b"0\n".as_slice()),
		b"/sys/devices/system/cpu/online" => ("/sys/devices/system/cpu/online", b"0\n".as_slice()),
		b"/sys/devices/system/cpu/possible" => ("/sys/devices/system/cpu/possible", b"0\n".as_slice()),
		_ => return None,
	};
	Some(KernelFile {
		path,
		contents: contents.to_vec(),
		pinned: true,
	})
}

impl KernelFile {
	/// Opens it as Linux opens a file only root may write, whose every descriptor only reads.
	pub(super) fn open(self, d: &mut Dbt, flags: i32, directory: bool) -> Result<i64, i64> {
		use std::io::Seek as _;
		use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
		let fd = d.fds.vacant(0, d.launch.nofile_soft)?;
		let only = flags & libc::O_PATH != 0;
		if !only && flags & (libc::O_CREAT | libc::O_EXCL) == libc::O_CREAT | libc::O_EXCL {
			return Err(-(libc::EEXIST as i64));
		}
		if directory || flags & libc::O_DIRECTORY != 0 {
			return Err(-(libc::ENOTDIR as i64));
		}
		if !only && flags & (libc::O_ACCMODE | libc::O_TRUNC) != 0 {
			return Err(-(libc::EACCES as i64));
		}
		// SAFETY: a NUL-terminated name for a new private descriptor.
		let memfd = unsafe { libc::memfd_create(c"swolesim-guest-file".as_ptr(), libc::MFD_CLOEXEC) };
		admitted(d, i64::from(memfd));
		assert!(memfd >= 0, "cannot create {}", self.path);
		// SAFETY: we own this fresh descriptor.
		let mut file = unsafe { std::fs::File::from_raw_fd(memfd) };
		file.write_all(&self.contents)
			.unwrap_or_else(|e| panic!("cannot write {}: {e}", self.path));
		file.rewind().expect("cannot rewind virtual file");
		// The guest's own open of it, so the kernel holds every use to the access it asked for.
		let name = CString::new(format!("/proc/self/fd/{}", file.as_raw_fd())).expect("no NUL");
		let access = flags & !(libc::O_NOFOLLOW | libc::O_CREAT | libc::O_EXCL | libc::O_NOCTTY) | libc::O_CLOEXEC;
		let host = raw(
			libc::SYS_openat as u64,
			[
				libc::AT_FDCWD as u64,
				name.as_ptr() as u64,
				access as u64,
				0,
				0,
				0,
			],
		);
		admitted(d, host);
		if host < 0 {
			return Err(host);
		}
		let object = fds::Object::Virtual {
			path: self.path.to_owned(),
			len: self.contents.len(),
			pinned: self.pinned,
		};
		// SAFETY: the open returned this fresh descriptor.
		let host = unsafe { OwnedFd::from_raw_fd(host as i32) };
		d.install(fd, host, object, flags & libc::O_CLOEXEC != 0);
		Ok(i64::from(fd))
	}
}

pub(super) fn virtual_stat(len: usize, output: u64, extended: bool) -> i64 {
	fixed_stat(output, extended, libc::S_IFREG | 0o444, len as u64)
}

/// What every stream the worker launched with shows the guest: an empty pipe, without the inode,
/// device, owner, and times of the host's, which change with the run or the host.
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
			stat.st_blksize = guest_mem::PAGE as _;
			(output as *mut libc::stat).write_unaligned(stat);
		}
	}
	0
}
