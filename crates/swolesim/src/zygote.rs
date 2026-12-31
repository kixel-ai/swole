//! Pre-case zygote fork server for multi-case harness targets.
use serde::{Deserialize, Serialize};
use std::ffi::CString;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::OnceLock;

use super::dispatch::Dbt;
use super::state::{self, State};
use super::thread;

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Batch {
	pub root: PathBuf,
	pub cutoff: PathBuf,
	pub ready: PathBuf,
	pub cases: Vec<(usize, String)>,
	pub cpus: Vec<usize>,
}
static BATCH: OnceLock<(Batch, usize)> = OnceLock::new();
static BARRIER: OnceLock<()> = OnceLock::new();

pub(crate) fn install(spec: &str, env: &[CString]) -> Result<(), String> {
	let batch: Batch = serde_json::from_str(spec).map_err(|e| format!("cannot decode zygote batch: {e}"))?;
	let slot = env
		.iter()
		.position(|v| v.as_bytes().starts_with(b"SWOLE_BENCH="))
		.ok_or("zygote launch has no SWOLE_BENCH selector")?;
	BATCH
		.set((batch, slot))
		.map_err(|_| "zygote batch installed twice".to_owned())
}

/// Stops the parent at the first harness selector lookup and forks children from the translated
/// setup. A target that is unsafe to fork at this point exits with a private status so the runner
/// can retry its cases with fresh workers.
pub(crate) fn barrier(d: &mut Dbt, s: &mut State) {
	let Some((batch, slot)) = BATCH.get() else { return };
	// The harness may read SWOLE_BENCH more than once while starting. The first lookup owns the
	// fork, and every child inherits this marker so later lookups resume normally.
	if BARRIER.set(()).is_err() {
		return;
	}
	if d.launch.image != 0
		|| d.mode != 0
		|| d.sim.events != 0
		|| d.threads.len() != 1
		|| !d.reactor.is_empty()
		|| !d.file_descriptors_are_safe_for_zygote()
		|| d.observe.enumerated
		|| d.forked
	{
		eprintln!("SWOLE_ZYGOTE_FALLBACK");
		// SAFETY: this worker has not resumed guest code and is being replaced by fresh workers.
		unsafe { libc::_exit(124) }
	}
	if s.tid != d.vpid() || d.next_tid != s.tid + 1 || !d.launch.pipes.is_empty() {
		eprintln!("SWOLE_ZYGOTE_FALLBACK");
		// SAFETY: see the precondition above.
		unsafe { libc::_exit(124) }
	}
	if std::fs::write(&batch.ready, b"ready").is_err() {
		eprintln!("SWOLE_ZYGOTE_FALLBACK");
		// SAFETY: the worker cannot prove that the parent reached the barrier.
		unsafe { libc::_exit(124) }
	}
	let mut ids: Vec<usize> = (0..batch.cases.len()).collect();
	let mut cpus = batch.cpus.clone();
	let mut live = std::collections::BTreeMap::new();
	let mut failed = false;
	let mut threaded = 0;
	let mut cutoff = false;
	while !ids.is_empty() || !live.is_empty() {
		while !cutoff && !ids.is_empty() && !cpus.is_empty() {
			let cpu = cpus.pop().expect("checked above");
			let case = ids.remove(0);
			let (index, name) = &batch.cases[case];
			// SAFETY: the barrier is single-threaded and no guest reactor is live.
			let pid = unsafe { libc::fork() };
			if pid < 0 {
				eprintln!("SWOLE_ZYGOTE_FALLBACK: cannot fork zygote child: {}", std::io::Error::last_os_error());
				failed = true;
				break;
			}
			if pid == 0 {
				fork_case(d, s, *index, name, cpu, &batch.root, *slot);
				return;
			}
			live.insert(pid, (*index, cpu));
		}
		if live.is_empty() {
			break;
		}
		let mut status = 0;
		// SAFETY: waits for one child from the set above and writes a valid status.
		let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
		if pid <= 0 {
			failed = true;
			break;
		}
		if let Some((index, cpu)) = live.remove(&pid) {
			cpus.push(cpu);
			let _ = std::fs::write(batch.root.join(index.to_string()).join("zygote-status"), status.to_string());
			if status == 0 && case_threaded(&batch.root, index) {
				threaded += 1;
				// Repeated threaded children show that this target is threaded-heavy. Keep the
				// first threaded result in the batch, then route unstarted cases to fresh workers.
				cutoff = threaded >= 2;
			}
		}
		if status != 0 {
			eprintln!("SWOLE_ZYGOTE_CHILD_FAILED: status={status}");
			failed = true;
			ids.clear();
		}
	}
	if cutoff && !ids.is_empty() {
		let remaining = ids
			.iter()
			.map(|case| batch.cases[*case].0.to_string())
			.collect::<Vec<_>>()
			.join("\n");
		let _ = std::fs::write(&batch.cutoff, remaining + "\n");
	}
	// SAFETY: the parent has no guest work left and must never resume at the barrier.
	unsafe { libc::_exit(i32::from(failed)) }
}

/// Run one child after the barrier. This function only returns in the forked child.
fn fork_case(d: &mut Dbt, s: &mut State, index: usize, name: &str, cpu: usize, root: &std::path::Path, slot: usize) {
	thread::forked();
	if let Err(error) = pin(cpu) {
		eprintln!("cannot pin SwoleSim zygote child: {error}");
		// SAFETY: this child cannot return to the translated guest after a pinning failure.
		unsafe { libc::_exit(125) }
	}
	// SAFETY: getpid has no preconditions and identifies this forked worker.
	d.threads.get_mut(&s.tid).expect("barrier thread").host = unsafe { libc::getpid() };
	Dbt::reset_trace(s);
	d.jit.isolate();
	let dir = root.join(index.to_string());
	for (fd, name) in [(1, "stdout"), (2, "stderr")] {
		let file = std::fs::File::create(dir.join(name)).expect("create zygote output");
		// SAFETY: the opened file and standard descriptor are valid in this child.
		assert_eq!(unsafe { libc::dup2(file.as_raw_fd(), fd) }, fd);
	}
	let reports = dir.join("swolesim");
	d.launch.reports = Some(reports.clone());
	super::child_failed(reports, 0);
	let value = CString::new(format!("SWOLE_BENCH={name}")).expect("benchmark name has no NUL");
	let bytes = value.as_bytes_with_nul();
	let address = state::ENV + state::ENV_STRIDE * slot as u64;
	let old = d
		.mem
		.string(address, state::ENV_STRIDE, libc::EINVAL)
		.expect("selector slot")
		.to_bytes_with_nul()
		.len();
	assert!(bytes.len() <= state::ENV_STRIDE as usize);
	d.mem
		.access(address, old.max(bytes.len()) as u64, libc::PROT_WRITE)
		.expect("selector slot writable");
	// SAFETY: the slot is a private writable mapping owned by this child.
	unsafe {
		std::ptr::write_bytes(address as *mut u8, 0, old);
		std::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, bytes.len());
	}
	d.observe.launch_value(slot, name.as_bytes());
}

fn case_threaded(root: &std::path::Path, index: usize) -> bool {
	let Ok(entries) = std::fs::read_dir(root.join(index.to_string()).join("swolesim")) else { return false };
	entries.flatten().any(|entry| {
		std::fs::File::open(entry.path())
			.ok()
			.and_then(|file| serde_json::from_reader::<_, super::Report>(std::io::BufReader::new(file)).ok())
			.is_some_and(|report| report.dumps.iter().any(|dump| dump.threaded))
	})
}

fn pin(cpu: usize) -> std::io::Result<()> {
	// SAFETY: the CPU set is initialized before the affinity syscall and its size matches the
	// kernel ABI type.
	unsafe {
		let mut set = std::mem::zeroed::<libc::cpu_set_t>();
		libc::CPU_ZERO(&mut set);
		libc::CPU_SET(cpu, &mut set);
		if libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &set) != 0 {
			return Err(std::io::Error::last_os_error());
		}
	}
	Ok(())
}
