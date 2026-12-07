//! Benchmarks as plain functions marked `#[bench]`, which [swole] counts in
//! instructions under Valgrind or with perf counters and times by wall clock. See the README.
//!
//! [swole]: https://github.com/kixel-ai/swole

// Check the copyable README examples with the rest of the doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
mod readme {}

use std::collections::BTreeMap;
use std::io::{BufRead, Write};

/// Marks a function as a benchmark: `#[bench]`, `#[bench(args = [..])]`, `#[bench(setup = f)]`,
/// with `before = g` or `after = h` steps on setup's output, and `bytes = n` or `items = n` for
/// what each call processes. See the README for what each passes the function.
pub use swole_macros::bench;

pub use recorded::Counter;

mod recorded;

/// The variable naming the one benchmark a run counts or times, which swole sets on each job.
const ONLY: &str = "SWOLE_BENCH";

/// The variable that, set to `1`, times the benchmark `SWOLE_BENCH` names, a sample for each
/// iteration count a line of stdin holds.
const TIME: &str = "SWOLE_TIME";

/// The variable that, set to `1`, has the harness print the name of each benchmark, as a run
/// does after one, without setting any up or calling it.
const LIST: &str = "SWOLE_LIST";

/// The variable holding the runner's crate version, which a run it drives must share: the
/// protocol between them is private, and changes in any release.
const VERSION: &str = "SWOLE_VERSION";

/// What a listing prints first, before the harness's crate version, which the runner requires
/// to equal its own.
const LISTED_VERSION: &str = "swole version ";

/// What a run prints after each benchmark, before its name, which swole lists them by.
const RAN: &str = "swole ran ";

/// What a run prints before `swole ran` for a benchmark that declares what each call processes,
/// before `bytes` or `items`, how many, and its name.
const THROUGHPUT: &str = "swole throughput ";

/// What a benchmark that times itself prints before its first sample, with its name.
const OWN_TIMER: &str = "swole timer own ";

/// What a timed run prints, alone on a line, before each sample's nanoseconds.
const SAMPLE: &str = "swole sample ";

/// The variable that, set to `1` beside `SWOLE_TIME`, has the harness start every perf event
/// swole opened on the process as its clock starts and stop them as it stops, so a profile samples
/// what the time holds alone.
const PROFILE: &str = "SWOLE_PROFILE";

/// What a timed run prints before its first sample, when it profiles as `SWOLE_PROFILE` asks,
/// with what its clock brackets: `sample`, a sample's calls at once, `call`, each call alone, or
/// `own`, each run of a benchmark that times itself. Every window but `own` starts the events
/// inside the harness's clock and stops them there, so what they record lies within its time.
const PROFILES: &str = "swole profiles ";

/// What a run prints before a value a benchmark's [`Counter`] recorded over a call, or over a
/// sample's calls, the counter's name, and the benchmark's name, a line for each counter added to.
const RECORDED: &str = "swole recorded ";

/// How many times a benchmark that times itself runs its work, as a loop takes it:
/// `for _ in iterations`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Iterations(u64);

impl Iterations {
	/// The count.
	pub fn get(self) -> u64 {
		self.0
	}
}

impl IntoIterator for Iterations {
	type Item = u64;
	type IntoIter = std::ops::Range<u64>;

	fn into_iter(self) -> Self::IntoIter {
		0..self.0
	}
}

/// The counter counts for `SWOLE_BENCH`, in `<rdpmc>+<read>` order for a pass without inheritance.
/// Inherited passes read the sum of both groups with `read()`.
const COUNTERS: &str = "SWOLE_COUNTERS";

/// The variable that, set to `1` beside `SWOLE_COUNTERS`, says every thread of the process
/// inherits the counters swole opened, which `read()` alone then reads: a threaded benchmark's.
const INHERIT: &str = "SWOLE_INHERIT";

/// How many calls follow the warm-up when set alongside `SWOLE_COUNTERS`. For a benchmark that
/// times itself, this is the iteration count for its one measured call.
const ITERATIONS: &str = "SWOLE_ITERATIONS";

/// What a count with perf counters prints before each counter's value, in the order swole opened
/// them, and the benchmark's name.
#[cfg(not(windows))]
const COUNTED: &str = "swole counted ";

/// What a count over [`ITERATIONS`] prints before how many calls its values cover, and the
/// benchmark's name.
const CALLS: &str = "swole calls ";

/// About how many of a count's [`ITERATIONS`] calls it brackets, spread evenly over them.
const COUNTED_CALLS: u64 = 64;

/// What a run swole measures natively prints before what the process used over the benchmark's
/// calls, or over each sample's, from `getrusage`.
const RUSAGE: &str = "swole rusage ";

/// What a timed run prints before the nanoseconds of wall clock its `swole rusage` line covers.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
const WALL: &str = "swole wall ";

/// What a count on Windows prints, in place of [`COUNTED`]'s values, before the ID of the thread
/// that called the benchmark, the threads the harness was told started, each counted call's clock
/// reads around its edges, and the benchmark's name: swole's ETW session counts between the edges.
/// Its prefix differs from 0.1.3's `swole windows `, which listed no threads, so the runner tells
/// an older base's harness apart.
#[cfg(windows)]
const WINDOWS: &str = "swole windows-told ";

/// What a run swole measures prints before the name of a benchmark beside which the process had
/// another thread; a benchmark it names none for ran alone.
const THREADED: &str = "swole threaded ";

/// What a run swole measures natively prints before the benchmark process's loaded libc identity.
const LIBC: &str = "swole libc ";

/// The variable that, set to `1`, has the one benchmark `SWOLE_BENCH` names call once with swole's
/// allocation interposer counting over the call, and print what it counted.
const HEAP: &str = "SWOLE_HEAP";

/// What a count of heap allocations prints before the allocations, their bytes, the most bytes
/// live at once, and the benchmark's name; or before `bypassed` and the name, when the program's
/// global allocator never reaches the interposer.
const ALLOCS: &str = "swole allocs ";

/// What a count of heap allocations prints, beside [`ALLOCS`], before the bytes the call allocated
/// less every byte it freed, and the benchmark's name: a line of its own, since a name may hold
/// spaces.
#[cfg(any(unix, windows))]
const RETAINED: &str = "swole retained ";

/// What a count of heap allocations prints, beside [`ALLOCS`], before the bytes allocated less
/// every byte freed from just before the case's setup to just before its counted call, and the
/// benchmark's name.
#[cfg(any(unix, windows))]
const SETUP: &str = "swole setup ";

#[cfg(target_os = "linux")]
mod perf;

#[cfg(all(unix, target_pointer_width = "64"))]
mod rusage;
#[cfg(windows)]
mod windows;
#[cfg(all(windows, target_pointer_width = "64"))]
use windows as rusage;

#[cfg(any(unix, windows))]
mod heap;

#[cfg(target_os = "macos")]
mod macos;

/// Runs every benchmark the program's `#[bench]` functions declare, or only the one
/// `SWOLE_BENCH` names, each counted alone under Valgrind and once natively, or timed when
/// `SWOLE_TIME` is set; with `SWOLE_LIST=1`, only lists them. Call it from a benchmark target's `main`.
pub fn main() {
	if let Err(err) = run() {
		eprintln!("swole: {err}");
		std::process::exit(1);
	}
}

fn run() -> Result<(), String> {
	// Cargo passes `--bench` to a benchmark target, and `--quiet` under `cargo -q`; nothing
	// else, but what follows its `--`, which a filter would take: swole chooses instead.
	let mut quiet = false;
	for arg in std::env::args().skip(1) {
		match arg.as_str() {
			"--bench" => {}
			"--quiet" => quiet = true,
			_ => {
				return Err(format!(
					"unknown argument {arg}: a benchmark target takes none, and swole's --benchmarks chooses benchmarks"
				));
			}
		}
	}
	// A runner drives a run with `SWOLE_LIST` or `SWOLE_BENCH`, which every release of it sets;
	// `cargo bench` sets neither, and runs the harness alone.
	if std::env::var_os(LIST).is_some() || std::env::var_os(ONLY).is_some() {
		same_release(std::env::var_os(VERSION))?;
	}
	#[cfg(windows)]
	if std::env::var_os(ONLY).is_some() && std::env::var_os(LIST).is_none() {
		windows::baseline()?;
	}
	let only = match std::env::var(ONLY) {
		Ok(only) => Some(only),
		Err(std::env::VarError::NotPresent) => None,
		Err(std::env::VarError::NotUnicode(_)) => return Err(format!("{ONLY} is not UTF-8")),
	};
	let timed = match std::env::var_os(TIME) {
		None => false,
		Some(value) if value == "1" => true,
		Some(value) => return Err(format!("{TIME} is {}, not 1", value.to_string_lossy())),
	};
	match std::env::var_os(LIST) {
		None => {}
		Some(value) if value == "1" => {
			if only.is_some() || timed {
				return Err(format!("{LIST} lists every benchmark, and {ONLY} and {TIME} run one"));
			}
			if let Some(key) = [PROFILE, COUNTERS, INHERIT, ITERATIONS, HEAP]
				.into_iter()
				.find(|&key| std::env::var_os(key).is_some())
			{
				return Err(format!("{LIST} runs no benchmark, which {key} measures"));
			}
			let cases = cases(inventory::iter::<__private::Bench>, None)?;
			let mut out = std::io::stdout().lock();
			// On a fresh line, as a record always starts, since a target's own output may not
			// have ended one.
			writeln!(out).map_err(|e| format!("cannot write to stdout: {e}"))?;
			writeln!(out, "{LISTED_VERSION}{}", env!("CARGO_PKG_VERSION"))
				.map_err(|e| format!("cannot write to stdout: {e}"))?;
			for name in cases.keys() {
				writeln!(out, "{RAN}{name}").map_err(|e| format!("cannot write to stdout: {e}"))?;
			}
			return Ok(());
		}
		Some(value) => return Err(format!("{LIST} is {}, not 1", value.to_string_lossy())),
	}
	// What swole runs, it watches: whether other threads ran, and natively, what it used.
	let watched = only.is_some();
	let mut cases = cases(inventory::iter::<__private::Bench>, only.as_deref())?;
	if let Some(only) = only {
		let case = cases
			.remove(&only)
			.ok_or(format!("{ONLY} names {only}, which no benchmark is"))?;
		cases = BTreeMap::from([(only, case)]);
	} else if timed {
		return Err(format!("{TIME} times one benchmark, which {ONLY} names"));
	}
	let profiled = match std::env::var_os(PROFILE) {
		None => false,
		Some(value) if value == "1" && timed => true,
		Some(value) if value == "1" => {
			return Err(format!("{PROFILE} profiles what {TIME} times, which it does not set"));
		}
		Some(value) => return Err(format!("{PROFILE} is {}, not 1", value.to_string_lossy())),
	};
	if profiled {
		profiling()?;
	}
	if timed {
		let (name, case) = cases.pop_first().expect("one case is left");
		let sampler = (case.build)();
		let mut first = case
			.throughput
			.as_ref()
			.and_then(|throughput| {
				let n = throughput.amount?;
				Some(format!("\n{THROUGHPUT}{} {n} {name}", throughput.unit))
			})
			.unwrap_or_default();
		if sampler.self_timed() {
			first.push_str(&format!("\n{OWN_TIMER}{name}"));
		}
		if profiled {
			first.push_str(&format!("\n{PROFILES}{}", sampler.window()));
		}
		return serve(&name, sampler, first, std::io::stdin().lock(), std::io::stdout(), true);
	}
	let counters = split(COUNTERS)?;
	let every_thread = match std::env::var_os(INHERIT) {
		None => false,
		Some(value) if value == "1" => true,
		Some(value) => return Err(format!("{INHERIT} is {}, not 1", value.to_string_lossy())),
	};
	let warm = number(ITERATIONS)?;
	let iterations = warm.unwrap_or(1);
	if counters.is_some() && !watched {
		return Err(format!("{COUNTERS} counts one benchmark, which {ONLY} names"));
	}
	if every_thread && counters.is_none() {
		return Err(format!(
			"{INHERIT} says how {COUNTERS}'s counters count, which it does not set"
		));
	}
	let heap = match std::env::var_os(HEAP) {
		None => None,
		Some(value) if value == "1" => Some(hooks()?),
		Some(value) => return Err(format!("{HEAP} is {}, not 1", value.to_string_lossy())),
	};
	if heap.is_some() && (!watched || counters.is_some()) {
		return Err(format!(
			"{HEAP} counts the allocations of one benchmark, which {ONLY} names, in a pass of its own, without \
			 {COUNTERS}"
		));
	}
	// Whether the program's allocations reach the interposer, found once, before any case.
	let reaches = heap.as_ref().map(Hooks::reaches);
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	if swolesim() {
		let probe = std::hint::black_box(Box::new(0u8));
		valgrind::request(valgrind::SWOLE_HEAP_PROBE, std::ptr::from_ref(&*probe).addr());
	}
	if warm.is_some() && counters.is_none() {
		return Err(format!(
			"{ITERATIONS} counts with perf counters, which {COUNTERS} has swole open"
		));
	}
	let mut counters = counters.map(|counters| open(counters, every_thread)).transpose()?;
	for (name, case) in cases {
		// `bench` collects rusage from its timed samples and discards counter-pass rusage, so skip
		// per-call getrusage syscalls when `SWOLE_ITERATIONS` is set.
		let counting = counters.is_some();
		let record_usage = counting && warm.is_none();
		let mut meter = __private::Meter::new(&name, counters.take(), watched, record_usage)?;
		if reaches == Some(true) {
			meter.heap = heap;
		}
		meter.open_setup();
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		valgrind::request(valgrind::SWOLE_SETUP, 0);
		let built = std::mem::size_of_val(&*case.build) as i64;
		let mut sampler = (case.build)();
		// The box that holds the sampler, its kept input inline, and the one that held its
		// builder, which the window frees, are the harness's, not the setup's.
		meter.boxed.set(std::mem::size_of_val(&*sampler) as i64 - built);
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		valgrind::request(valgrind::SWOLE_SAMPLER, meter.boxed.get() as usize);
		// Run by swole, a count of one call follows one call it does not count, so what a
		// benchmark does once a process, such as a library's lazy setup reading the environment
		// or probing a file, lands outside the count, as it would outside a timed sample. A
		// borrowed input stays kept across both, as it does across `bench`'s uncounted calls.
		if watched {
			time_sample(sampler.as_mut(), 1);
		}
		if warm.is_some() {
			// Counted as bench times it: after the samples that warm it up, uncounted, one call
			// above that waits out its setup, then batches doubled from one up to the iterations.
			let mut batch = 1;
			loop {
				time_sample(sampler.as_mut(), batch);
				if batch >= iterations {
					break;
				}
				batch *= 2;
			}
		}
		recorded::reset();
		let calls = sampler.count(&meter, iterations);
		let values = recorded::values();
		drop(sampler);
		recorded::check().map_err(|err| format!("{name}: {err}"))?;
		let watch = meter.finish().map_err(|err| format!("{name}: {err}"))?;
		// The records start on a fresh line, as a benchmark's own output may not have ended one,
		// so a record never runs into it; the rest follow the first, all under one lock, so a
		// thread the benchmark left printing cannot write between them. The lock is taken only
		// once there is a record, so a quiet run that writes none never waits on it.
		let mut out = None;
		let mut record = |line: std::fmt::Arguments| -> Result<(), String> {
			let out = match &mut out {
				Some(out) => out,
				None => {
					let mut lock = std::io::stdout().lock();
					writeln!(lock).map_err(|e| format!("cannot write to stdout: {e}"))?;
					out.insert(lock)
				}
			};
			writeln!(out, "{line}").map_err(|e| format!("cannot write to stdout: {e}"))
		};
		if counting && let Some(libc) = libc()? {
			record(format_args!("{LIBC}{libc}"))?;
		}
		if watch.threaded == Some(true) {
			record(format_args!("{THREADED}{name}"))?;
		}
		if let Some(usage) = watch.usage {
			record(format_args!("{RUSAGE}{usage}"))?;
		}
		if reaches == Some(false) {
			record(format_args!("{ALLOCS}bypassed {name}"))?;
		}
		// Elsewhere no allocation interposer counts, so its counts are uninhabited.
		#[cfg(not(any(unix, windows)))]
		if let Some(never) = watch.allocs {
			match never {}
		}
		#[cfg(any(unix, windows))]
		if let Some(allocs) = watch.allocs {
			record(format_args!(
				"{ALLOCS}{} {} {} {name}",
				allocs.count, allocs.bytes, allocs.peak
			))?;
			record(format_args!("{RETAINED}{} {name}", allocs.retained))?;
			record(format_args!("{SETUP}{} {name}", allocs.setup))?;
			if let Some([a, b, c, d, e, f, g, grew, moved]) = allocs.profile {
				record(format_args!(
					"swole heap profile {a} {b} {c} {d} {e} {f} {g} {grew} {moved} {name}"
				))?;
			}
		}
		if let Some(values) = watch.counted {
			let values: Vec<String> = values.iter().map(u64::to_string).collect();
			if warm.is_some() {
				record(format_args!("{CALLS}{calls} {name}"))?;
			}
			#[cfg(windows)]
			record(format_args!("{WINDOWS}{} {name}", values.join(" ")))?;
			#[cfg(not(windows))]
			record(format_args!("{COUNTED}{} {name}", values.join(" ")))?;
		}
		// A count over iterations is bench's counter pass, which reads no recorded counts.
		if warm.is_none() {
			for (counter, value) in values {
				record(format_args!("{RECORDED}{value} {counter} {name}"))?;
			}
		}
		// What each call processes is a measurement's input, not listing noise, so `--quiet` keeps
		// it. `cases` refused any amount but a positive one.
		if let Some(__private::Throughput { unit, amount: Some(n) }) = &case.throughput {
			record(format_args!("{THROUGHPUT}{unit} {n} {name}"))?;
		}
		if !quiet {
			record(format_args!("{RAN}{name}"))?;
		}
	}
	// An add after the last case, such as from a thread that outlived its call.
	recorded::check()
}

/// Fails unless `runner`, the version the runner passed in `SWOLE_VERSION`, is this harness's own.
fn same_release(runner: Option<std::ffi::OsString>) -> Result<(), String> {
	let harness = env!("CARGO_PKG_VERSION");
	let (runner, pin) = match runner {
		Some(runner) if runner == harness => return Ok(()),
		Some(runner) => {
			let runner = runner.to_string_lossy();
			// A bare version is a compatible range that keeps the locked harness, so only `=` moves it.
			let pin = format!(
				" or change the workspace's `swole` requirement to \"={runner}\" (`cargo update -p swole` cannot \
				 move an exact pin)"
			);
			(format!("swole {runner}"), pin)
		}
		None => (
			"a swole that predates the check, which sets no SWOLE_VERSION,".to_owned(),
			String::new(),
		),
	};
	Err(format!(
		"this benchmark target was built with swole's harness {harness}, but {runner} runs it, and the two \
		 must come from the same release. For Git builds, use the same revision for both. For registry \
		 builds, install the matching runner with `cargo install cargo-swole --version {harness}`{pin}"
	))
}

/// Opens the harness's readers for the counters swole passed, in `rdpmc` and `read` groups.
#[cfg(target_os = "linux")]
fn open((hardware, software): (usize, usize), every_thread: bool) -> Result<Counters, String> {
	perf::preloaded()?;
	// Counters of the calling thread alone miss another thread, so swole must learn of every
	// other thread a call starts, even one gone by its end, which only the preload's count tells;
	// counters every thread inherits count it, and the record that one ran marks the count sampled.
	if started().is_none() {
		return Err(format!(
			"{COUNTERS} counts only under swole's preload, whose thread count tells whether another thread ran beside \
			 a call"
		));
	}
	Counters::inherited(hardware, software, every_thread)
}

/// Has the timed parts start and stop the perf events swole opened, where there are any.
#[cfg(target_os = "linux")]
fn profiling() -> Result<(), String> {
	__private::PROFILING.store(true, std::sync::atomic::Ordering::Relaxed);
	Ok(())
}

/// Elsewhere swole opens none.
#[cfg(not(target_os = "linux"))]
fn profiling() -> Result<(), String> {
	Err(format!("{PROFILE}: perf events are Linux's"))
}

/// The allocation interposer's controls, which swole preloaded.
#[cfg(any(unix, windows))]
fn hooks() -> Result<Hooks, String> {
	Hooks::find()
}

/// Elsewhere swole preloads no interposer.
#[cfg(not(any(unix, windows)))]
fn hooks() -> Result<Hooks, String> {
	Err(format!("{HEAP}: swole's allocation interposer is Unix's and Windows'"))
}

#[cfg(any(unix, windows))]
use heap::Hooks;

/// Elsewhere there is no interposer to count with.
#[cfg(not(any(unix, windows)))]
#[derive(Clone, Copy)]
enum Hooks {}

#[cfg(not(any(unix, windows)))]
impl Hooks {
	fn reaches(&self) -> bool {
		match *self {}
	}
}

/// On Windows swole's ETW session counts every thread, between the edges the harness marks.
#[cfg(windows)]
fn open(_: (usize, usize), _: bool) -> Result<Counters, String> {
	Counters::open()
}

/// Elsewhere swole opens none.
#[cfg(not(any(target_os = "linux", windows)))]
fn open(_: (usize, usize), _: bool) -> Result<Counters, String> {
	Err(format!("{COUNTERS}: perf counters are Linux's and Windows'"))
}

#[cfg(target_os = "linux")]
use perf::Counters;
#[cfg(windows)]
use windows::Counters;

/// How many threads swole's preload, on macOS its interposer, or on Windows its injected library,
/// saw the process start, when it loaded: a thread a case starts and joins within its call is gone before the case's end can list
/// it.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn started() -> Option<u64> {
	if swolesim() {
		return Some(0);
	}
	static STARTED: std::sync::OnceLock<Option<extern "C" fn() -> u64>> = std::sync::OnceLock::new();
	let started = *STARTED.get_or_init(|| {
		// SAFETY: the preload and the interposer define the symbol as a function of this signature.
		heap::find(c"swole_threads_started")
			.map(|symbol| unsafe { std::mem::transmute::<*mut std::ffi::c_void, extern "C" fn() -> u64>(symbol) })
	});
	started.map(|f| f())
}

/// Elsewhere swole preloads nothing.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn started() -> Option<u64> {
	None
}

/// Tells swole's preload whether a measured call runs, where there is one.
#[inline(always)]
fn measuring(on: bool) {
	#[cfg(target_os = "linux")]
	if !swolesim() {
		perf::measuring(on);
	}
	#[cfg(not(target_os = "linux"))]
	let _ = on;
}

/// Whether the guest runs in the simulator that rejects thread creation.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn swolesim() -> bool {
	valgrind::request(valgrind::SWOLE_SIM, 0) != 0
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn swolesim() -> bool {
	false
}

/// How many threads the process has, as far as the harness can tell.
fn threads() -> Result<usize, String> {
	if swolesim() {
		// SwoleSim rejects thread creation before a guest thread can start.
		return Ok(1);
	}
	#[cfg(target_os = "linux")]
	return perf::threads();
	#[cfg(target_os = "macos")]
	return macos::threads();
	#[cfg(windows)]
	return windows::threads();
	#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
	Ok(1)
}

/// What the harness can tell of the process's other threads at one moment, which another,
/// later, compares against: whether one was there at either, or, under swole's preload, one
/// started between.
#[cfg(not(windows))]
struct Activity {
	live: bool,
	started: Option<u64>,
}

#[cfg(not(windows))]
impl Activity {
	fn now() -> Result<Self, String> {
		Ok(Self {
			live: threads()? > 1,
			started: started(),
		})
	}

	fn ran_since(&self, before: &Self) -> bool {
		before.live
			|| self.live
			|| before
				.started
				.is_some_and(|before| self.started.is_some_and(|after| after > before))
	}
}

/// On Windows, which threads ran cycles, or started or ended, between the two.
#[cfg(windows)]
use windows::Activity;

/// The mapped libc identity of this benchmark process on Linux.
fn libc() -> Result<Option<String>, String> {
	#[cfg(target_os = "linux")]
	return perf::libc().map(Some);
	#[cfg(not(target_os = "linux"))]
	Ok(None)
}

/// Elsewhere swole opens no perf counters.
#[cfg(not(any(target_os = "linux", windows)))]
enum Counters {}

/// The positive number the variable `key` holds, when set.
fn number(key: &str) -> Result<Option<u64>, String> {
	match std::env::var(key) {
		Ok(value) => value
			.parse()
			.ok()
			.filter(|&n| n > 0)
			.map(Some)
			.ok_or(format!("{key} is {value}, not a count")),
		Err(std::env::VarError::NotPresent) => Ok(None),
		Err(std::env::VarError::NotUnicode(_)) => Err(format!("{key} is not UTF-8")),
	}
}

/// Measures one timed sample with fresh recorded counts, even when the caller discards them.
fn time_sample(sampler: &mut dyn __private::Sampler, iterations: u64) -> u64 {
	recorded::reset();
	sampler.time(iterations)
}

/// Times `sampler` once for each line of `commands`, an iteration count, printing each sample's
/// nanoseconds to `out` until `commands` ends, after what the process used over it. Each sample's
/// line starts a line of its own, so a benchmark's own unfinished line never runs into it.
fn serve(
	name: &str,
	mut sampler: Box<dyn __private::Sampler>,
	// The benchmark's metadata before the first sample.
	mut first: String,
	commands: impl BufRead,
	mut out: impl Write,
	watch_threads: bool,
) -> Result<(), String> {
	let mut reported_libc = false;
	let mut reported_threaded = false;
	for line in commands.lines() {
		let line = line.map_err(|e| format!("cannot read a sample's iterations: {e}"))?;
		let iterations = line
			.parse::<u64>()
			.ok()
			.filter(|&n| n > 0)
			.ok_or(format!("cannot sample {line:?} iterations"))?;
		let before = (watch_threads && !reported_threaded).then(Activity::now).transpose()?;
		#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
		let (window, start) = (std::time::Instant::now(), rusage::Usage::now());
		let nanos = time_sample(sampler.as_mut(), iterations);
		let values = recorded::values();
		recorded::check().map_err(|err| format!("{name}: {err}"))?;
		// What the process used, and over how long, goes before the sample's line, which ends what
		// the runner reads of a sample.
		#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
		let used = {
			// Both ends together, so no delay between them counts in one and not the other.
			let (end, wall) = (rusage::Usage::now(), window.elapsed());
			let mut used = rusage::Usage::default();
			end.add_since(start, &mut used);
			// The wall clock only where one clock times the whole sample: a step, setup, or drop
			// between calls, or a benchmark's own timer, leaves the sample wider than its time, so
			// how busy the sample kept the CPUs would not explain that time.
			if sampler.window() == "sample" {
				format!("\n{RUSAGE}{}\n{WALL}{}", used.fields(), wall.as_nanos())
			} else {
				format!("\n{RUSAGE}{}", used.fields())
			}
		};
		#[cfg(not(all(any(unix, windows), target_pointer_width = "64")))]
		let used = "";
		let first = std::mem::take(&mut first);
		let libc_line = if watch_threads && !reported_libc {
			reported_libc = true;
			libc()?.map_or_else(String::new, |libc| format!("\n{LIBC}{libc}"))
		} else {
			String::new()
		};
		let saw_thread = match &before {
			Some(before) => Activity::now()?.ran_since(before),
			None => false,
		};
		let threaded_line = if saw_thread {
			reported_threaded = true;
			format!("\n{THREADED}{name}")
		} else {
			String::new()
		};
		let recorded: String = values
			.into_iter()
			.map(|(counter, value)| format!("\n{RECORDED}{value} {counter} {name}"))
			.collect();
		// One write, which takes stdout's lock once, so a thread the benchmark left printing
		// cannot write between the records.
		write!(
			out,
			"{first}{libc_line}{threaded_line}{used}{recorded}\n{SAMPLE}{nanos}\n"
		)
		.and_then(|()| out.flush())
		.map_err(|e| format!("cannot write a sample: {e}"))?;
	}
	// An add after the last sample, such as from a thread that outlived its call or the drop of the
	// input the sampler kept.
	drop(sampler);
	recorded::check().map_err(|err| format!("{name}: {err}"))
}

/// The counts of `rdpmc` and `read` counters in `key` as `<rdpmc>+<read>`, with at least one in all.
fn split(key: &str) -> Result<Option<(usize, usize)>, String> {
	let value = match std::env::var(key) {
		Ok(value) => value,
		Err(std::env::VarError::NotPresent) => return Ok(None),
		Err(std::env::VarError::NotUnicode(_)) => return Err(format!("{key} is not UTF-8")),
	};
	value
		.split_once('+')
		.and_then(|(hardware, software)| Some((hardware.parse().ok()?, software.parse().ok()?)))
		.filter(|&(hardware, software): &(usize, usize)| hardware + software > 0)
		.map(Some)
		.ok_or(format!("{key} is {value}, expected <rdpmc>+<read> counters"))
}

/// Each case by its name, expanding only the functions that can produce `only` when set.
/// Each argument moves into its case, so the case always runs the argument it names.
fn cases<'a>(
	benches: impl IntoIterator<Item = &'a __private::Bench>,
	only: Option<&str>,
) -> Result<BTreeMap<String, __private::Case>, String> {
	let mut cases = BTreeMap::new();
	for bench in benches {
		let base = bench.base();
		if let Some(only) = only
			&& only != base
			&& !only
				.strip_prefix(&base)
				.is_some_and(|suffix| suffix.starts_with('[') && suffix.ends_with(']'))
		{
			continue;
		}
		// Empty args, such as a row the host lacks, are no cases.
		for case in (bench.cases)() {
			let name = match &case.arg {
				Some(arg) => format!("{base}[{arg}]"),
				None => base.clone(),
			};
			// swole reads names a line each, and Kixel Quest takes none holding one.
			if name.chars().any(char::is_control) {
				return Err(format!(
					"{name:?} holds a control character, which no benchmark's name may"
				));
			}
			if cases.contains_key(&name) {
				return Err(format!("two benchmarks are named {name}"));
			}
			// A call that processes nothing has no rate, and its measures none to divide by.
			if let Some(throughput) = &case.throughput
				&& !throughput.amount.is_some_and(|n| n > 0)
			{
				return Err(format!(
					"{name}: its {} is not a positive count, which each call must process",
					throughput.unit
				));
			}
			cases.insert(name, case);
		}
	}
	Ok(cases)
}

/// What `#[bench]` expands to, which only it may use.
#[doc(hidden)]
pub mod __private {
	use std::ffi::CString;
	use std::fmt::Display;
	use std::time::{Duration, Instant};

	use std::cell::RefCell;

	pub use core::hint::black_box;
	pub use inventory;

	use crate::Iterations;

	/// One `#[bench]` function, registered at link time.
	pub struct Bench {
		/// Its file, as `file!()` names it: relative to the workspace root.
		pub file: &'static str,
		/// Its module, as `module_path!()` names it, starting with the crate's.
		pub module: &'static str,
		pub name: &'static str,
		/// Its cases: one without args, else one per argument, built by evaluating the args once.
		pub cases: fn() -> Vec<Case>,
	}

	/// Builds a case's sampler, running its setup.
	type Build = Box<dyn FnOnce() -> Box<dyn Sampler>>;

	/// One case of a benchmark, ready to set up.
	pub struct Case {
		/// Its argument, shown, when the benchmark declares args.
		pub(crate) arg: Option<String>,
		/// What each call processes, when the benchmark declares it.
		pub(crate) throughput: Option<Throughput>,
		pub(crate) build: Build,
	}

	/// What each call of a case processes: `bytes` or `items`, and how many, which swole divides
	/// its measures by.
	pub struct Throughput {
		pub(crate) unit: &'static str,
		/// How many, or `None` for a number no `u64` holds, such as a negative one.
		pub(crate) amount: Option<u64>,
	}

	/// Each call processes `n` bytes.
	pub fn bytes<N: TryInto<u64>>(n: N) -> Throughput {
		Throughput {
			unit: "bytes",
			amount: n.try_into().ok(),
		}
	}

	/// Each call processes `n` items.
	pub fn items<N: TryInto<u64>>(n: N) -> Throughput {
		Throughput {
			unit: "items",
			amount: n.try_into().ok(),
		}
	}

	/// Calls `amount` with a clone of a case's argument, which gives a closure such as `|s| s.len()`
	/// its parameter's type, as calling the closure directly would not.
	pub fn amount<A: Clone, N>(arg: &A, amount: impl FnOnce(A) -> N) -> N {
		amount(arg.clone())
	}

	inventory::collect!(Bench);

	impl Bench {
		/// Its name before any argument: the file, the module path within the crate, then
		/// the function, as CodSpeed's crates name theirs by file, group, and function.
		pub(crate) fn base(&self) -> String {
			// `file!()` separates with `\` on Windows, and a name is the same on every host.
			let file = if cfg!(windows) {
				std::borrow::Cow::Owned(self.file.replace('\\', "/"))
			} else {
				std::borrow::Cow::Borrowed(self.file)
			};
			match self.module.split_once("::") {
				Some((_, path)) => format!("{file}::{path}::{}", self.name),
				None => format!("{file}::{}", self.name),
			}
		}
	}

	/// A case set up, which runs its benchmark once counted or many times timed.
	pub trait Sampler {
		/// Calls the benchmark `iterations` times, counting a deterministic stratified subset of
		/// at most `COUNTED_CALLS` calls between the meter's requests while watching every call
		/// for worker threads, and returns how many calls the count covers.
		fn count(&mut self, meter: &Meter, iterations: u64) -> u64;
		/// Calls the benchmark `iterations` times, returning the nanoseconds its timed part took.
		fn time(&mut self, iterations: u64) -> u64;
		/// Whether the benchmark returns its own time, rather than its calls' wall clock.
		fn self_timed(&self) -> bool {
			false
		}
		/// What its clock brackets, as a profile says: `sample`, `call`, or `own`.
		fn window(&self) -> &'static str;
	}

	/// A deterministic, phase-free subset of `iterations` calls: every call when `iterations <=
	/// COUNTED_CALLS`, else one call per equal stratum at a deterministic SplitMix64-jittered
	/// offset, so every pass and both sides of a comparison count the same calls without locking
	/// onto periodic work (power-of-two, even/odd, etc.).
	pub(crate) struct Pick {
		iterations: u64,
		count: u64,
		stratum: u64,
		next: u64,
	}

	impl Pick {
		pub(crate) fn new(iterations: u64) -> Self {
			let count = iterations.min(crate::COUNTED_CALLS);
			let mut pick = Self {
				iterations,
				count,
				stratum: 0,
				next: 0,
			};
			pick.next = pick.at(0);
			pick
		}

		fn at(&self, s: u64) -> u64 {
			if self.count == 0 || s >= self.count {
				return u64::MAX;
			}
			if self.iterations <= crate::COUNTED_CALLS {
				return s;
			}
			let lo = (u128::from(s) * u128::from(self.iterations) / u128::from(self.count)) as u64;
			let hi = (u128::from(s + 1) * u128::from(self.iterations) / u128::from(self.count)) as u64;
			let mut z = s.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ self.iterations;
			z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
			z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
			z ^= z >> 31;
			lo + z % (hi - lo)
		}

		#[inline(always)]
		pub(crate) fn take(&mut self, i: u64) -> bool {
			if i == self.next {
				self.stratum += 1;
				self.next = self.at(self.stratum);
				true
			} else {
				false
			}
		}
	}

	/// Brackets one case with Callgrind's client requests, so Valgrind run with
	/// `--instr-atstart=no` counts it alone and dumps it under its name. Natively each
	/// request is an instruction sequence that does nothing, and the perf counters swole opened,
	/// when it did, count instead.
	pub struct Meter {
		name: CString,
		counters: Option<crate::Counters>,
		/// The allocation interposer, when the meter has it count over each call.
		pub(crate) heap: Option<crate::Hooks>,
		/// The heap's net change from the case's setup to its first counted call, when the
		/// interposer counts.
		#[cfg(any(unix, windows))]
		setup: std::cell::Cell<Option<i64>>,
		/// The threads the process had started as the case's setup began, when the interposer
		/// counts it.
		#[cfg(any(unix, windows))]
		setup_started: std::cell::Cell<Option<u64>>,
		/// The bytes of the box the harness holds the case's sampler in, which the setup's
		/// window counts and [`Meter::start`] takes back out.
		pub(crate) boxed: std::cell::Cell<i64>,
		/// What the case's calls used and whether other threads ran, when swole runs it.
		watch: Option<RefCell<Watching>>,
	}

	/// What a meter saw over a case's calls.
	pub(crate) struct Watched {
		/// Whether the process had another thread during them, when swole runs it.
		pub threaded: Option<bool>,
		/// What the process used over them, as the harness prints it, when perf counters count.
		pub usage: Option<String>,
		/// Each perf counter's value, when they count.
		pub counted: Option<Vec<u64>>,
		/// What the allocation interposer counted, when it counts.
		#[cfg(any(unix, windows))]
		pub allocs: Option<crate::heap::Counted>,
		#[cfg(not(any(unix, windows)))]
		pub allocs: Option<std::convert::Infallible>,
	}

	/// What a meter has seen so far.
	struct Watching {
		threaded: bool,
		/// Whether `/proc/self/task` has been scanned at least once.
		#[cfg(not(windows))]
		checked: bool,
		/// Last observed `swole_threads_started()` count, so `/proc/self/task` is rescanned only
		/// when a new thread was created or when no preload is loaded.
		#[cfg(not(windows))]
		last_started: Option<u64>,
		/// How many threads the preload saw start before the current call.
		#[cfg(not(windows))]
		started: Option<u64>,
		/// What the other threads had run as the current call started.
		#[cfg(windows)]
		since: Option<crate::Activity>,
		#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
		usage: Option<(crate::rusage::Usage, crate::rusage::Usage)>,
		/// Why a call could not be watched.
		error: Option<String>,
	}

	impl Meter {
		/// A meter of the case `name`, which also starts and stops `counters`, when given, and
		/// when `watched`, sees whether other threads ran (recording `rusage` when `record_usage`).
		pub(crate) fn new(
			name: &str,
			counters: Option<crate::Counters>,
			watched: bool,
			record_usage: bool,
		) -> Result<Self, String> {
			let name = CString::new(name).map_err(|_| format!("{name:?} holds a NUL"))?;
			#[cfg(not(all(any(unix, windows), target_pointer_width = "64")))]
			let _ = record_usage;
			let watch = watched.then(|| {
				RefCell::new(Watching {
					threaded: false,
					#[cfg(not(windows))]
					checked: false,
					#[cfg(not(windows))]
					last_started: None,
					#[cfg(not(windows))]
					started: None,
					#[cfg(windows)]
					since: None,
					#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
					usage: record_usage.then(Default::default),
					error: None,
				})
			});
			Ok(Self {
				name,
				counters,
				heap: None,
				#[cfg(any(unix, windows))]
				setup: std::cell::Cell::new(None),
				#[cfg(any(unix, windows))]
				setup_started: std::cell::Cell::new(None),
				boxed: std::cell::Cell::new(0),
				watch,
			})
		}

		/// Starts counting the heap the case holds as its counted call starts, what its setup,
		/// steps, and uncounted call leave, when the interposer counts: every thread's, so another
		/// one there already, or started before the call, makes it a sample.
		pub(crate) fn open_setup(&self) {
			#[cfg(any(unix, windows))]
			if let Some(heap) = &self.heap {
				if let Some(watch) = &self.watch {
					watch.borrow_mut().look();
				}
				self.setup_started.set(crate::started());
				heap.start();
			}
		}

		/// Zeroes the counts and starts counting.
		#[inline(always)]
		pub fn start(&self) {
			crate::recorded::open();
			if let Some(watch) = &self.watch {
				let mut watch = watch.borrow_mut();
				watch.before();
				// The interposer counts every thread's allocations, so on Windows, where the check
				// above sees only threads that ran and told the harness so, a heap pass also looks
				// for one there at all.
				#[cfg(windows)]
				if self.heap.is_some() {
					watch.look();
				}
			}
			// After the meter's own look at the process's threads, which is no read of the call's.
			crate::measuring(true);
			crate::valgrind::request(crate::valgrind::ZERO_STATS, 0);
			crate::valgrind::request(crate::valgrind::START_INSTRUMENTATION, 0);
			#[cfg(any(target_os = "linux", windows))]
			if let Some(counters) = &self.counters {
				counters.start();
			}
			// Last, so nothing the meter does itself, such as listing the process's threads,
			// counts as the call's.
			#[cfg(any(unix, windows))]
			if let Some(heap) = &self.heap {
				if self.setup.get().is_none() {
					self.setup.set(Some(heap.retained() - self.boxed.get()));
					// A thread the setup started and joined, which no look at the threads finds.
					if crate::started() != self.setup_started.get()
						&& let Some(watch) = &self.watch
					{
						watch.borrow_mut().threaded = true;
					}
				}
				heap.start();
			}
		}

		/// Stops counting and dumps the count under the case's name.
		#[inline(always)]
		pub fn stop(&self) {
			#[cfg(any(unix, windows))]
			if let Some(heap) = &self.heap {
				heap.stop();
			}
			#[cfg(any(target_os = "linux", windows))]
			if let Some(counters) = &self.counters {
				counters.stop();
			}
			crate::valgrind::request(crate::valgrind::STOP_INSTRUMENTATION, 0);
			crate::valgrind::request(crate::valgrind::DUMP_STATS_AT, self.name.as_ptr() as usize);
			crate::measuring(false);
			if let Some(watch) = &self.watch {
				let mut watch = watch.borrow_mut();
				watch.after();
				#[cfg(windows)]
				if self.heap.is_some() {
					watch.look();
				}
			}
			crate::recorded::close();
		}

		/// Watches an uncounted call (skipped by stratified sampling) for worker threads without
		/// opening counters or scanning `/proc/self/task` unless a new thread was started.
		#[inline(always)]
		pub(crate) fn uncounted<R>(&self, f: impl FnOnce() -> R) -> R {
			let Some(watch) = &self.watch else {
				return measured(f);
			};
			let before = watch.borrow_mut().begin_uncounted();
			let out = measured(f);
			watch.borrow_mut().end_uncounted(before);
			out
		}

		/// What the meter saw over every call, once they have run.
		pub(crate) fn finish(self) -> Result<Watched, String> {
			let Some(watch) = self.watch else {
				return Ok(Watched {
					threaded: None,
					usage: None,
					counted: None,
					allocs: None,
				});
			};
			let mut watch = watch.into_inner();
			// On Windows, a thread there at the end ran inside no call, so only a heap pass, whose
			// interposer would count its allocations, looks for one.
			if cfg!(not(windows)) || self.heap.is_some() {
				watch.look();
			}
			if let Some(err) = watch.error {
				return Err(err);
			}
			#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
			let usage = watch.usage.map(|(_, used)| used.fields());
			#[cfg(not(all(any(unix, windows), target_pointer_width = "64")))]
			let usage = None;
			// A threaded case's counters of the calling thread alone missed the other threads, so
			// swole discards them, and a failed read of them must not cost the case its times;
			// counters every thread inherited counted them.
			#[cfg(target_os = "linux")]
			let counted = self
				.counters
				.filter(|counters| counters.every_thread() || !watch.threaded)
				.map(|counters| counters.read())
				.transpose()?;
			// swole's session sees every thread, so it says which ran beside a call.
			#[cfg(windows)]
			let counted = self.counters.map(crate::Counters::read).transpose()?;
			#[cfg(not(any(target_os = "linux", windows)))]
			let counted = self.counters.map(|counters| match counters {});
			#[cfg(any(unix, windows))]
			let allocs = self
				.heap
				.map(|heap| {
					let setup = self.setup.get().ok_or("counted no call of the case")?;
					Ok::<_, &str>(heap.read(setup))
				})
				.transpose()?;
			#[cfg(not(any(unix, windows)))]
			let allocs = self.heap.map(|heap| match heap {});
			Ok(Watched {
				threaded: Some(watch.threaded),
				usage,
				counted,
				allocs,
			})
		}
	}

	impl Watching {
		/// Checks `/proc/self/task` once initially, and again only when no preload is active or
		/// when `swole_threads_started()` changed since the last scan.
		#[cfg(not(windows))]
		#[inline(always)]
		fn check_threads(&mut self) -> Option<u64> {
			let now = crate::started();
			if !self.checked || now.is_none() || now != self.last_started {
				self.look();
				self.checked = true;
				self.last_started = now;
			}
			now
		}

		/// Before a counted call: whether another thread is there already, and what was used so far.
		fn before(&mut self) {
			#[cfg(not(windows))]
			{
				self.started = self.check_threads();
			}
			#[cfg(windows)]
			{
				self.since = self.activity();
			}
			#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
			if let Some((start, _)) = &mut self.usage {
				*start = crate::rusage::Usage::now();
			}
		}

		/// After a counted call: what it used, and whether another thread is there, or was started and is gone.
		fn after(&mut self) {
			#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
			if let Some((start, used)) = &mut self.usage {
				crate::rusage::Usage::now().add_since(*start, used);
			}
			#[cfg(not(windows))]
			if self.check_threads() != self.started {
				self.threaded = true;
			}
			#[cfg(windows)]
			{
				let before = self.since.take();
				self.ran(before);
			}
		}

		#[cfg(not(windows))]
		#[inline(always)]
		fn begin_uncounted(&mut self) -> Option<u64> {
			self.check_threads()
		}

		#[cfg(not(windows))]
		#[inline(always)]
		fn end_uncounted(&mut self, before: Option<u64>) {
			let now = crate::started();
			if now != before {
				self.threaded = true;
				self.last_started = now;
			}
		}

		/// As elsewhere, an uncounted call checks only whether a thread started or ended, with no
		/// look at the threads: a worker that runs in it runs in the counted calls too.
		#[cfg(windows)]
		#[inline(always)]
		fn begin_uncounted(&mut self) -> u64 {
			crate::windows::lifetimes()
		}

		#[cfg(windows)]
		#[inline(always)]
		fn end_uncounted(&mut self, before: u64) {
			if crate::windows::lifetimes() != before {
				self.threaded = true;
			}
		}

		/// What the other threads have run, as a call starts.
		#[cfg(windows)]
		fn activity(&mut self) -> Option<crate::Activity> {
			crate::Activity::now()
				.map_err(|err| {
					self.error.get_or_insert(err);
				})
				.ok()
		}

		/// Notes whether another thread ran since `before`, as a call ends.
		#[cfg(windows)]
		fn ran(&mut self, before: Option<crate::Activity>) {
			let Some(before) = before else {
				return;
			};
			match crate::Activity::now() {
				Ok(now) => self.threaded |= now.ran_since(&before),
				Err(err) => {
					self.error.get_or_insert(err);
				}
			}
		}

		/// Notes whether the process has a thread besides the one calling the benchmark.
		fn look(&mut self) {
			match crate::threads() {
				Ok(threads) => self.threaded |= threads > 1,
				Err(err) => {
					self.error.get_or_insert(err);
				}
			}
		}
	}

	/// Whether a timed part starts and stops the perf events swole opened to profile it.
	#[cfg(target_os = "linux")]
	pub(crate) static PROFILING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

	/// Whether a profile's events run, which a sample checks once, so its timed parts are timed
	/// as they would be without.
	fn profiling() -> bool {
		#[cfg(target_os = "linux")]
		return PROFILING.load(std::sync::atomic::Ordering::Relaxed);
		#[cfg(not(target_os = "linux"))]
		false
	}

	/// Starts or stops the events a profile samples with, when it runs.
	#[inline(always)]
	fn profile(on: bool) {
		#[cfg(target_os = "linux")]
		if profiling() {
			crate::perf::toggle(on);
		}
		#[cfg(not(target_os = "linux"))]
		let _ = on;
	}

	/// Starts the clock around a timed part, then, when `PROFILED`, a profile's events, so all
	/// they record lies within the time.
	#[inline(always)]
	fn clock<const PROFILED: bool>() -> Instant {
		crate::recorded::open();
		let start = Instant::now();
		if PROFILED {
			profile(true);
		}
		start
	}

	/// What the timed part `start` began took, after stopping a profile's events when `PROFILED`.
	#[inline(always)]
	fn since<const PROFILED: bool>(start: Instant) -> Duration {
		if PROFILED {
			profile(false);
		}
		let elapsed = start.elapsed();
		crate::recorded::close();
		elapsed
	}

	/// What a benchmark that times itself returns, with a profile's events running around it,
	/// which cannot start with its clock.
	#[inline(always)]
	fn own(call: impl FnOnce() -> Duration) -> u64 {
		crate::recorded::open();
		profile(true);
		let elapsed = call();
		profile(false);
		crate::recorded::close();
		nanos(elapsed)
	}

	/// Calls `f` as a measured call, whose [`crate::Counter`] adds count, outside any clock or count.
	#[inline(always)]
	fn measured<R>(f: impl FnOnce() -> R) -> R {
		crate::recorded::open();
		let out = f();
		crate::recorded::close();
		out
	}

	/// The nanoseconds in `elapsed`, as a sample reports them.
	fn nanos(elapsed: Duration) -> u64 {
		u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX)
	}

	/// A benchmark whose every call takes an input of its own, which `make` builds before the
	/// count or the clock starts, or none.
	struct Fresh<M, F> {
		make: M,
		call: F,
		/// Whether `make` is the benchmark's own setup, which runs just before each call, rather
		/// than a clone of its argument, which a sample may build for all of its calls first.
		setup: bool,
	}

	impl<M, F> Fresh<M, F> {
		/// Whether a sample builds every call's input before the first call: clones of the
		/// argument, with nothing to drop.
		fn batched<I, O>(&self) -> bool {
			!self.setup && !std::mem::needs_drop::<I>() && !std::mem::needs_drop::<O>()
		}
	}

	impl<I, O, M: FnMut() -> I, F: FnMut(I) -> O> Sampler for Fresh<M, F> {
		fn count(&mut self, meter: &Meter, iterations: u64) -> u64 {
			// A count around each counted call, whatever the case's shape, so each carries the
			// same fixed start and stop cost on every side of a comparison.
			let mut pick = Pick::new(iterations);
			let mut calls = 0;
			if self.batched::<I, O>() {
				// Clones prepared as `time` prepares them: all of them before the first call.
				let inputs: Vec<I> = (0..iterations).map(|_| (self.make)()).collect();
				for (i, input) in (0..).zip(inputs) {
					if !pick.take(i) {
						meter.uncounted(|| black_box((self.call)(input)));
						continue;
					}
					meter.start();
					black_box((self.call)(input));
					meter.stop();
					calls += 1;
				}
				return calls;
			}
			for i in 0..iterations {
				let input = (self.make)();
				if !pick.take(i) {
					let output = meter.uncounted(|| black_box((self.call)(input)));
					drop(output);
					continue;
				}
				meter.start();
				let output = black_box((self.call)(input));
				meter.stop();
				drop(output);
				calls += 1;
			}
			calls
		}

		fn window(&self) -> &'static str {
			if self.batched::<I, O>() { "sample" } else { "call" }
		}

		fn time(&mut self, iterations: u64) -> u64 {
			if profiling() {
				self.timed::<true>(iterations)
			} else {
				self.timed::<false>(iterations)
			}
		}
	}

	impl<I, O, M: FnMut() -> I, F: FnMut(I) -> O> Fresh<M, F> {
		/// Times `iterations` calls, starting and stopping a profile's events when `PROFILED`.
		fn timed<const PROFILED: bool>(&mut self, iterations: u64) -> u64 {
			if self.batched::<I, O>() {
				// Clones with nothing to drop, so one clock around every call, the clones built
				// before it and their vector freed after it.
				let mut inputs: Vec<I> = (0..iterations).map(|_| (self.make)()).collect();
				let start = clock::<PROFILED>();
				for input in inputs.drain(..) {
					black_box((self.call)(input));
				}
				let elapsed = since::<PROFILED>(start);
				drop(inputs);
				return nanos(elapsed);
			}
			// A clock around each call, so each setup runs just before its call, and no call's
			// input or output, such as a large fixture or a lock's guard, is still held when the
			// next runs.
			let mut total = Duration::ZERO;
			for _ in 0..iterations {
				let input = (self.make)();
				let start = clock::<PROFILED>();
				let output = black_box((self.call)(input));
				total += since::<PROFILED>(start);
				drop(output);
			}
			nanos(total)
		}
	}

	/// A benchmark that borrows one input, built once, across every call, with steps on it
	/// before and after each call that neither the count nor the clock sees.
	struct Kept<I, F> {
		input: I,
		call: F,
		before: Option<Step<I>>,
		after: Option<Step<I>>,
	}

	/// A step on a kept input between calls.
	type Step<I> = Box<dyn FnMut(&mut I)>;

	impl<I, O, F: FnMut(&mut I) -> O> Sampler for Kept<I, F> {
		fn count(&mut self, meter: &Meter, iterations: u64) -> u64 {
			// A count around each counted call, as `Fresh` counts.
			let mut pick = Pick::new(iterations);
			let mut calls = 0;
			for i in 0..iterations {
				if let Some(before) = &mut self.before {
					before(&mut self.input);
				}
				let output = if pick.take(i) {
					meter.start();
					let output = black_box((self.call)(&mut self.input));
					meter.stop();
					calls += 1;
					output
				} else {
					meter.uncounted(|| black_box((self.call)(&mut self.input)))
				};
				drop(output);
				if let Some(after) = &mut self.after {
					after(&mut self.input);
				}
			}
			calls
		}

		fn window(&self) -> &'static str {
			if self.before.is_none() && self.after.is_none() && !std::mem::needs_drop::<O>() {
				"sample"
			} else {
				"call"
			}
		}

		fn time(&mut self, iterations: u64) -> u64 {
			if profiling() {
				self.timed::<true>(iterations)
			} else {
				self.timed::<false>(iterations)
			}
		}
	}

	impl<I, O, F: FnMut(&mut I) -> O> Kept<I, F> {
		/// Times `iterations` calls, starting and stopping a profile's events when `PROFILED`.
		fn timed<const PROFILED: bool>(&mut self, iterations: u64) -> u64 {
			if self.before.is_none() && self.after.is_none() && !std::mem::needs_drop::<O>() {
				// No step and nothing to drop, so one clock around every call.
				let start = clock::<PROFILED>();
				for _ in 0..iterations {
					black_box((self.call)(&mut self.input));
				}
				return nanos(since::<PROFILED>(start));
			}
			// A step or a drop between calls, so a clock around each call: no output, such as a
			// lock's guard, is still held when the next call runs.
			let mut total = Duration::ZERO;
			for _ in 0..iterations {
				if let Some(before) = &mut self.before {
					before(&mut self.input);
				}
				let start = clock::<PROFILED>();
				let output = black_box((self.call)(&mut self.input));
				total += since::<PROFILED>(start);
				drop(output);
				if let Some(after) = &mut self.after {
					after(&mut self.input);
				}
			}
			nanos(total)
		}
	}

	/// A benchmark that times itself, given the iterations to run, with an input of its own
	/// each sample, which `make` builds, or none.
	struct FreshTimed<M, F> {
		make: M,
		call: F,
	}

	impl<I, M: FnMut() -> I, F: FnMut(I, Iterations) -> Duration> Sampler for FreshTimed<M, F> {
		fn count(&mut self, meter: &Meter, iterations: u64) -> u64 {
			// It runs its iterations itself, so one count covers them all.
			let input = (self.make)();
			meter.start();
			black_box((self.call)(input, Iterations(iterations)));
			meter.stop();
			iterations
		}

		fn time(&mut self, iterations: u64) -> u64 {
			let input = (self.make)();
			own(|| (self.call)(input, Iterations(iterations)))
		}

		fn self_timed(&self) -> bool {
			true
		}

		fn window(&self) -> &'static str {
			"own"
		}
	}

	/// A benchmark that times itself, given the iterations to run, borrowing one input
	/// across every sample.
	struct KeptTimed<I, F> {
		input: I,
		call: F,
	}

	impl<I, F: FnMut(&mut I, Iterations) -> Duration> Sampler for KeptTimed<I, F> {
		fn count(&mut self, meter: &Meter, iterations: u64) -> u64 {
			// It runs its iterations itself, so one count covers them all.
			meter.start();
			black_box((self.call)(&mut self.input, Iterations(iterations)));
			meter.stop();
			iterations
		}

		fn time(&mut self, iterations: u64) -> u64 {
			own(|| (self.call)(&mut self.input, Iterations(iterations)))
		}

		fn self_timed(&self) -> bool {
			true
		}

		fn window(&self) -> &'static str {
			"own"
		}
	}

	/// A benchmark whose every call takes an input its setup, `make`, builds just before it.
	pub fn fresh<I: 'static, O: 'static>(
		make: impl FnMut() -> I + 'static,
		call: impl FnMut(I) -> O + 'static,
	) -> Box<dyn Sampler> {
		Box::new(Fresh {
			make,
			call,
			setup: true,
		})
	}

	/// A benchmark whose every call takes a clone of its argument, which `make` makes, or none.
	pub fn cloned<I: 'static, O: 'static>(
		make: impl FnMut() -> I + 'static,
		call: impl FnMut(I) -> O + 'static,
	) -> Box<dyn Sampler> {
		Box::new(Fresh {
			make,
			call,
			setup: false,
		})
	}

	/// A benchmark that borrows `input` across every call, with optional steps between calls.
	pub fn kept<I: 'static, O: 'static>(
		input: I,
		call: impl FnMut(&mut I) -> O + 'static,
		before: Option<Step<I>>,
		after: Option<Step<I>>,
	) -> Box<dyn Sampler> {
		Box::new(Kept {
			input,
			call,
			before,
			after,
		})
	}

	/// A benchmark that times itself, with an input `make` builds each sample, or none.
	pub fn fresh_timed<I: 'static>(
		make: impl FnMut() -> I + 'static,
		call: impl FnMut(I, Iterations) -> Duration + 'static,
	) -> Box<dyn Sampler> {
		Box::new(FreshTimed { make, call })
	}

	/// A benchmark that times itself, borrowing `input` across every sample.
	pub fn kept_timed<I: 'static>(
		input: I,
		call: impl FnMut(&mut I, Iterations) -> Duration + 'static,
	) -> Box<dyn Sampler> {
		Box::new(KeptTimed { input, call })
	}

	/// A step on a kept input between calls, boxed.
	pub fn step<I>(step: impl FnMut(&mut I) + 'static) -> Option<Step<I>> {
		Some(Box::new(step))
	}

	/// Whether `path`, a `file!()`, is relative, so a benchmark's name holds no host's path.
	pub const fn relative(path: &str) -> bool {
		match path.as_bytes() {
			[b'/' | b'\\', ..] => false,
			// A Windows drive.
			[_, b':', ..] => false,
			_ => true,
		}
	}

	/// The one case of a benchmark without args, which `build` sets up, each call processing
	/// `throughput`.
	pub fn single(throughput: Option<Throughput>, build: impl FnOnce() -> Box<dyn Sampler> + 'static) -> Vec<Case> {
		vec![Case {
			arg: None,
			throughput,
			build: Box::new(build),
		}]
	}

	/// A case per argument among `args`, shown, each moving its argument into the setup `make`
	/// builds from it, beside what each of its calls processes. `make`'s body gives the argument
	/// the type it runs with.
	pub fn each<A: Display, B: FnOnce() -> Box<dyn Sampler> + 'static>(
		args: impl IntoIterator<Item = A>,
		make: impl Fn(A) -> (Option<Throughput>, B),
	) -> Vec<Case> {
		args.into_iter()
			.map(|arg| {
				let shown = arg.to_string();
				let (throughput, build) = make(arg);
				Case {
					arg: Some(shown),
					throughput,
					build: Box::new(build),
				}
			})
			.collect()
	}
}

/// Callgrind's client requests, from valgrind/callgrind.h.
mod valgrind {
	const BASE: usize = ((b'C' as usize) << 24) | ((b'T' as usize) << 16);
	pub const ZERO_STATS: usize = BASE + 1;
	pub const DUMP_STATS_AT: usize = BASE + 3;
	pub const START_INSTRUMENTATION: usize = BASE + 4;
	pub const STOP_INSTRUMENTATION: usize = BASE + 5;
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub const SWOLE_SETUP: usize = 0x5357_0001;
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub const SWOLE_SAMPLER: usize = 0x5357_0002;
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub const SWOLE_SIM: usize = 0x5357_0003;
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub const SWOLE_HEAP_PROBE: usize = 0x5357_0004;

	/// A client request: Valgrind's magic preamble, a no-op on the CPU, then the request,
	/// which Valgrind reads from `args`.
	#[inline(always)]
	pub fn request(code: usize, arg: usize) -> usize {
		let args = [code, arg, 0, 0, 0, 0];
		#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
		let result;
		#[cfg(target_arch = "x86_64")]
		// SAFETY: the rotations sum to 128, leaving rdi as it was, and `xchg rbx, rbx` changes
		// nothing; under Valgrind, the request reads `args` and writes rdx.
		unsafe {
			std::arch::asm!(
				"rol rdi, 3", "rol rdi, 13", "rol rdi, 61", "rol rdi, 51", "xchg rbx, rbx",
				in("rax") args.as_ptr(),
				inout("rdx") 0usize => result,
				options(nostack),
			);
		}
		#[cfg(target_arch = "aarch64")]
		// SAFETY: the rotations sum to 128, leaving x12 as it was, and `orr x10, x10, x10`
		// changes nothing; under Valgrind, the request reads `args` and writes x3.
		unsafe {
			std::arch::asm!(
				"ror x12, x12, #3", "ror x12, x12, #13", "ror x12, x12, #51", "ror x12, x12, #61",
				"orr x10, x10, x10",
				in("x4") args.as_ptr(),
				inout("x3") 0usize => result,
				options(nostack),
			);
		}
		// Elsewhere Valgrind cannot run, so there is nothing to request.
		#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
		let result = {
			let _ = args;
			0
		};
		result
	}
}

#[cfg(test)]
mod tests {
	use std::cell::RefCell;
	use std::rc::Rc;
	use std::time::Duration;

	use super::__private::{
		Bench, Meter, Sampler, cloned, each, fresh, fresh_timed, kept, kept_timed, relative, single, step,
	};
	use super::*;

	#[test]
	fn runs_only_for_a_runner_of_its_own_release() {
		assert!(same_release(Some(env!("CARGO_PKG_VERSION").into())).is_ok());
		let other = same_release(Some("0.0.1".into())).unwrap_err();
		assert!(other.contains("swole 0.0.1 runs it"), "{other}");
		assert!(other.contains("\"=0.0.1\""), "{other}");
		assert!(
			other.contains(&format!("--version {}", env!("CARGO_PKG_VERSION"))),
			"{other}"
		);
		let old = same_release(None).unwrap_err();
		assert!(old.contains("predates"), "{old}");
		assert!(!old.contains("requirement"), "{old}");
	}

	fn nothing() -> Box<dyn Sampler> {
		fresh(|| (), |()| ())
	}

	/// Holds every test that measures a call, since whether one is measured, and the counters
	/// registered, are the process's.
	fn serial() -> std::sync::MutexGuard<'static, ()> {
		static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
		SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
	}

	fn bench(module: &'static str, name: &'static str) -> Bench {
		Bench {
			file: "benches/a.rs",
			module,
			name,
			cases: || single(None, nothing),
		}
	}

	#[test]
	fn names_each_case_by_file_module_function_and_argument() {
		let benches = [
			bench("a", "top"),
			bench("a::inner::deeper", "nested"),
			Bench {
				file: "benches/a.rs",
				module: "a",
				name: "sized",
				cases: || each(["16", "1024"], |_| (None, nothing)),
			},
		];
		let cases = cases(&benches, None).unwrap();
		let names: Vec<&str> = cases.keys().map(String::as_str).collect();
		assert_eq!(
			names,
			[
				"benches/a.rs::inner::deeper::nested",
				"benches/a.rs::sized[1024]",
				"benches/a.rs::sized[16]",
				"benches/a.rs::top",
			]
		);
	}

	#[cfg(windows)]
	#[test]
	fn names_a_windows_file_with_forward_slashes() {
		let bench = Bench {
			file: "benches\\a.rs",
			..bench("a", "f")
		};
		assert_eq!(bench.base(), "benches/a.rs::f");
	}

	#[test]
	fn refuses_two_cases_of_one_name_and_args_of_none() {
		let twice = [Bench {
			file: "benches/a.rs",
			module: "a",
			name: "f",
			cases: || each([1, 1], |_| (None, nothing)),
		}];
		assert_eq!(
			cases(&twice, None).err().unwrap(),
			"two benchmarks are named benches/a.rs::f[1]"
		);
		// Two registrations of the same function both match a selected case.
		let registrations = [bench("a", "f"), bench("a", "f")];
		assert_eq!(
			cases(&registrations, Some("benches/a.rs::f")).err().unwrap(),
			"two benchmarks are named benches/a.rs::f"
		);
		let lines = [Bench {
			file: "benches/a.rs",
			module: "a",
			name: "f",
			cases: || each(["a\nb"], |_| (None, nothing)),
		}];
		assert!(cases(&lines, None).err().unwrap().contains("control character"));
		let empty = [Bench {
			file: "benches/a.rs",
			module: "a",
			name: "f",
			cases: || each(Vec::<u8>::new(), |_| (None, nothing)),
		}];
		assert!(cases(&empty, None).unwrap().is_empty());
		// A count each call processes must be positive and fit a u64.
		let nothing_processed = [Bench {
			file: "benches/a.rs",
			module: "a",
			name: "f",
			cases: || each([0, -1, 2], |n| (Some(__private::bytes(n)), nothing)),
		}];
		assert_eq!(
			cases(&nothing_processed, None).err().unwrap(),
			"benches/a.rs::f[0]: its bytes is not a positive count, which each call must process"
		);
		// A target whose benchmarks are all compiled out, such as on another OS, lists none.
		assert!(cases(&[], None).unwrap().is_empty());
	}

	#[test]
	fn a_name_with_a_nul_is_refused() {
		assert!(Meter::new("a\0b", None, false, false).is_err());
	}

	#[test]
	fn a_file_must_be_relative() {
		assert!(relative("benches/a.rs"));
		assert!(relative("rs/net/benches/a.rs"));
		assert!(!relative("/home/me/ws/benches/a.rs"));
		assert!(!relative("C:\\ws\\benches\\a.rs"));
		assert!(!relative("\\\\server\\ws\\a.rs"));
	}

	/// What a sampler did, in order.
	type Log = Rc<RefCell<Vec<&'static str>>>;

	/// An output that logs its drop.
	struct Dropped(Log);

	impl Drop for Dropped {
		fn drop(&mut self) {
			self.0.borrow_mut().push("drop");
		}
	}

	#[test]
	fn a_fresh_input_is_built_for_every_call_before_any_runs() {
		let _serial = serial();
		let log = Log::default();
		let (made, called) = (log.clone(), log.clone());
		let mut sampler = fresh(
			move || made.borrow_mut().push("make"),
			move |()| {
				called.borrow_mut().push("call");
				Dropped(called.clone())
			},
		);
		// An output to drop, so each call's input is built before it, and its output dropped after.
		sampler.time(2);
		assert_eq!(*log.borrow(), ["make", "call", "drop", "make", "call", "drop"]);
		log.borrow_mut().clear();
		sampler.count(&Meter::new("a", None, false, false).unwrap(), 1);
		assert_eq!(*log.borrow(), ["make", "call", "drop"]);

		// With nothing to drop, setup still runs just before each call, since it may reset what
		// the call reads, while clones of an argument are built for the whole sample first.
		for (sampler, order) in [
			(fresh as fn(_, _) -> _, ["make", "call", "make", "call"]),
			(cloned, ["make", "make", "call", "call"]),
		] {
			let log = Log::default();
			let (made, called) = (log.clone(), log.clone());
			let mut sampler = sampler(
				Box::new(move || {
					made.borrow_mut().push("make");
					1u64
				}) as Box<dyn FnMut() -> u64>,
				Box::new(move |n: u64| {
					called.borrow_mut().push("call");
					n
				}) as Box<dyn FnMut(u64) -> u64>,
			);
			sampler.time(2);
			assert_eq!(*log.borrow(), order);
			// A count prepares them in the same order.
			log.borrow_mut().clear();
			sampler.count(&Meter::new("a", None, false, false).unwrap(), 2);
			assert_eq!(*log.borrow(), order);
		}
	}

	#[test]
	fn a_count_over_iterations_runs_them_all_with_stratified_phase_free_picks() {
		let _serial = serial();
		let calls = Rc::new(RefCell::new(0u64));
		let made = calls.clone();
		let mut sampler = fresh(|| 1u64, move |n: u64| *made.borrow_mut() += n);
		let meter = Meter::new("a", None, false, false).unwrap();
		assert_eq!(sampler.count(&meter, 5), 5);
		assert_eq!(*calls.borrow(), 5);
		let kept_calls = Rc::new(RefCell::new(0u64));
		let made = kept_calls.clone();
		let mut sampler = kept(0u64, move |_: &mut u64| *made.borrow_mut() += 1, None, None);
		assert_eq!(sampler.count(&meter, 1024), COUNTED_CALLS);
		assert_eq!(*kept_calls.borrow(), 1024);

		// Stratified jittered picks stay deterministic and avoid locking onto periodic phases.
		let sample = |iterations: u64| -> Vec<u64> {
			let mut pick = __private::Pick::new(iterations);
			(0..iterations).filter(|&i| pick.take(i)).collect()
		};
		let picked = sample(1024);
		assert_eq!(picked.len(), COUNTED_CALLS as usize);
		assert_eq!(picked, sample(1024));
		for period in [2u64, 4, 8, 16] {
			let residues: std::collections::BTreeSet<u64> = picked.iter().map(|&i| i % period).collect();
			assert!(residues.len() > 1, "period {period} locked to {residues:?}");
		}
	}

	#[test]
	fn a_kept_input_takes_its_steps_around_each_call() {
		let _serial = serial();
		let log = Log::default();
		let (before, after, called) = (log.clone(), log.clone(), log.clone());
		let mut sampler = kept(
			0u64,
			move |n: &mut u64| {
				*n += 1;
				called.borrow_mut().push("call");
				Dropped(called.clone())
			},
			step(move |_: &mut u64| before.borrow_mut().push("before")),
			step(move |_: &mut u64| after.borrow_mut().push("after")),
		);
		sampler.time(2);
		let each = ["before", "call", "drop", "after"];
		assert_eq!(*log.borrow(), [each, each].concat());
		log.borrow_mut().clear();
		sampler.count(&Meter::new("a", None, false, false).unwrap(), 1);
		assert_eq!(*log.borrow(), each);
		log.borrow_mut().clear();
		sampler.count(&Meter::new("a", None, false, false).unwrap(), 2);
		assert_eq!(*log.borrow(), [each, each].concat());

		// Without steps, every output still drops before the next call, so a guard it holds never
		// blocks the next.
		let log = Log::default();
		let called = log.clone();
		let mut sampler = kept(
			(),
			move |_: &mut ()| {
				called.borrow_mut().push("call");
				Dropped(called.clone())
			},
			None,
			None,
		);
		sampler.time(2);
		assert_eq!(*log.borrow(), ["call", "drop", "call", "drop"]);
	}

	#[test]
	fn a_benchmark_that_times_itself_reports_its_own_time() {
		let _serial = serial();
		let mut sampler = kept_timed(0u64, |runs: &mut u64, iterations: Iterations| {
			*runs += 1;
			Duration::from_nanos(iterations.into_iter().map(|i| i + 1).sum())
		});
		assert_eq!(sampler.time(3), 6);
		let mut sampler = fresh_timed(
			|| 7u64,
			|seven: u64, iterations: Iterations| Duration::from_nanos(seven * iterations.get()),
		);
		assert_eq!(sampler.time(2), 14);
	}

	#[test]
	fn only_a_benchmark_that_times_itself_says_so() {
		assert!(!nothing().self_timed());
		assert!(kept_timed((), |_: &mut (), _: Iterations| Duration::ZERO).self_timed());
	}

	#[test]
	fn serves_a_sample_for_each_line() {
		let _serial = serial();
		let mut out = Vec::new();
		let sampler = kept_timed((), |_: &mut (), iterations: Iterations| {
			Duration::from_nanos(10 * iterations.get())
		});
		let throughput = format!("\n{THROUGHPUT}bytes 8 a");
		serve("a", sampler, throughput, "1\n4\n".as_bytes(), &mut out, false).unwrap();
		let out = String::from_utf8(out).unwrap();
		// What each call processes comes once, before the first sample.
		let rest = out.strip_prefix("\nswole throughput bytes 8 a\n").unwrap();
		assert!(!rest.contains(THROUGHPUT), "{out}");
		let lines: Vec<&str> = rest
			.lines()
			.filter(|line| !line.is_empty() && !line.starts_with(RECORDED))
			.collect();
		#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
		{
			// What the process used over each sample comes before its line; a benchmark's own timer
			// covers less than the sample, so no wall clock comes with it.
			assert_eq!(lines.len(), 4, "{out}");
			assert_eq!([lines[1], lines[3]], ["swole sample 10", "swole sample 40"]);
			for usage in [lines[0], lines[2]] {
				let fields = usage.strip_prefix(RUSAGE).unwrap();
				#[cfg(windows)]
				let fields = fields.strip_prefix("windows ").unwrap();
				// Minor faults, the fourth of Unix's seven, are `-` where macOS's count fell.
				let fields: Vec<&str> = fields.split(' ').collect();
				for (i, field) in fields.iter().enumerate() {
					assert!(
						field.parse::<u64>().is_ok() || (cfg!(unix) && i == 3 && *field == "-"),
						"{usage}"
					);
				}
				assert_eq!(fields.len(), if cfg!(windows) { 5 } else { 7 }, "{usage}");
			}
			// One clock around the whole sample says over how long.
			let mut out = Vec::new();
			serve(
				"a",
				kept((), |_| (), None, None),
				String::new(),
				"1\n".as_bytes(),
				&mut out,
				false,
			)
			.unwrap();
			let out = String::from_utf8(out).unwrap();
			let lines: Vec<&str> = out
				.lines()
				.filter(|line| !line.is_empty() && !line.starts_with(RECORDED))
				.collect();
			assert_eq!(lines.len(), 3, "{out}");
			assert!(lines[0].starts_with(RUSAGE), "{out}");
			let wall: u64 = lines[1].strip_prefix(WALL).unwrap().parse().unwrap();
			assert!(wall > 0, "{out}");
		}
		#[cfg(not(all(any(unix, windows), target_pointer_width = "64")))]
		assert_eq!(lines, ["swole sample 10", "swole sample 40"]);
		for bad in ["0\n", "x\n", " 1\n"] {
			let err = serve("a", nothing(), String::new(), bad.as_bytes(), Vec::new(), false).unwrap_err();
			assert!(err.contains("cannot sample"), "{bad:?}: {err}");
		}
	}

	static TURNS: Counter = Counter::new("test_turns");

	#[test]
	fn records_what_each_measured_call_or_sample_added() {
		let _serial = serial();
		recorded::forgive();
		let mut sampler = kept(0u64, |_: &mut u64| TURNS.add(3), step(|_: &mut u64| {}), None);
		recorded::reset();
		sampler.count(&Meter::new("a", None, false, false).unwrap(), 1);
		assert!(recorded::values().contains(&("test_turns", 3)));
		// A counter registered before, but added to by no call since, is no later benchmark's.
		recorded::reset();
		nothing().count(&Meter::new("b", None, false, false).unwrap(), 1);
		assert!(!recorded::values().iter().any(|(name, _)| *name == "test_turns"));
		// Counted over every call, measured or not, as a count over iterations runs them.
		recorded::reset();
		sampler.count(&Meter::new("a", None, false, false).unwrap(), 100);
		assert!(recorded::values().contains(&("test_turns", 300)));
		recorded::check().unwrap();

		// A sample's line holds its calls' total, before the sample's own.
		let mut out = Vec::new();
		serve("a", sampler, String::new(), "2\n4\n".as_bytes(), &mut out, false).unwrap();
		let out = String::from_utf8(out).unwrap();
		let recorded: Vec<&str> = out.lines().filter(|line| line.starts_with(RECORDED)).collect();
		assert!(recorded.contains(&"swole recorded 6 test_turns a"), "{out}");
		assert!(recorded.contains(&"swole recorded 12 test_turns a"), "{out}");
		let at = |needle: &str| out.find(needle).unwrap();
		assert!(at("swole recorded 6 ") < at("swole sample "), "{out}");
		// A benchmark that times itself records over its own iterations.
		let sampler = kept_timed((), |_: &mut (), iterations: Iterations| {
			TURNS.add(iterations.get());
			Duration::from_nanos(1)
		});
		let mut out = Vec::new();
		serve("a", sampler, String::new(), "5\n".as_bytes(), &mut out, false).unwrap();
		assert!(
			String::from_utf8(out)
				.unwrap()
				.contains("swole recorded 5 test_turns a")
		);
	}

	#[test]
	fn a_counter_can_overflow_across_calls_in_one_sample() {
		static TOTAL: Counter = Counter::new("test_sample_total");
		let _serial = serial();
		let mut sampler = kept((), |_: &mut ()| TOTAL.add(1 << 63), None, None);
		// Keeping the sampler through calibration must still give each sample its own total.
		for _ in 0..2 {
			time_sample(sampler.as_mut(), 1);
			recorded::check().unwrap();
		}
		let mut out = Vec::new();
		let err = serve("a", sampler, String::new(), "2\n".as_bytes(), &mut out, false);
		recorded::forgive();
		assert_eq!(err.unwrap_err(), "a: the swole::Counter test_sample_total overflowed");
		assert!(out.is_empty(), "a failed sample must emit no count");
	}

	#[test]
	fn an_add_outside_a_measured_call_fails_naming_its_counter() {
		static SETUP: Counter = Counter::new("test_setup");
		static STEP: Counter = Counter::new("test_step");
		static BETWEEN: Counter = Counter::new("test_between");
		static LATE: Counter = Counter::new("test_late");
		let _serial = serial();
		let outside = |name: &str, err: String| {
			assert!(
				err.contains(&format!(
					"swole::Counter {name} was added to while no call was measured"
				)),
				"{err}"
			);
			recorded::forgive();
		};
		recorded::forgive();

		// In setup, which runs just before each call.
		let sampler = fresh(|| SETUP.add(1), |()| ());
		let err = serve("a", sampler, String::new(), "1\n".as_bytes(), Vec::new(), false).unwrap_err();
		outside("test_setup", err);

		// In a step between calls.
		let sampler = kept((), |_: &mut ()| (), step(|_: &mut ()| STEP.add(1)), None);
		let err = serve("a", sampler, String::new(), "1\n".as_bytes(), Vec::new(), false).unwrap_err();
		outside("test_step", err);

		// In the drop of the input a sampler kept, after the last sample.
		static DROPPED: Counter = Counter::new("test_dropped");
		struct Adds;
		impl Drop for Adds {
			fn drop(&mut self) {
				DROPPED.add(1);
			}
		}
		let sampler = kept(Adds, |_: &mut Adds| (), None, None);
		let err = serve("a", sampler, String::new(), "1\n".as_bytes(), Vec::new(), false).unwrap_err();
		outside("test_dropped", err);

		// Between samples, which no call covers.
		let mut sampler = nothing();
		sampler.time(1);
		BETWEEN.add(1);
		sampler.time(1);
		outside("test_between", recorded::check().unwrap_err());

		// From a thread its call started, which adds once the call has returned.
		let (go, wait) = std::sync::mpsc::channel::<()>();
		let worker = Rc::new(RefCell::new(None));
		let spawned = worker.clone();
		let mut sampler = kept(
			Some(wait),
			move |wait: &mut Option<std::sync::mpsc::Receiver<()>>| {
				let wait = wait.take().unwrap();
				*spawned.borrow_mut() = Some(std::thread::spawn(move || {
					wait.recv().unwrap();
					LATE.add(1);
				}));
			},
			None,
			None,
		);
		sampler.count(&Meter::new("a", None, false, false).unwrap(), 1);
		recorded::check().unwrap();
		go.send(()).unwrap();
		worker.borrow_mut().take().unwrap().join().unwrap();
		outside("test_late", recorded::check().unwrap_err());
	}

	#[test]
	fn a_counter_takes_only_a_short_lowercase_name() {
		for bad in ["", "Turns", "worker-turns", "worker turns", "é", &"a".repeat(29)] {
			let name: &'static str = Box::leak(bad.to_owned().into_boxed_str());
			assert!(std::panic::catch_unwind(|| Counter::new(name)).is_err(), "{bad:?}");
		}
		let _ = Counter::new("worker_turns_2");
		let _ = Counter::new("a".repeat(28).leak());
	}

	#[test]
	fn two_counters_of_one_name_fail() {
		static FIRST: Counter = Counter::new("test_twice");
		static SECOND: Counter = Counter::new("test_twice");
		let _serial = serial();
		recorded::forgive();
		let mut sampler = fresh(
			|| (),
			|()| {
				FIRST.add(1);
				SECOND.add(1);
			},
		);
		sampler.count(&Meter::new("a", None, false, false).unwrap(), 1);
		assert_eq!(
			recorded::check().unwrap_err(),
			"two swole::Counters are named test_twice"
		);
		recorded::forgive();
	}
}
