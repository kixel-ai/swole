//! Exact user-instruction parity for the isolated x86 oracle.
use super::*;
use crate::test_support::pmu::{Format, Reading, Totals, open_error, read_interval};
use iced_x86::{FlowControl, Mnemonic};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::{fmt, fs};

struct CpuAffinity {
	cpu: usize,
	old: libc::cpu_set_t,
}

impl CpuAffinity {
	fn pin_current() -> io::Result<Self> {
		// SAFETY: sched_getcpu returns this thread's CPU and takes no pointers.
		let cpu = unsafe { libc::sched_getcpu() };
		let cpu = usize::try_from(cpu).map_err(|_| io::Error::last_os_error())?;
		if cpu >= libc::CPU_SETSIZE as usize {
			return Err(io::Error::other("CPU affinity set is too small"));
		}
		let size = size_of::<libc::cpu_set_t>();
		// SAFETY: both masks are integer bitsets. The kernel fills old and CPU_SET
		// selects one in-bounds bit in the empty mask for this thread.
		unsafe {
			let mut old = std::mem::zeroed();
			if libc::sched_getaffinity(0, size, &mut old) != 0 {
				return Err(io::Error::last_os_error());
			}
			let mut selected = std::mem::zeroed();
			libc::CPU_SET(cpu, &mut selected);
			if libc::sched_setaffinity(0, size, &selected) != 0 {
				return Err(io::Error::last_os_error());
			}
			Ok(Self { cpu, old })
		}
	}
}

impl Drop for CpuAffinity {
	fn drop(&mut self) {
		assert_eq!(
			// SAFETY: old was returned by sched_getaffinity for this thread.
			unsafe { libc::sched_setaffinity(0, size_of_val(&self.old), &self.old) },
			0
		);
	}
}

fn lists_cpu(list: &str, cpu: usize) -> bool {
	list.trim().split(',').any(|range| {
		let (lo, hi) = range.split_once('-').unwrap_or((range, range));
		matches!((lo.parse::<usize>(), hi.parse::<usize>()), (Ok(lo), Ok(hi)) if (lo..=hi).contains(&cpu))
	})
}

// Hybrid PMUs identify their CPUs in `cpus`. A regular x86 PMU is the `cpu` device and has no
// `cpus` file, so keep it as the fallback after checking the hybrid devices.
fn pmu_for_cpu(cpu: usize) -> Option<fs::DirEntry> {
	let mut regular = None;
	for entry in fs::read_dir("/sys/bus/event_source/devices").into_iter().flatten().flatten() {
		let name = entry.file_name();
		if name == "cpu" {
			regular = Some(entry);
		} else if fs::read_to_string(entry.path().join("cpus")).is_ok_and(|list| lists_cpu(&list, cpu)) {
			return Some(entry);
		}
	}
	regular
}

fn pmu_name(cpu: usize) -> String {
	pmu_for_cpu(cpu).map_or_else(|| "cpu".into(), |entry| entry.file_name().to_string_lossy().into_owned())
}

// User far branches in an undisturbed interval: the syscall bracket contributes exactly one.
const CLEAN_FAR_BRANCHES: u64 = 1;

fn cpu_identity() -> ([u8; 12], u32) {
	let id = std::arch::x86_64::__cpuid(0);
	let mut vendor = [0; 12];
	for (bytes, word) in vendor.as_chunks_mut::<4>().0.iter_mut().zip([id.ebx, id.edx, id.ecx]) {
		*bytes = word.to_le_bytes();
	}
	(vendor, std::arch::x86_64::__cpuid(1).eax)
}

// Keep the two encodings verified for Arrow Lake-S as a narrow lookup. Unknown PMUs remain
// unwitnessed and therefore use only the exact instructions counter.
fn far_branch_event(vendor: &[u8; 12], signature: u32, pmu: &str) -> Option<u64> {
	const ARROW_LAKE: u32 = 0xc0660;
	match (vendor, signature & !0xf, pmu) {
		(b"GenuineIntel", ARROW_LAKE, "cpu_core") => Some(0x40c4),
		(b"GenuineIntel", ARROW_LAKE, "cpu_atom") => Some(0xbfc4),
		_ => None,
	}
}

// The perf_event_attr type and config of the witness described by this CPU's PMU, if any.
fn witness_event(cpu: usize) -> io::Result<Option<(u32, u64)>> {
	let Some(pmu) = pmu_for_cpu(cpu) else { return Ok(None) };
	let (vendor, signature) = cpu_identity();
	let config = far_branch_event(&vendor, signature, &pmu.file_name().to_string_lossy());
	let Some(config) = config else { return Ok(None) };
	let type_ = fs::read_to_string(pmu.path().join("type"))?;
	Ok(Some((type_.trim().parse().map_err(io::Error::other)?, config)))
}

fn open_event(type_: u32, config: u64, cpu: usize, leader: Option<RawFd>) -> io::Result<fs::File> {
	const PERF_FLAG_FD_CLOEXEC: u64 = 1 << 3;
	const TIMES_AND_GROUP: u64 = 1 | 1 << 1 | 1 << 3;
	const DISABLED: u64 = 1;
	const PINNED: u64 = 1 << 2;
	const EXCLUDE_KERNEL: u64 = 1 << 5;
	const EXCLUDE_HV: u64 = 1 << 6;
	// The leader alone is pinned and toggled. Its group is scheduled all together or not at all.
	let leading = if leader.is_none() { DISABLED | PINNED } else { 0 };
	// PERF_ATTR_SIZE_VER0 on x86-64: type and size 64, config, sample_period,
	// sample_type, read_format, flags, padding.
	let attr = [
		64u64 << 32 | u64::from(type_),
		config,
		0,
		0,
		TIMES_AND_GROUP,
		leading | EXCLUDE_KERNEL | EXCLUDE_HV,
		0,
		0,
	];
	let group = leader.unwrap_or(-1);
	// SAFETY: attr is the complete initialized ABI prefix. PID 0 selects the calling thread.
	let fd = unsafe { libc::syscall(libc::SYS_perf_event_open, &attr, 0, cpu, group, PERF_FLAG_FD_CLOEXEC) };
	if fd < 0 {
		return Err(io::Error::last_os_error());
	}
	// SAFETY: perf_event_open returned a fresh descriptor owned by this test thread.
	Ok(unsafe { fs::File::from_raw_fd(fd as RawFd) })
}

struct Counters {
	leader: fs::File,
	// Held open so the witness stays in the leader's group.
	witness: Option<fs::File>,
	totals: Totals,
}

impl Counters {
	fn open(cpu: usize) -> io::Result<Option<Self>> {
		const PERF_TYPE_HARDWARE: u32 = 0;
		const PERF_COUNT_HW_INSTRUCTIONS: u64 = 1;
		let leader = match open_event(PERF_TYPE_HARDWARE, PERF_COUNT_HW_INSTRUCTIONS, cpu, None) {
			Ok(fd) => fd,
			Err(err) => return open_error(err),
		};
		// A verified PMU that cannot open its witness is a failure, never an unwitnessed count.
		let witness = witness_event(cpu)?
			.map(|(type_, config)| open_event(type_, config, cpu, Some(leader.as_raw_fd())))
			.transpose()
			.map_err(|err| io::Error::new(err.kind(), format!("cannot group the far-branch witness: {err}")))?;
		Ok(Some(Self {
			leader,
			witness,
			totals: [0; 4],
		}))
	}

	fn measure(&mut self, code: *const u8, entry: &Entry) -> io::Result<Reading> {
		count_with_counter(self.leader.as_raw_fd(), code, entry)?;
		read_interval(&self.leader, Format::Group { witnessed: self.witness.is_some() }, &mut self.totals)
	}
}

#[inline(always)]
fn perf_ioctl(fd: RawFd, request: u64) -> i64 {
	let result: i64;
	// SAFETY: x86-64 Linux ioctl with a scalar zero argument, no pointers.
	// SYSCALL overwrites rcx and r11 and returns the result or negative errno in rax.
	unsafe {
		asm!("syscall",
			inlateout("rax") libc::SYS_ioctl => result,
			in("rdi") fd as u64, in("rsi") request, in("rdx") 0u64,
			lateout("rcx") _, lateout("r11") _, options(nostack),
		);
	}
	result
}

// Both entries must execute the same compiled shim, including in optimized tests.
#[inline(never)]
fn count_with_counter(fd: RawFd, code: *const u8, entry: &Entry) -> io::Result<()> {
	let mut fx = [FxSave::initial(), FxSave([0; 512])];
	let enable = perf_ioctl(fd, 0x2400); // PERF_EVENT_IOC_ENABLE
	// SAFETY: both callers supply an executable, ret-terminated block owned by this test.
	unsafe { native_enter(code, entry, &mut fx) };
	let disable = perf_ioctl(fd, 0x2401); // PERF_EVENT_IOC_DISABLE
	for result in [enable, disable] {
		if result != 0 {
			return Err(io::Error::from_raw_os_error(-result as i32));
		}
	}
	Ok(())
}

fn clean_guest(bytes: &[u8]) -> io::Result<()> {
	let mut decoder = Decoder::with_ip(64, bytes, GUEST, DecoderOptions::NONE);
	while decoder.can_decode() {
		let instruction = decoder.decode();
		if instruction.is_invalid() {
			return Err(io::Error::other("PMU requires valid guest instructions"));
		}
		if instruction.flow_control() == FlowControl::Interrupt
			|| instruction.is_call_far()
			|| instruction.is_call_far_indirect()
			|| instruction.is_jmp_far()
			|| instruction.is_jmp_far_indirect()
			|| matches!(instruction.mnemonic(), Mnemonic::Retf | Mnemonic::Iret | Mnemonic::Iretd | Mnemonic::Iretq
				| Mnemonic::Syscall | Mnemonic::Sysenter | Mnemonic::Sysret | Mnemonic::Sysretq | Mnemonic::Sysexit | Mnemonic::Sysexitq)
		{
			return Err(io::Error::other(
				"PMU guest contains a system transfer, interrupt or far branch",
			));
		}
	}
	Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Measurement {
	pub(super) cpu: usize,
	/// Contaminated pairs discarded before this one.
	pub(super) rejected: u64,
	pub(super) measured: Reading,
	pub(super) overhead: Reading,
}

impl Measurement {
	pub(super) fn instructions(&self) -> u64 {
		// Restore the one RET included in the empty block.
		self.measured
			.instructions
			.checked_sub(self.overhead.instructions)
			.and_then(|count| count.checked_add(1))
			.unwrap_or_else(|| panic!("perf shim exceeded block count: {self}"))
	}

	// Judges the witness alone. The instruction counts must never influence resampling.
	fn contaminated(&self) -> bool {
		[self.measured, self.overhead]
			.iter()
			.any(|reading| reading.far_branches.is_some_and(|count| count != CLEAN_FAR_BRANCHES))
	}
}

impl fmt::Display for Measurement {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(
			f,
			"cpu={} pmu={} rejected={}",
			self.cpu,
			pmu_name(self.cpu),
			self.rejected
		)?;
		for (name, reading) in [("measured", self.measured), ("overhead", self.overhead)] {
			let Reading {
				instructions,
				enabled,
				running,
				far_branches,
			} = reading;
			write!(
				f,
				" {name}={instructions} (time_enabled={enabled}, time_running={running}"
			)?;
			if let Some(count) = far_branches {
				write!(f, ", far_branches={count}")?;
			}
			write!(f, ")")?;
		}
		Ok(())
	}
}

// Beside a parallel test, 24 of 32,768 measurements on the verified PMUs lost one pair and none
// lost two, so eight in a row means the baseline no longer holds, not bad luck.
const MAX_PAIRS: usize = 8;

// Returns the first pair with a clean witness. The expected Ir is not known here.
fn first_clean(mut pair: impl FnMut() -> io::Result<Measurement>) -> io::Result<Measurement> {
	let mut rejected = Vec::new();
	while rejected.len() < MAX_PAIRS {
		let mut sample = pair()?;
		sample.rejected = rejected.len() as u64;
		if !sample.contaminated() {
			return Ok(sample);
		}
		rejected.push(sample);
	}
	let samples: Vec<_> = rejected.iter().map(ToString::to_string).collect();
	Err(io::Error::other(format!(
		"no uncontaminated instructions:u pair in {MAX_PAIRS} attempts, expected {CLEAN_FAR_BRANCHES} user far branch per interval: {}",
		samples.join("; ")
	)))
}

// Sibling libtest mappings can perturb the delta even on a pinned CPU with no multiplexing.
pub(super) fn perf_instruction_delta_with_protection(
	bytes: &[u8],
	flags: u64,
	protection: i32,
) -> io::Result<Option<Measurement>> {
	clean_guest(bytes)?;
	let affinity = CpuAffinity::pin_current()?;
	let Some(mut counters) = Counters::open(affinity.cpu)? else {
		return Ok(None);
	};
	let empty = executable(&[0xc3]);
	let entry = Entry::new(0, flags);
	first_clean(|| {
		// Map afresh for every pair, as a guest may modify its own code and data.
		let block_len = map_code(bytes, protection);
		map_snapshot();
		// SAFETY: fault in each writable page before counting guest stores. map_snapshot
		// already wrote FAR_VALUE to FAR_PAGE.
		unsafe {
			for page in (SHARED..SHARED + SHARED_BYTES as u64).step_by(mem::PAGE as usize) {
				(page as *mut u8).write_volatile(0);
			}
			(state::MAP32 as *mut u8).write_volatile(0);
		}
		let pair = counters.measure(GUEST as *const u8, &entry).and_then(|measured| {
			Ok(Measurement {
				cpu: affinity.cpu,
				rejected: 0,
				measured,
				overhead: counters.measure(empty.as_ptr(), &entry)?,
			})
		});
		unmap_snapshot();
		unmap(GUEST, block_len);
		pair
	})
	.map(Some)
}

#[test]
fn every_pmu_requires_a_clean_guest_block() {
	assert!(clean_guest(&[0xe8, 0, 0, 0, 0, 0xc3]).is_ok());
	for bytes in [
		&[0x0f, 0x05][..], &[0x0f, 0x34], &[0x0f, 0x07], &[0x0f, 0x35], // system transfers
		&[0xff, 0x18], &[0xff, 0x28], &[0xcb], &[0xca, 0, 0], // far call/jump/ret
		&[0xcf], &[0x66, 0xcf], &[0x48, 0xcf], // iret
		&[0xf1], &[0xcc], &[0xcd, 0x80], // int1, int3, int
	] {
		let err = clean_guest(bytes).unwrap_err();
		assert!(err.to_string().contains("interrupt or far branch"), "{bytes:x?}: {err}");
	}
	// The syscall after RET is unreachable even if this guard regresses.
	let err = perf_instruction_delta_with_protection(&[0xc3, 0x0f, 0x05], 0x202, RX).unwrap_err();
	assert!(err.to_string().contains("interrupt or far branch"), "{err}");
	for bytes in [0x9a, 0xea, 0xce, 0x0f] { // invalid direct far call/jmp, into, truncated opcode
		assert!(clean_guest(&[bytes]).unwrap_err().to_string().contains("valid guest instructions"));
	}
}

#[test]
fn verified_far_branch_events_are_explicit() {
	const INTEL: &[u8; 12] = b"GenuineIntel";
	assert_eq!(far_branch_event(INTEL, 0xc0662, "cpu_core"), Some(0x40c4));
	assert_eq!(far_branch_event(INTEL, 0xc0661, "cpu_core"), Some(0x40c4));
	assert_eq!(far_branch_event(INTEL, 0xc0662, "cpu_atom"), Some(0xbfc4));
	assert_eq!(far_branch_event(b"AuthenticAMD", 0xc0662, "cpu_core"), None);
}

fn sample(measured: (u64, Option<u64>), overhead: (u64, Option<u64>)) -> Measurement {
	let reading = |(instructions, far_branches)| Reading {
		instructions,
		enabled: 130,
		running: 130,
		far_branches,
	};
	Measurement {
		cpu: usize::MAX,
		rejected: 0,
		measured: reading(measured),
		overhead: reading(overhead),
	}
}

#[test]
fn contamination_is_judged_without_the_instruction_count() {
	// 122 - 86 + 1 is the exact 37. Equal and unequal counts are rejected alike.
	for instructions in [121, 122, 123] {
		for (measured, overhead) in [(2, 1), (1, 2), (2, 2), (0, 1), (1, 0), (3, 1)] {
			let mut pairs = [
				sample((instructions, Some(measured)), (86, Some(overhead))),
				sample((500, Some(1)), (86, Some(1))),
			]
			.into_iter();
			let clean = first_clean(|| Ok(pairs.next().unwrap())).unwrap();
			assert_eq!((clean.rejected, clean.instructions()), (1, 415));
		}
	}
}

#[test]
fn exhausted_resampling_fails_with_every_raw_pair() {
	let mut attempts = 0;
	let error = first_clean(|| {
		attempts += 1;
		Ok(sample((122, Some(1 + attempts)), (86, Some(1))))
	})
	.unwrap_err()
	.to_string();
	assert_eq!(attempts, MAX_PAIRS as u64);
	assert!(
		error.contains("no uncontaminated instructions:u pair in 8 attempts"),
		"{error}"
	);
	for count in 2..=9 {
		assert!(
			error.contains(&format!("time_running=130, far_branches={count}) overhead=86")),
			"{error}"
		);
	}
}

#[test]
fn a_counter_failure_is_never_resampled() {
	let mut attempts = 0;
	let error = first_clean(|| {
		attempts += 1;
		Err(io::Error::other("multiplexed"))
	})
	.unwrap_err();
	assert_eq!((attempts, error.to_string().as_str()), (1, "multiplexed"));
}

fn mismatch_on_the_first_pair(far_branches: Option<u64>) {
	let mut attempts = 0;
	let extra = first_clean(|| {
		attempts += 1;
		Ok(sample((123, far_branches), (86, far_branches)))
	})
	.unwrap();
	assert_eq!((attempts, extra.rejected), (1, 0));
	assert_exact_ir(&extra, 37, "one extra instruction");
}

#[test]
#[should_panic(expected = "one extra instruction: hardware instructions:u versus simulated Ir")]
fn a_real_extra_instruction_with_a_clean_witness_fails() {
	mismatch_on_the_first_pair(Some(1));
}

#[test]
#[should_panic(expected = "one extra instruction: hardware instructions:u versus simulated Ir")]
fn an_unverified_pmu_compares_exactly_without_a_witness() {
	mismatch_on_the_first_pair(None);
}
