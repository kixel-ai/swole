//! Pre-case zygote fork server for multi-case harness targets.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::ffi::CString;
use std::os::fd::{AsRawFd as _, IntoRawFd as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::dispatch::Dbt;
use super::state::{self, State};
use super::{signal, thread};

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Batch {
	pub root: PathBuf,
	pub cutoff: PathBuf,
	pub ready: PathBuf,
	pub cases: Vec<(usize, String)>,
	pub cpus: Vec<usize>,
}

struct Zygote {
	batch: Batch,
	/// The environment string `SWOLE_BENCH` launched as, and its slot.
	selector: CString,
	slot: usize,
	/// What each case's child finds there instead.
	selectors: Vec<CString>,
}

static ZYGOTE: OnceLock<Zygote> = OnceLock::new();
static BARRIER: OnceLock<()> = OnceLock::new();

pub(crate) fn install(spec: &str, env: &[CString]) -> Result<(), String> {
	let batch: Batch = serde_json::from_str(spec).map_err(|e| format!("cannot decode zygote batch: {e}"))?;
	let slot = env
		.iter()
		.position(|v| v.as_bytes().starts_with(b"SWOLE_BENCH="))
		.ok_or("zygote launch has no SWOLE_BENCH selector")?;
	let selectors = batch
		.cases
		.iter()
		.map(|(_, name)| CString::new(format!("SWOLE_BENCH={name}")))
		.collect::<Result<_, _>>()
		.map_err(|e| format!("zygote case name contains a NUL: {e}"))?;
	ZYGOTE
		.set(Zygote {
			batch,
			selector: env[slot].clone(),
			slot,
			selectors,
		})
		.map_err(|_| "zygote batch installed twice".to_owned())
}

/// Tells the runner to retry every case with fresh workers. Its status alone says so: the reason
/// is for people, and is never written to a stream the guest put there.
fn fall_back(d: &Dbt, reason: &str) -> ! {
	use std::io::Write as _;
	if !d.stdio_changed {
		let _ = writeln!(std::io::stderr(), "SWOLE_ZYGOTE_FALLBACK: {reason}");
	}
	// SAFETY: this worker has not resumed guest code and is being replaced by fresh workers.
	unsafe { libc::_exit(124) }
}

/// Why children forked now would not each match a fresh worker that reached the barrier, or could
/// not be waited for. Everything a child relies on is checked here, before any exists.
fn obstacle(d: &Dbt, s: &State, zygote: &Zygote) -> Option<&'static str> {
	let address = selector_address(zygote.slot);
	[
		(d.launch.image != 0, "the guest replaced its image"),
		(d.forked, "the guest forked"),
		(
			d.threads.len() != 1 || s.tid != d.vpid() || d.next_tid != s.tid + 1,
			"the guest started a thread",
		),
		(d.has_counted(), "the guest counted before choosing a benchmark"),
		(d.heap.pending.is_some(), "an allocator call is in flight"),
		(d.observe.lookup.is_some(), "an environment lookup is in flight"),
		(!d.threads[&s.tid].saved.is_empty(), "a signal handler is running"),
		(signal::undelivered(d, s), "a signal is pending"),
		(
			signal::discards_children(d),
			"the guest discards its children's exit statuses",
		),
		(!d.reactor.is_empty(), "the guest holds a reactor descriptor"),
		(
			!d.file_descriptors_are_safe_for_zygote(),
			"the guest changed its descriptors",
		),
		(
			!d.mem.fork_isolated(),
			"the guest mapped memory that a fork shares or drops",
		),
		(d.observe.enumerated, "the guest read or changed its whole environment"),
		(
			d.mem
				.access(address, state::ENV_STRIDE, libc::PROT_READ | libc::PROT_WRITE)
				.is_err() || d.mem.string(address, state::ENV_STRIDE, libc::EINVAL) != Ok(&zygote.selector),
			"the guest changed its SWOLE_BENCH string",
		),
		(
			zygote
				.selectors
				.iter()
				.any(|value| value.as_bytes_with_nul().len() as u64 > state::ENV_STRIDE),
			"a benchmark name exceeds the environment's limit",
		),
	]
	.into_iter()
	.find_map(|(found, reason)| found.then_some(reason))
}

/// Where the loader put the environment string in `slot`.
fn selector_address(slot: usize) -> u64 {
	state::ENV + state::ENV_STRIDE * slot as u64
}

/// Stops the parent at the first harness selector lookup and forks children from the translated
/// setup. A target that is unsafe to fork at this point exits with a private status so the runner
/// can retry its cases with fresh workers.
pub(crate) fn barrier(d: &mut Dbt, s: &mut State) {
	let Some(zygote) = ZYGOTE.get() else { return };
	// The harness may read SWOLE_BENCH more than once while starting. The first lookup owns the
	// fork, and every child inherits this marker so later lookups resume normally.
	if BARRIER.set(()).is_err() {
		return;
	}
	if let Some(reason) = obstacle(d, s, zygote) {
		fall_back(d, reason);
	}
	let batch = &zygote.batch;
	if let Err(error) = std::fs::write(&batch.ready, b"ready") {
		fall_back(d, &format!("cannot write {}: {error}", batch.ready.display()));
	}
	match schedule(&mut Children(batch), batch.cases.len(), &batch.cpus) {
		Scheduled::Child { case, cpu } => fork_case(d, s, zygote, case, cpu),
		Scheduled::Parent { mut failed, remaining } => {
			if !failed && !remaining.is_empty() {
				let remaining: String = remaining
					.iter()
					.map(|&case| format!("{}\n", batch.cases[case].0))
					.collect();
				if let Err(error) = std::fs::write(&batch.cutoff, remaining) {
					eprintln!("cannot write {}: {error}", batch.cutoff.display());
					failed = true;
				}
			}
			// SAFETY: the parent has no guest work left and must never resume at the barrier.
			unsafe { libc::_exit(i32::from(failed)) }
		}
	}
}

/// The host's processes, as [`schedule`] uses them.
trait Processes {
	/// Forks, returning the child's id, or 0 in the child.
	fn fork(&mut self) -> std::io::Result<i32>;
	/// Waits for any child, returning its id and status.
	fn wait(&mut self) -> std::io::Result<(i32, i32)>;
	/// Records how `case` ended, returning whether its count was threaded.
	fn ended(&mut self, case: usize, status: i32) -> bool;
}

struct Children<'a>(&'a Batch);

impl Processes for Children<'_> {
	fn fork(&mut self) -> std::io::Result<i32> {
		// SAFETY: the barrier is single-threaded and no guest reactor is live.
		let pid = unsafe { libc::fork() };
		if pid < 0 {
			return Err(std::io::Error::last_os_error());
		}
		Ok(pid)
	}

	fn wait(&mut self) -> std::io::Result<(i32, i32)> {
		let mut status = 0;
		// SAFETY: writes the status to a live integer.
		let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
		if pid < 0 {
			return Err(std::io::Error::last_os_error());
		}
		Ok((pid, status))
	}

	fn ended(&mut self, case: usize, status: i32) -> bool {
		let index = self.0.cases[case].0;
		let _ = std::fs::write(
			self.0.root.join(index.to_string()).join("zygote-status"),
			status.to_string(),
		);
		status == 0 && case_threaded(&self.0.root, index)
	}
}

/// What [`schedule`] returns, once in each child and once in the parent.
#[derive(Debug, PartialEq)]
enum Scheduled {
	Child {
		case: usize,
		cpu: usize,
	},
	/// Every child was reaped. `remaining` are the cases that never started.
	Parent {
		failed: bool,
		remaining: Vec<usize>,
	},
}

/// Runs each case in a child of its own, one per CPU at once. A failed child drops the cases not
/// yet started, since the run fails anyway; a failed fork leaves them for fresh workers.
fn schedule(host: &mut impl Processes, cases: usize, cpus: &[usize]) -> Scheduled {
	let mut waiting: VecDeque<usize> = (0..cases).collect();
	let mut cpus = cpus.to_vec();
	let mut live = BTreeMap::new();
	let mut failed = false;
	let mut cutoff = false;
	let mut threaded = 0;
	loop {
		while !cutoff && let (Some(&case), Some(&cpu)) = (waiting.front(), cpus.last()) {
			match host.fork() {
				Ok(0) => return Scheduled::Child { case, cpu },
				Ok(pid) => {
					waiting.pop_front();
					cpus.pop();
					live.insert(pid, (case, cpu));
				}
				Err(error) => {
					eprintln!("SWOLE_ZYGOTE_FALLBACK: cannot fork zygote child: {error}");
					cutoff = true;
				}
			}
		}
		if live.is_empty() {
			break;
		}
		let (pid, status) = match host.wait() {
			Ok(ended) => ended,
			// The guest's handlers stay installed, SIGCHLD's among them, and need not restart calls.
			Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
			Err(error) => {
				eprintln!("cannot wait for a zygote child: {error}");
				failed = true;
				break;
			}
		};
		let (case, cpu) = live.remove(&pid).expect("the guest had no children of its own");
		cpus.push(cpu);
		if host.ended(case, status) {
			threaded += 1;
			// Repeated threaded children show that this target is threaded-heavy. Keep the
			// first threaded results in the batch, then route unstarted cases to fresh workers.
			cutoff |= threaded >= 2;
		}
		if status != 0 {
			eprintln!("SWOLE_ZYGOTE_CHILD_FAILED: status={status}");
			failed = true;
			waiting.clear();
		}
	}
	Scheduled::Parent {
		failed,
		remaining: waiting.into(),
	}
}

/// Turns a child fresh from the barrier's fork into the worker for `case`.
fn fork_case(d: &mut Dbt, s: &mut State, zygote: &Zygote, case: usize, cpu: usize) {
	thread::forked();
	signal::forked(d, s);
	let dir = zygote.batch.root.join(zygote.batch.cases[case].0.to_string());
	for (fd, name) in [(1, "stdout"), (2, "stderr")] {
		std::fs::File::create(dir.join(name))
			.and_then(|file| redirect(file, fd))
			.unwrap_or_else(|error| panic!("cannot open zygote {name}: {error}"));
	}
	let reports = dir.join("swolesim");
	d.launch.reports = Some(reports.clone());
	super::child_failed(reports, 0);
	pin(cpu).unwrap_or_else(|error| panic!("cannot pin SwoleSim zygote child: {error}"));
	// SAFETY: getpid has no preconditions and identifies this forked worker.
	d.threads.get_mut(&s.tid).expect("barrier thread").host = unsafe { libc::getpid() };
	Dbt::reset_trace(s);
	#[cfg(target_arch = "x86_64")]
d.jit.isolate();
	let selector = &zygote.selectors[case];
	let mut value = selector.as_bytes_with_nul().to_vec();
	// Leave nothing of a longer name the launch put there.
	value.resize(value.len().max(zygote.selector.as_bytes_with_nul().len()), 0);
	d.copy_to_guest(selector_address(zygote.slot), &value)
		.expect("the barrier checked the selector's slot");
	d.observe
		.launch_value(zygote.slot, zygote.batch.cases[case].1.as_bytes());
}

/// Replaces the descriptor `fd` with `file`, kept across an exec as the runner's own pipes are.
fn redirect(file: std::fs::File, fd: i32) -> std::io::Result<()> {
	let ret = if file.as_raw_fd() == fd {
		// The file opened as `fd` itself, which was closed: `dup2` would leave it close-on-exec,
		// and dropping the file would close it.
		let fd = file.into_raw_fd();
		// SAFETY: F_SETFD changes only the flags of the descriptor just released.
		unsafe { libc::fcntl(fd, libc::F_SETFD, 0) }
	} else {
		// SAFETY: the file stays open through the call, and nothing else owns a standard stream.
		unsafe { libc::dup2(file.as_raw_fd(), fd) }
	};
	if ret < 0 {
		Err(std::io::Error::last_os_error())
	} else {
		Ok(())
	}
}

fn case_threaded(root: &Path, index: usize) -> bool {
	let Ok(entries) = std::fs::read_dir(root.join(index.to_string()).join("swolesim")) else {
		return false;
	};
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

#[cfg(target_arch = "x86_64")]
#[cfg(test)]
mod test;
