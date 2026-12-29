#![doc = include_str!("../README.md")]

use std::collections::BTreeMap;
use std::io::{BufRead, Write};

/// The optimizer hint swole already applies to benchmark inputs and return values.
///
pub use core::hint::black_box;

/// Registers a free function as a benchmark that [`main`] runs.
///
/// Use `args` to run one case per argument and `setup` to build its input outside the measurement.
/// If the function borrows that input, its return value can borrow from it too, and `before` and
/// `after` can reset it between calls. Each takes a function's name or an inline closure.
/// Use `each = prepare` to give each call a fresh value that can borrow from the setup.
/// A `#[bench(self_timed)]` takes [`Iterations`] last and returns a [`std::time::Duration`].
/// Declare `bytes` or `items` per call to report throughput. If the count depends on the input,
/// return it from setup with [`with_bytes`] or [`with_items`].
///
/// ```
/// use swole::bench;
///
/// fn payload(size: usize) -> Vec<u8> {
///     vec![1; size]
/// }
///
/// #[bench(args = [64, 1024], setup = payload, bytes = |size| size)]
/// fn checksum(data: &[u8]) -> u64 {
///     data.iter().map(|&byte| u64::from(byte)).sum()
/// }
///
/// fn main() {
///     swole::main();
/// }
/// ```
///
pub use swole_macros::bench;

pub use iterations::Iterations;
pub use recorded::{Counter, Peak};
pub use throughput::{WithThroughput, with_bytes, with_items};

mod iterations;
mod recorded;
mod throughput;

/// The variable naming the one benchmark a run counts or times, which swole sets on each job.
const ONLY: &str = "SWOLE_BENCH";

/// The variable that, set to `1`, times the benchmark `SWOLE_BENCH` names, a sample for each
/// iteration count a line of stdin holds.
const TIME: &str = "SWOLE_TIME";

/// The variable that, set to `1`, has the harness print the name of each benchmark, as a run
/// does after one, without setting any up or calling it.
const LIST: &str = "SWOLE_LIST";

/// The variable holding the wire protocol the runner speaks, which a run it drives must share.
const PROTOCOL_VAR: &str = "SWOLE_PROTOCOL";

/// The version of the environment, stdout and client requests shared with swole's runner,
/// raised only when a change to it breaks a release of either: the runner's own copy must equal it.
const PROTOCOL: u32 = 3;

/// What a listing prints first, before the harness's [`PROTOCOL`], which the runner requires to
/// equal its own.
const LISTED_PROTOCOL: &str = "swole protocol ";

/// What a run prints after each benchmark, before its name, which swole lists them by.
const RAN: &str = "swole ran ";

/// What a run prints before `swole ran` for a benchmark that declares what each call processes,
/// before `bytes` or `items`, how many, and its name.
const THROUGHPUT: &str = "swole throughput ";

/// Marks a self-timed benchmark in an untimed count. Timed runs declare the own window.
const OWN_TIMER: &str = "swole timer own ";

/// What a timed run prints, alone on a line, before each sample's nanoseconds.
const SAMPLE: &str = "swole sample ";

/// The variable that, set to `1` beside `SWOLE_TIME`, has the harness start every perf event
/// swole opened on the process as its clock starts and stop them as it stops, so a profile samples
/// what the time holds alone.
const PROFILE: &str = "SWOLE_PROFILE";

/// What a timed run prints before its first sample, with what its clock brackets: `sample`, a
/// sample's calls at once, `call <reasons>`, each call alone with the comma-separated reasons it
/// runs per-call (`setup`, `before`, `after`, `input_drop`, `output_drop`, `input_clone`, `each`), or `own`,
/// each run of a benchmark that times itself. Every window but `own` starts any profile events inside the
/// harness's clock and stops them there, so what they record lies within its time.
const WINDOW: &str = "swole window ";

/// What a run prints before a [`Counter`]'s aggregation, unit, value, name and benchmark name,
/// once per counter touched in a measured call or sample.
const RECORDED: &str = "swole recorded ";

/// How many perf counters swole opened for `SWOLE_BENCH`, which the harness starts and stops
/// around one sample of `SWOLE_ITERATIONS` calls and reads with `read()`.
const COUNTERS: &str = "SWOLE_COUNTERS";

/// The variable that, set to `1` beside `SWOLE_COUNTERS`, says every thread of the process
/// inherits the counters swole opened: a threaded benchmark's.
const INHERIT: &str = "SWOLE_INHERIT";

/// How many calls the counted sample takes, which `SWOLE_COUNTERS` requires: warmed up as `bench`
/// times it first. For a benchmark that times itself, the iteration count of its one counted call.
const ITERATIONS: &str = "SWOLE_ITERATIONS";

/// What a count with perf counters prints before each counter's value, in the order swole opened
/// them, and the benchmark's name.
#[cfg(target_os = "linux")]
const COUNTED: &str = "swole counted ";

/// What a timed run prints before what the process used over each sample's calls, from
/// `getrusage` on Unix or Windows process accounting.
const RUSAGE: &str = "swole rusage ";

/// What a timed run prints before the nanoseconds of wall clock its `swole rusage` line covers.
#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
const WALL: &str = "swole wall ";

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
#[cfg(unix)]
const RETAINED: &str = "swole retained ";

/// What a count of heap allocations prints, beside [`ALLOCS`], before the bytes allocated less
/// every byte freed from just before the case's setup to just before its counted call, and the
/// benchmark's name.
#[cfg(unix)]
const SETUP: &str = "swole setup ";

#[cfg(target_os = "linux")]
mod perf;

#[cfg(all(unix, target_pointer_width = "64"))]
mod rusage;
#[cfg(windows)]
mod windows;
#[cfg(all(windows, target_pointer_width = "64"))]
use windows as rusage;

#[cfg(unix)]
mod heap;

#[cfg(target_os = "macos")]
mod macos;

/// Runs the benchmarks registered with [`#[bench]`](bench).
///
/// Set `harness = false` for the `[[bench]]` target in `Cargo.toml` and call this from
/// its `main`. Use `cargo bench` to check each case once, `swole sim` to count instructions,
/// or `swole bench` to measure native time.
///
/// ```
/// #[swole::bench(args = [1, 300])]
/// fn encode(n: u64) -> [u8; 8] {
///     n.to_le_bytes()
/// }
///
/// fn main() {
///     swole::main();
/// }
/// ```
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
					"unknown argument {arg}: a benchmark target takes none. Select benchmarks with swole's --filter or --benchmarks"
				));
			}
		}
	}
	// A runner drives a run with `SWOLE_LIST` or `SWOLE_BENCH`, which every release of it sets;
	// `cargo bench` sets neither, and runs the harness alone.
	if std::env::var_os(LIST).is_some() || std::env::var_os(ONLY).is_some() {
		same_protocol(std::env::var_os(PROTOCOL_VAR))?;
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
			writeln!(out, "{LISTED_PROTOCOL}{PROTOCOL}").map_err(|e| format!("cannot write to stdout: {e}"))?;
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
		let (throughput, sampler) = case.prepare().build(&name)?;
		let mut first = String::new();
		if let Some(__private::Throughput { unit, amount }) = throughput {
			first.push_str(&format!("\n{THROUGHPUT}{unit} {amount} {name}"));
		}
		first.push_str(&format!("\n{WINDOW}{}", sampler.window()));
		return serve(&name, sampler, first, std::io::stdin().lock(), std::io::stdout(), true);
	}
	let counters = number(COUNTERS)?;
	let every_thread = match std::env::var_os(INHERIT) {
		None => false,
		Some(value) if value == "1" => true,
		Some(value) => return Err(format!("{INHERIT} is {}, not 1", value.to_string_lossy())),
	};
	let iterations = number(ITERATIONS)?;
	if counters.is_some() && !watched {
		return Err(format!("{COUNTERS} counts one benchmark, which {ONLY} names"));
	}
	if counters.is_some() != iterations.is_some() {
		return Err(format!(
			"{COUNTERS} counts one sample of {ITERATIONS} calls, so each needs the other"
		));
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
	if let (Some(counters), Some(iterations)) = (counters, iterations) {
		let counters = open(counters, every_thread)?;
		let (name, case) = cases.pop_first().expect("one case is left");
		return count(&name, case, counters, iterations, quiet);
	}
	for (name, case) in cases {
		let mut meter = __private::Meter::new(&name, watched)?;
		if reaches == Some(true) {
			meter.heap = heap;
		}
		let entry = case.entry;
		let prepared = case.prepare();
		meter.open_setup();
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		valgrind::request(valgrind::SWOLE_SETUP, 0);
		let (throughput, mut sampler, built) = prepared.build_with_size(&name)?;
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
			time_sample(&name, sampler.as_mut(), 1)?;
		}
		recorded::reset();
		sampler.count(&meter, entry).map_err(|err| format!("{name}: {err}"))?;
		let values = recorded::values();
		let self_timed = sampler.self_timed();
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
		if watch.threaded == Some(true) {
			record(format_args!("{THREADED}{name}"))?;
		}
		// A count spans the whole call, not only what the benchmark's own clock times.
		if watched && self_timed {
			record(format_args!("{OWN_TIMER}{name}"))?;
		}
		if reaches == Some(false) {
			record(format_args!("{ALLOCS}bypassed {name}"))?;
		}
		// Elsewhere no allocation interposer counts, so its counts are uninhabited.
		#[cfg(not(unix))]
		if let Some(never) = watch.allocs {
			match never {}
		}
		#[cfg(unix)]
		if let Some(allocs) = watch.allocs {
			record(format_args!(
				"{ALLOCS}{} {} {} {name}",
				allocs.count, allocs.bytes, allocs.peak
			))?;
			record(format_args!("{RETAINED}{} {name}", allocs.retained))?;
			record(format_args!("{SETUP}{} {name}", allocs.setup))?;
		}
		for reading in values {
			record(format_args!("{RECORDED}{reading} {name}"))?;
		}
		// The runner needs the divisor even with `--quiet`.
		if let Some(__private::Throughput { unit, amount }) = throughput {
			record(format_args!("{THROUGHPUT}{unit} {amount} {name}"))?;
		}
		if !quiet {
			record(format_args!("{RAN}{name}"))?;
		}
	}
	// An add after the last case, such as from a thread that outlived its call.
	recorded::check()
}

/// Fails unless `runner`, the protocol the runner passed in `SWOLE_PROTOCOL`, is this harness's own.
fn same_protocol(runner: Option<std::ffi::OsString>) -> Result<(), String> {
	let version = env!("CARGO_PKG_VERSION");
	let upgrade_runner =
		format!("install a runner that speaks it with `cargo install --locked cargo-swole --version {version}`");
	let runner = match runner {
		None => {
			return Err(format!(
				"this benchmark target was built with swole's harness {version}, which speaks protocol {PROTOCOL}, but \
				 the swole running it predates protocol versioning and sets no {PROTOCOL_VAR}: {upgrade_runner}"
			));
		}
		Some(runner) => runner,
	};
	let fix = match runner.to_str().and_then(|runner| runner.parse::<u32>().ok()) {
		Some(runner) if runner == PROTOCOL => return Ok(()),
		Some(runner) if runner > PROTOCOL => {
			"update the harness with `cargo update -p swole`, raising the workspace's \
			 `swole` requirement if it holds it back"
				.to_owned()
		}
		_ => upgrade_runner,
	};
	Err(format!(
		"this benchmark target was built with swole's harness {version}, which speaks protocol {PROTOCOL}, but the \
		 swole running it speaks protocol {}: {fix}. For Git builds, use one revision for both",
		runner.to_string_lossy()
	))
}

/// Opens the harness's readers for the `count` counters swole passed.
#[cfg(target_os = "linux")]
fn open(count: u64, every_thread: bool) -> Result<Counters, String> {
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
	let count = usize::try_from(count).map_err(|_| format!("{COUNTERS} is {count}, more than this host holds"))?;
	Counters::inherited(count, every_thread)
}

/// Counts the case `name` with `counters` as `bench` times it: warmed up, uncounted, by one call
/// that waits out its setup and batches doubled from one up to `iterations`, then one sample of
/// `iterations` calls whose timed parts start and stop the counters, as a profile's do, so calls
/// timed at once count at once. Counters of the calling thread alone missed another thread's work,
/// so beside one the count says only that it ran, which has swole count every thread instead.
#[cfg(target_os = "linux")]
fn count(name: &str, case: __private::Case, counters: Counters, iterations: u64, quiet: bool) -> Result<(), String> {
	use std::sync::atomic::Ordering::Relaxed;
	let (throughput, mut sampler) = case.prepare().build(name)?;
	time_sample(name, sampler.as_mut(), 1)?;
	let mut batch = 1;
	loop {
		time_sample(name, sampler.as_mut(), batch)?;
		if batch >= iterations {
			break;
		}
		batch *= 2;
	}
	let before = Activity::now()?;
	__private::PROFILING.store(true, Relaxed);
	let result = time_sample(name, sampler.as_mut(), iterations);
	__private::PROFILING.store(false, Relaxed);
	result?;
	let threaded = Activity::now()?.ran_since(&before);
	let self_timed = sampler.self_timed();
	drop(sampler);
	recorded::check().map_err(|err| format!("{name}: {err}"))?;
	// On a fresh line, as a benchmark's own output may not have ended one, and in one write, so a
	// thread the benchmark left printing cannot write between the records.
	let mut records = String::new();
	if let Some(libc) = libc()? {
		records.push_str(&format!("\n{LIBC}{libc}"));
	}
	if threaded {
		records.push_str(&format!("\n{THREADED}{name}"));
	}
	// A count spans the whole call, not only what the benchmark's own clock times.
	if self_timed {
		records.push_str(&format!("\n{OWN_TIMER}{name}"));
	}
	if counters.every_thread() || !threaded {
		let values: Vec<String> = counters.read()?.iter().map(u64::to_string).collect();
		records.push_str(&format!("\n{COUNTED}{} {name}", values.join(" ")));
	}
	if let Some(__private::Throughput { unit, amount }) = throughput {
		records.push_str(&format!("\n{THROUGHPUT}{unit} {amount} {name}"));
	}
	if !quiet {
		records.push_str(&format!("\n{RAN}{name}"));
	}
	let mut out = std::io::stdout().lock();
	writeln!(out, "{records}")
		.and_then(|()| out.flush())
		.map_err(|e| format!("cannot write to stdout: {e}"))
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
#[cfg(unix)]
fn hooks() -> Result<Hooks, String> {
	Hooks::find()
}

/// Elsewhere swole preloads no interposer.
#[cfg(not(unix))]
fn hooks() -> Result<Hooks, String> {
	Err(format!("{HEAP}: swole's allocation interposer is Unix's"))
}

#[cfg(unix)]
use heap::Hooks;

/// Elsewhere there is no interposer to count with.
#[cfg(not(unix))]
#[derive(Clone, Copy)]
enum Hooks {}

#[cfg(not(unix))]
impl Hooks {
	fn reaches(&self) -> bool {
		match *self {}
	}
}

/// Elsewhere swole opens none.
#[cfg(not(target_os = "linux"))]
fn open(_: u64, _: bool) -> Result<Counters, String> {
	Err(format!("{COUNTERS}: perf counters are Linux's"))
}

/// Elsewhere there are no counters to count with.
#[cfg(not(target_os = "linux"))]
fn count(_: &str, _: __private::Case, counters: Counters, _: u64, _: bool) -> Result<(), String> {
	match counters {}
}

#[cfg(target_os = "linux")]
use perf::Counters;

/// How many threads swole's preload, on macOS its interposer, saw the process start, when it loaded: a thread a case starts and joins within its call is gone before the case's end can list
/// it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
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
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn started() -> Option<u64> {
	None
}

/// Whether the guest runs in SwoleSim, which tells the runner itself whether another guest thread
/// ran beside a measured call.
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
		// SwoleSim's dumps say whether another guest thread ran, and `/proc/self/task` lists the
		// translator's host threads, not the guest's.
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
struct Activity {
	live: bool,
	started: Option<u64>,
}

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

/// The mapped libc identity of this benchmark process on Linux.
fn libc() -> Result<Option<String>, String> {
	#[cfg(target_os = "linux")]
	return perf::libc().map(Some);
	#[cfg(not(target_os = "linux"))]
	Ok(None)
}

/// Elsewhere swole opens no perf counters.
#[cfg(not(target_os = "linux"))]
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
fn time_sample(name: &str, sampler: &mut dyn __private::Sampler, iterations: u64) -> Result<u64, String> {
	recorded::reset();
	sampler.time(iterations).map_err(|err| format!("{name}: {err}"))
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
		let nanos = time_sample(name, sampler.as_mut(), iterations)?;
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
			if sampler.window() == __private::Window::Sample {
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
			.map(|reading| format!("\n{RECORDED}{reading} {name}"))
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
		for mut case in (bench.cases)() {
			// Free the display string here, before the setup allocation window opens.
			let name = match case.arg.take() {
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

	// Method lookup on &&Output selects the Future impl first, then the
	// fallback on &Output. Only the latter passes require_not_future.
	pub struct Output<T>(core::marker::PhantomData<fn() -> T>);
	pub fn output<T>(_: T) -> Output<T> {
		Output(core::marker::PhantomData)
	}
	pub struct IsFuture;
	pub struct NotFuture;
	pub trait CheckFuture {
		fn check_future(&self) -> IsFuture;
	}
	impl<F: core::future::Future> CheckFuture for &Output<F> {
		fn check_future(&self) -> IsFuture {
			IsFuture
		}
	}
	pub trait CheckNotFuture {
		fn check_future(&self) -> NotFuture;
	}
	impl<T> CheckNotFuture for Output<T> {
		fn check_future(&self) -> NotFuture {
			NotFuture
		}
	}
	#[diagnostic::on_unimplemented(
		message = "a `#[swole::bench]` function cannot return an unpolled `Future`",
		note = "drive async work with `tokio::runtime::Builder::new_current_thread()` and `rt.block_on(...)`"
	)]
	pub trait AllowedOutput {}
	impl AllowedOutput for NotFuture {}
	pub fn require_not_future<T: AllowedOutput>(_: T) {}

	use crate::Iterations;
	pub use crate::throughput::{
		Amount, ByArg, CheckHasThroughput, CheckPlainSetup, Declaration, IntoInput, Throughput, bytes, items,
		require_plain_setup, setup,
	};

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

	/// One case of a benchmark, ready to set up.
	pub struct Case {
		/// The benchmark's own entry address, before the call goes through `black_box`.
		pub(crate) entry: usize,
		/// Its argument, shown, when the benchmark declares args.
		pub(crate) arg: Option<String>,
		pub(crate) build: Box<dyn FnOnce() -> Prepared>,
	}

	/// A selected case evaluates its attribute before opening the setup allocation window.
	pub struct Prepared {
		declared: Option<Declaration>,
		build: Box<dyn FnOnce() -> Built>,
	}

	/// Builds a selected case's setup and sampler after its attribute throughput was evaluated.
	pub struct Built {
		pub derived: Option<Declaration>,
		pub sampler: Box<dyn Sampler>,
	}

	type PreparedResult = Result<(Option<Throughput>, Box<dyn Sampler>), String>;
	type PreparedSizeResult = Result<(Option<Throughput>, Box<dyn Sampler>, i64), String>;

	impl Case {
		pub(crate) fn prepare(self) -> Prepared {
			(self.build)()
		}
	}

	impl Prepared {
		pub(crate) fn build(self, name: &str) -> PreparedResult {
			self.build_with_size(name)
				.map(|(throughput, sampler, _)| (throughput, sampler))
		}

		pub(crate) fn build_with_size(self, name: &str) -> PreparedSizeResult {
			let built = std::mem::size_of_val(&*self.build) as i64;
			let Built { derived, sampler } = (self.build)();
			let throughput = self
				.declared
				.or(derived)
				.transpose()
				.map_err(|err| format!("{name}: {err}"))?;
			Ok((throughput, sampler, built))
		}
	}

	pub fn prepared(declared: Option<Declaration>, build: impl FnOnce() -> Built + 'static) -> Prepared {
		Prepared {
			declared,
			build: Box::new(build),
		}
	}

	/// Calls `f` with `arg`, which gives a closure such as `|s| s.len()` its parameter's type, as
	/// calling the closure directly would not.
	pub fn apply<A, T>(arg: A, f: impl FnOnce(A) -> T) -> T {
		f(arg)
	}

	/// Returns `f`, its parameter typed as `_arg` is, to call more than once.
	pub fn typed<A, T, F: FnMut(A) -> T>(_arg: &A, f: F) -> F {
		f
	}

	/// Whether what `call` returns needs dropping, without calling it. It names no lifetime, so
	/// the output may borrow from the input, which [`Kept`] cannot say of a type of its own.
	pub fn output_drop<A, O>(_call: impl FnOnce(A) -> O) -> bool {
		std::mem::needs_drop::<O>()
	}

	/// Keeps the optimizer from discarding an output with nothing to drop.
	#[inline(always)]
	pub fn discard<O>(output: O) {
		black_box(output);
	}

	inventory::collect!(Bench);

	impl Bench {
		/// Its name before any argument: the file, the module path within the crate, then
		/// the function.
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

	/// Why a benchmark's wall-clock timing brackets each call alone instead of a whole sample.
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	pub struct CallReasons(u8);

	impl CallReasons {
		pub const EMPTY: Self = Self(0);
		pub const SETUP: Self = Self(1 << 0);
		pub const BEFORE: Self = Self(1 << 1);
		pub const AFTER: Self = Self(1 << 2);
		pub const INPUT_DROP: Self = Self(1 << 3);
		pub const OUTPUT_DROP: Self = Self(1 << 4);
		pub const INPUT_CLONE: Self = Self(1 << 5);
		pub const EACH: Self = Self(1 << 6);

		const ALL: [(Self, &'static str); 7] = [
			(Self::SETUP, "setup"),
			(Self::BEFORE, "before"),
			(Self::AFTER, "after"),
			(Self::INPUT_DROP, "input_drop"),
			(Self::OUTPUT_DROP, "output_drop"),
			(Self::INPUT_CLONE, "input_clone"),
			(Self::EACH, "each"),
		];

		pub const fn is_empty(self) -> bool {
			self.0 == 0
		}

		pub const fn with(self, other: Self, enabled: bool) -> Self {
			if enabled { Self(self.0 | other.0) } else { self }
		}
	}

	impl Display for CallReasons {
		fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
			let mut first = true;
			for (bit, name) in Self::ALL {
				if self.0 & bit.0 != 0 {
					if !first {
						f.write_str(",")?;
					}
					f.write_str(name)?;
					first = false;
				}
			}
			Ok(())
		}
	}

	/// What a timed sampler's clock brackets: a whole `sample`, each `call` with why, or its `own`
	/// timer.
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	pub enum Window {
		Sample,
		Call(CallReasons),
		Own,
	}

	impl Display for Window {
		fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
			match self {
				Self::Sample => f.write_str("sample"),
				Self::Call(reasons) => write!(f, "call {reasons}"),
				Self::Own => f.write_str("own"),
			}
		}
	}

	/// A case set up, which runs its benchmark once counted or many times timed.
	pub trait Sampler {
		/// Calls the benchmark at `entry` once between the meter's requests.
		fn count(&mut self, meter: &Meter, entry: usize) -> Result<(), String>;
		/// Calls the benchmark `iterations` times, returning the nanoseconds its timed part took.
		fn time(&mut self, iterations: u64) -> Result<u64, String>;
		/// Whether the benchmark returns its own time, rather than its calls' wall clock.
		fn self_timed(&self) -> bool {
			self.window() == Window::Own
		}
		/// What its clock brackets: `sample`, `call` with why, or `own`.
		fn window(&self) -> Window;
	}

	/// Asks SwoleSim to count one function call and dump it under the case's name.
	/// Natively each request is an instruction sequence that does nothing.
	pub struct Meter {
		name: CString,
		/// Allocate the counted call's tally before opening the setup heap window.
		ran: std::sync::Arc<std::sync::atomic::AtomicU64>,
		/// The allocation interposer, when the meter has it count over each call.
		pub(crate) heap: Option<crate::Hooks>,
		/// The heap's net change from the case's setup to its first counted call, when the
		/// interposer counts.
		#[cfg(unix)]
		setup: std::cell::Cell<Option<i64>>,
		/// The threads the process had started as the case's setup began, when the interposer
		/// counts it.
		#[cfg(unix)]
		setup_started: std::cell::Cell<Option<u64>>,
		/// The bytes of the box the harness holds the case's sampler in, which the setup's
		/// window counts and [`Meter::start_fn`] takes back out.
		pub(crate) boxed: std::cell::Cell<i64>,
		/// What the case's calls used and whether other threads ran, when swole runs it.
		watch: Option<RefCell<Watching>>,
	}

	/// What a meter saw over a case's calls.
	pub(crate) struct Watched {
		/// Whether the process had another thread during them, when swole runs it.
		pub threaded: Option<bool>,
		/// What the allocation interposer counted, when it counts.
		#[cfg(unix)]
		pub allocs: Option<crate::heap::Counted>,
		#[cfg(not(unix))]
		pub allocs: Option<std::convert::Infallible>,
	}

	/// What a meter has seen so far.
	struct Watching {
		threaded: bool,
		/// Whether `/proc/self/task` has been scanned at least once.
		checked: bool,
		/// Last observed `swole_threads_started()` count, so `/proc/self/task` is rescanned only
		/// when a new thread was created or when no preload is loaded.
		last_started: Option<u64>,
		/// How many threads the preload saw start before the current call.
		started: Option<u64>,
		/// Why a call could not be watched.
		error: Option<String>,
	}

	impl Meter {
		/// A meter of the case `name`, which when `watched` sees whether other threads ran.
		pub(crate) fn new(name: &str, watched: bool) -> Result<Self, String> {
			let name = CString::new(name).map_err(|_| format!("{name:?} holds a NUL"))?;
			let watch = watched.then(|| {
				RefCell::new(Watching {
					threaded: false,
					checked: false,
					last_started: None,
					started: None,
					error: None,
				})
			});
			Ok(Self {
				name,
				ran: Default::default(),
				heap: None,
				#[cfg(unix)]
				setup: std::cell::Cell::new(None),
				#[cfg(unix)]
				setup_started: std::cell::Cell::new(None),
				boxed: std::cell::Cell::new(0),
				watch,
			})
		}

		/// Starts counting the heap the case holds as its counted call starts, what its setup,
		/// steps, and uncounted call leave, when the interposer counts: every thread's, so another
		/// one there already, or started before the call, makes it a sample.
		pub(crate) fn open_setup(&self) {
			#[cfg(unix)]
			if let Some(heap) = &self.heap {
				if let Some(watch) = &self.watch {
					watch.borrow_mut().look();
				}
				self.setup_started.set(crate::started());
				heap.start();
			}
		}

		/// Arms SwoleSim for the next indirect call to the benchmark.
		#[inline(always)]
		fn start_fn(&self, entry: usize) {
			crate::recorded::open();
			if let Some(watch) = &self.watch {
				let mut watch = watch.borrow_mut();
				watch.before();
			}
			crate::valgrind::request(crate::valgrind::SWOLE_BENCH_FN, entry);
			// Last, so nothing the meter does itself, such as listing the process's threads,
			// counts as the call's.
			#[cfg(unix)]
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
			#[cfg(unix)]
			if let Some(heap) = &self.heap {
				heap.stop();
			}
			crate::valgrind::request(crate::valgrind::DUMP_STATS_AT, self.name.as_ptr() as usize);
			if let Some(watch) = &self.watch {
				let mut watch = watch.borrow_mut();
				watch.after();
			}
			crate::recorded::close();
		}

		/// What the meter saw over every call, once they have run.
		pub(crate) fn finish(self) -> Result<Watched, String> {
			let Some(watch) = self.watch else {
				return Ok(Watched {
					threaded: None,
					allocs: None,
				});
			};
			let mut watch = watch.into_inner();
			watch.look();
			if let Some(err) = watch.error {
				return Err(err);
			}
			#[cfg(unix)]
			let allocs = self
				.heap
				.map(|heap| {
					let setup = self.setup.get().ok_or("counted no call of the case")?;
					Ok::<_, &str>(heap.read(setup))
				})
				.transpose()?;
			#[cfg(not(unix))]
			let allocs = self.heap.map(|heap| match heap {});
			Ok(Watched {
				threaded: Some(watch.threaded),
				allocs,
			})
		}
	}

	impl Watching {
		/// Checks `/proc/self/task` once initially, and again only when no preload is active or
		/// when `swole_threads_started()` changed since the last scan.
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

		/// Before a counted call: whether another thread is there already.
		fn before(&mut self) {
			self.started = self.check_threads();
		}

		/// After a counted call: whether another thread is there, or was started and is gone.
		fn after(&mut self) {
			if self.check_threads() != self.started {
				self.threaded = true;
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

	/// A self-timed count still brackets the whole call. Verify only after stopping the meter.
	fn count_own(meter: &Meter, entry: usize, call: impl FnOnce(Iterations) -> Duration) -> Result<(), String> {
		let elapsed = Iterations::verify(&meter.ran, 1, |iterations| {
			meter.start_fn(entry);
			let elapsed = black_box(call(iterations));
			meter.stop();
			elapsed
		})?;
		// SwoleSim advances on every clock read. A native count or warm-up may finish
		// within one tick. The runner rejects zero in every sample it keeps.
		if elapsed.is_zero() && crate::swolesim() {
			return Err("a self-timed benchmark returned Duration::ZERO".to_owned());
		}
		Ok(())
	}

	/// A profile's events run around the benchmark, since they cannot start with its clock.
	fn own(iterations: u64, call: impl FnOnce(Iterations) -> Duration) -> Result<u64, String> {
		Iterations::verify(&Default::default(), iterations, |iterations| {
			crate::recorded::open();
			profile(true);
			let elapsed = call(iterations);
			profile(false);
			crate::recorded::close();
			elapsed
		})
		.map(nanos)
	}

	/// The nanoseconds in `elapsed`, as a sample reports them.
	fn nanos(elapsed: Duration) -> u64 {
		u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX)
	}

	/// What brackets one call. The call's output may borrow from its input, so it never leaves
	/// [`Measure::run`], which drops it once the bracket has closed.
	#[derive(Clone, Copy)]
	pub enum Measure<'a> {
		/// The meter's requests, which count the call to the benchmark at this entry address.
		Count(&'a Meter, usize),
		/// The clock.
		Time,
		/// The clock and a profile's events.
		Profile,
	}

	impl Measure<'_> {
		/// Runs `call` once, returning the time it took, or none when it is counted instead.
		#[inline(always)]
		pub fn run<O>(self, call: impl FnOnce() -> O) -> Duration {
			match self {
				Self::Count(meter, entry) => {
					meter.start_fn(entry);
					let output = black_box(call());
					meter.stop();
					drop(output);
					Duration::ZERO
				}
				Self::Time => timed_call::<false, _>(call),
				Self::Profile => timed_call::<true, _>(call),
			}
		}
	}

	/// Times one call, dropping its output once the clock has stopped.
	#[inline(always)]
	fn timed_call<const PROFILED: bool, O>(call: impl FnOnce() -> O) -> Duration {
		let start = clock::<PROFILED>();
		let output = black_box(call());
		let elapsed = since::<PROFILED>(start);
		drop(output);
		elapsed
	}

	/// One monomorphized closure over both prepare and call. A separate FnMut for prepare
	/// could not return a different borrow of the input on each invocation.
	pub fn per_call<I: 'static>(input: I, call: impl FnMut(&mut I, Measure) -> Duration + 'static) -> Box<dyn Sampler> {
		struct Each<I, F> {
			input: I,
			call: F,
		}

		impl<I, F: FnMut(&mut I, Measure) -> Duration> Sampler for Each<I, F> {
			fn count(&mut self, meter: &Meter, entry: usize) -> Result<(), String> {
				(self.call)(&mut self.input, Measure::Count(meter, entry));
				Ok(())
			}

			fn time(&mut self, iterations: u64) -> Result<u64, String> {
				let measure = if profiling() { Measure::Profile } else { Measure::Time };
				let mut total = Duration::ZERO;
				for _ in 0..iterations {
					total += (self.call)(&mut self.input, measure);
				}
				Ok(nanos(total))
			}

			fn window(&self) -> Window {
				Window::Call(CallReasons::EACH)
			}
		}

		Box::new(Each { input, call })
	}

	/// A call with no setup or cloning between iterations.
	trait Repeat {
		type Output;
		/// Fetch the input before counting or timing. The macro obscures the
		/// argument and function pointer inside each call.
		fn calls(&mut self) -> impl FnMut() -> Self::Output;

		fn timed<const PROFILED: bool>(&mut self, iterations: u64) -> u64 {
			let mut call = self.calls();
			if !std::mem::needs_drop::<Self::Output>() {
				let start = clock::<PROFILED>();
				for _ in 0..iterations {
					black_box(call());
				}
				return nanos(since::<PROFILED>(start));
			}
			let mut total = Duration::ZERO;
			for _ in 0..iterations {
				total += timed_call::<PROFILED, _>(&mut call);
			}
			nanos(total)
		}
	}

	impl<T: Repeat> Sampler for T {
		fn count(&mut self, meter: &Meter, entry: usize) -> Result<(), String> {
			Measure::Count(meter, entry).run(self.calls());
			Ok(())
		}

		fn window(&self) -> Window {
			if std::mem::needs_drop::<T::Output>() {
				Window::Call(CallReasons::OUTPUT_DROP)
			} else {
				Window::Sample
			}
		}

		fn time(&mut self, iterations: u64) -> Result<u64, String> {
			Ok(if profiling() {
				self.timed::<true>(iterations)
			} else {
				self.timed::<false>(iterations)
			})
		}
	}

	struct Plain<F> {
		call: F,
	}

	impl<O, F: FnMut() -> O> Repeat for Plain<F> {
		type Output = O;

		fn calls(&mut self) -> impl FnMut() -> O {
			// Calling through &mut F can leave an extra FnMut shim in every iteration.
			move || (self.call)()
		}
	}

	struct Copied<I: Copy, F> {
		input: I,
		call: F,
	}

	impl<I: Copy, O, F: FnMut(I) -> O> Repeat for Copied<I, F> {
		type Output = O;

		fn calls(&mut self) -> impl FnMut() -> O {
			let input = self.input;
			move || (self.call)(input)
		}
	}

	/// Each call needs setup or a clone before the count or the clock starts.
	struct Fresh<M, F> {
		make: M,
		call: F,
		reason: CallReasons,
	}

	impl<I, O, M: FnMut() -> Result<I, String>, F: FnMut(I) -> O> Sampler for Fresh<M, F> {
		fn count(&mut self, meter: &Meter, entry: usize) -> Result<(), String> {
			let input = (self.make)()?;
			Measure::Count(meter, entry).run(|| (self.call)(input));
			Ok(())
		}

		fn window(&self) -> Window {
			Window::Call(
				self.reason
					.with(CallReasons::INPUT_DROP, std::mem::needs_drop::<I>())
					.with(CallReasons::OUTPUT_DROP, std::mem::needs_drop::<O>()),
			)
		}

		fn time(&mut self, iterations: u64) -> Result<u64, String> {
			if profiling() {
				self.timed::<true>(iterations)
			} else {
				self.timed::<false>(iterations)
			}
		}
	}

	impl<I, O, M: FnMut() -> Result<I, String>, F: FnMut(I) -> O> Fresh<M, F> {
		/// Times `iterations` calls, starting and stopping a profile's events when `PROFILED`.
		fn timed<const PROFILED: bool>(&mut self, iterations: u64) -> Result<u64, String> {
			// A clock around each call, so each setup runs just before its call, and no call's
			// input or output, such as a large fixture or a lock's guard, is still held when the
			// next runs.
			let mut total = Duration::ZERO;
			for _ in 0..iterations {
				let input = (self.make)()?;
				total += timed_call::<PROFILED, _>(|| (self.call)(input));
			}
			Ok(nanos(total))
		}
	}

	/// A benchmark that borrows one input, built once, across every call, with steps on it
	/// before and after each call that neither the count nor the clock sees.
	struct Kept<I, F, M> {
		input: I,
		/// Whether an output needs dropping, which only the benchmark's own signature tells.
		output_drop: bool,
		/// Calls the benchmark and discards its output, for a loop under one clock.
		call: F,
		/// Calls the benchmark within the bracket it is given, a closure apart from `call` so that
		/// loop never branches on a bracket.
		measured: M,
		before: Option<Step<I>>,
		after: Option<Step<I>>,
	}

	/// A step on a kept input between calls.
	type Step<I> = Box<dyn FnMut(&mut I)>;

	impl<I, F: FnMut(&mut I), M: FnMut(&mut I, Measure) -> Duration> Sampler for Kept<I, F, M> {
		fn count(&mut self, meter: &Meter, entry: usize) -> Result<(), String> {
			self.once(Measure::Count(meter, entry));
			Ok(())
		}

		fn window(&self) -> Window {
			let reasons = CallReasons::EMPTY
				.with(CallReasons::BEFORE, self.before.is_some())
				.with(CallReasons::AFTER, self.after.is_some())
				.with(CallReasons::OUTPUT_DROP, self.output_drop);
			if reasons.is_empty() {
				Window::Sample
			} else {
				Window::Call(reasons)
			}
		}

		fn time(&mut self, iterations: u64) -> Result<u64, String> {
			Ok(if profiling() {
				self.timed::<true>(iterations)
			} else {
				self.timed::<false>(iterations)
			})
		}
	}

	impl<I, F: FnMut(&mut I), M: FnMut(&mut I, Measure) -> Duration> Kept<I, F, M> {
		/// Runs one call within `measure`, between its steps.
		#[inline(always)]
		fn once(&mut self, measure: Measure) -> Duration {
			if let Some(before) = &mut self.before {
				before(&mut self.input);
			}
			let elapsed = (self.measured)(&mut self.input, measure);
			if let Some(after) = &mut self.after {
				after(&mut self.input);
			}
			elapsed
		}

		/// Times `iterations` calls, starting and stopping a profile's events when `PROFILED`.
		fn timed<const PROFILED: bool>(&mut self, iterations: u64) -> u64 {
			if self.window() == Window::Sample {
				// No step and nothing to drop, so one clock around every call.
				let start = clock::<PROFILED>();
				for _ in 0..iterations {
					(self.call)(&mut self.input);
				}
				return nanos(since::<PROFILED>(start));
			}
			// A step or a drop between calls, so a clock around each call: no output, such as a
			// lock's guard, is still held when the next call runs.
			let measure = if PROFILED { Measure::Profile } else { Measure::Time };
			let mut total = Duration::ZERO;
			for _ in 0..iterations {
				total += self.once(measure);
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

	impl<I, M: FnMut() -> Result<I, String>, F: FnMut(I, Iterations) -> Duration> Sampler for FreshTimed<M, F> {
		fn count(&mut self, meter: &Meter, entry: usize) -> Result<(), String> {
			let input = (self.make)()?;
			count_own(meter, entry, |iterations| (self.call)(input, iterations))
		}

		fn time(&mut self, iterations: u64) -> Result<u64, String> {
			let input = (self.make)()?;
			own(iterations, |iterations| (self.call)(input, iterations))
		}

		fn window(&self) -> Window {
			Window::Own
		}
	}

	/// A benchmark that times itself, given the iterations to run, borrowing one input
	/// across every sample.
	struct KeptTimed<I, F> {
		input: I,
		call: F,
	}

	impl<I, F: FnMut(&mut I, Iterations) -> Duration> Sampler for KeptTimed<I, F> {
		fn count(&mut self, meter: &Meter, entry: usize) -> Result<(), String> {
			count_own(meter, entry, |iterations| (self.call)(&mut self.input, iterations))
		}

		fn time(&mut self, iterations: u64) -> Result<u64, String> {
			own(iterations, |iterations| (self.call)(&mut self.input, iterations))
		}

		fn window(&self) -> Window {
			Window::Own
		}
	}

	/// A benchmark whose every call takes an input its setup, `make`, builds just before it.
	pub fn fresh<I: 'static, O: 'static>(
		make: impl FnMut() -> Result<I, String> + 'static,
		call: impl FnMut(I) -> O + 'static,
	) -> Box<dyn Sampler> {
		Box::new(Fresh {
			make,
			call,
			reason: CallReasons::SETUP,
		})
	}

	pub fn plain<O: 'static>(call: impl FnMut() -> O + 'static) -> Box<dyn Sampler> {
		Box::new(Plain { call })
	}

	/// Pair the argument with its call before method lookup so the call can infer its type.
	pub struct Argument<I, F>(Option<(I, F)>);

	pub fn argument<I, O, F: FnMut(I) -> O>(input: I, call: F) -> Argument<I, F> {
		Argument(Some((input, call)))
	}

	/// The macro calls this on a temporary. A Copy argument selects the by-value method.
	/// Otherwise Rust borrows the temporary and the fallback takes its contents once.
	pub trait BuildArgument {
		fn sampler(self) -> Box<dyn Sampler>;
	}

	impl<I: Copy + 'static, O: 'static, F: FnMut(I) -> O + 'static> BuildArgument for Argument<I, F> {
		fn sampler(self) -> Box<dyn Sampler> {
			let (input, call) = self.0.expect("new argument");
			Box::new(Copied { input, call })
		}
	}

	impl<I: Clone + 'static, O: 'static, F: FnMut(I) -> O + 'static> BuildArgument for &mut Argument<I, F> {
		fn sampler(self) -> Box<dyn Sampler> {
			let (input, call) = self.0.take().expect("new argument");
			Box::new(Fresh {
				make: move || Ok(input.clone()),
				call,
				reason: CallReasons::EMPTY.with(CallReasons::INPUT_CLONE, !std::mem::needs_drop::<I>()),
			})
		}
	}

	/// A benchmark that borrows `input` across every call, with optional steps between calls:
	/// `call` discards an output, and `measured` runs within a bracket one that may need dropping,
	/// as `output_drop` says. Neither returns it, since it may borrow from `input`.
	pub fn kept<I: 'static>(
		input: I,
		output_drop: bool,
		call: impl FnMut(&mut I) + 'static,
		measured: impl FnMut(&mut I, Measure) -> Duration + 'static,
		before: Option<Step<I>>,
		after: Option<Step<I>>,
	) -> Box<dyn Sampler> {
		Box::new(Kept {
			input,
			output_drop,
			call,
			measured,
			before,
			after,
		})
	}

	/// A benchmark that times itself, with an input `make` builds each sample, or none.
	pub fn fresh_timed<I: 'static>(
		make: impl FnMut() -> Result<I, String> + 'static,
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

	/// A step on a kept input between calls, boxed. `_input` gives a closure such as
	/// `|b| b.clear()` its parameter's type.
	pub fn step<I>(_input: &I, step: impl FnMut(&mut I) + 'static) -> Option<Step<I>> {
		Some(Box::new(step))
	}

	/// The same for a step that takes the input by shared reference, as its benchmark does.
	pub fn step_shared<I>(input: &I, mut step: impl FnMut(&I) + 'static) -> Option<Step<I>> {
		self::step(input, move |input: &mut I| step(input))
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

	/// The one case of a benchmark without args.
	pub fn single(entry: usize, build: impl FnOnce() -> Prepared + 'static) -> Vec<Case> {
		vec![Case {
			entry,
			arg: None,
			build: Box::new(build),
		}]
	}

	/// Display each argument once and keep it for that case's build.
	pub fn each<A: Display + 'static>(
		entry: usize,
		args: impl IntoIterator<Item = A>,
		build: impl Fn(A) -> Prepared + Copy + 'static,
	) -> Vec<Case> {
		args.into_iter()
			.map(|arg| Case {
				entry,
				arg: Some(arg.to_string()),
				build: Box::new(move || build(arg)),
			})
			.collect()
	}
}

/// Callgrind's client requests, from valgrind/callgrind.h, which SwoleSim serves, and swole's own.
mod valgrind {
	const BASE: usize = ((b'C' as usize) << 24) | ((b'T' as usize) << 16);
	pub const DUMP_STATS_AT: usize = BASE + 3;
	pub const SWOLE_BENCH_FN: usize = 0x5357_0005;
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub const SWOLE_SETUP: usize = 0x5357_0001;
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub const SWOLE_SAMPLER: usize = 0x5357_0002;
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub const SWOLE_SIM: usize = 0x5357_0003;
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub const SWOLE_HEAP_PROBE: usize = 0x5357_0004;

	/// A client request: Valgrind's magic preamble, a no-op on the CPU, then the request, which
	/// SwoleSim reads from `args`.
	#[inline(always)]
	pub fn request(code: usize, arg: usize) -> usize {
		let args = [code, arg, 0, 0, 0, 0];
		#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
		let result;
		#[cfg(target_arch = "x86_64")]
		// SAFETY: the rotations sum to 128, leaving rdi as it was, and `xchg rbx, rbx` changes
		// nothing; under SwoleSim, the request reads `args` and writes rdx.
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
		// changes nothing; a simulator serving the request reads `args` and writes x3.
		unsafe {
			std::arch::asm!(
				"ror x12, x12, #3", "ror x12, x12, #13", "ror x12, x12, #51", "ror x12, x12, #61",
				"orr x10, x10, x10",
				in("x4") args.as_ptr(),
				inout("x3") 0usize => result,
				options(nostack),
			);
		}
		// Elsewhere no simulator serves the requests, so there is nothing to request.
		#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
		let result = {
			let _ = args;
			0
		};
		result
	}
}

/// Runs the agent skill's Rust examples as doc tests.
#[cfg(doctest)]
#[doc = include_str!("../../../skills/swole/SKILL.md")]
struct Skill;

#[cfg(test)]
extern crate self as swole;

#[cfg(test)]
mod tests {
	mod sample;

	use std::cell::RefCell;
	use std::rc::Rc;
	use std::time::Duration;

	use super::__private::{
		Bench, BuildArgument, Meter, Sampler, argument, each, fresh, fresh_timed, kept_timed, plain, relative, single,
	};
	use super::*;

	#[test]
	fn runs_only_for_a_runner_of_its_own_protocol() {
		assert_eq!(PROTOCOL, 3);
		assert!(same_protocol(Some("3".into())).is_ok());
		let older = same_protocol(Some("2".into())).unwrap_err();
		assert!(older.contains("speaks protocol 2"), "{older}");
		assert!(
			older.contains(&format!("--version {}", env!("CARGO_PKG_VERSION"))),
			"{older}"
		);
		let newer = same_protocol(Some("4".into())).unwrap_err();
		assert!(newer.contains("speaks protocol 4"), "{newer}");
		assert!(newer.contains("cargo update -p swole"), "{newer}");
		let garbled = same_protocol(Some("two".into())).unwrap_err();
		assert!(garbled.contains("speaks protocol two"), "{garbled}");
		let old = same_protocol(None).unwrap_err();
		assert!(old.contains("predates"), "{old}");
	}

	#[test]
	fn declares_each_samplers_timing_window_and_call_reasons() {
		assert_eq!(plain(|| 1u64).window().to_string(), "sample");
		assert_eq!(argument(1u64, |n| n).sampler().window().to_string(), "sample");
		assert_eq!(kept(0u64, |n: &mut u64| *n, None, None).window().to_string(), "sample");
		assert_eq!(plain(String::new).window().to_string(), "call output_drop");
		assert_eq!(
			argument(1u64, |_| String::new()).sampler().window().to_string(),
			"call output_drop"
		);
		assert_eq!(
			argument([0u8; 256], |input| input[0]).sampler().window().to_string(),
			"sample"
		);
		assert_eq!(
			argument(String::new(), |s| s.len()).sampler().window().to_string(),
			"call input_drop"
		);
		assert_eq!(
			argument(String::new(), |s| s).sampler().window().to_string(),
			"call input_drop,output_drop"
		);
		#[derive(Clone)]
		struct CloneOnly(u64);
		assert_eq!(
			argument(CloneOnly(0), |input| input.0).sampler().window().to_string(),
			"call input_clone"
		);
		assert_eq!(fresh(|| Ok(0u64), |n: u64| n).window().to_string(), "call setup");
		assert_eq!(
			fresh(|| Ok(String::new()), |s: String| s).window().to_string(),
			"call setup,input_drop,output_drop"
		);
		assert_eq!(
			kept(0u64, |_: &mut u64| String::new(), None, None).window().to_string(),
			"call output_drop"
		);
		assert_eq!(
			kept(0u64, |n: &mut u64| *n, step(|_: &mut u64| {}), None)
				.window()
				.to_string(),
			"call before"
		);
		assert_eq!(
			kept(0u64, |n: &mut u64| *n, None, step(|_: &mut u64| {}))
				.window()
				.to_string(),
			"call after"
		);
		assert_eq!(
			kept(
				0u64,
				|_: &mut u64| String::new(),
				step(|_: &mut u64| {}),
				step(|_: &mut u64| {}),
			)
			.window()
			.to_string(),
			"call before,after,output_drop"
		);
		assert_eq!(
			fresh_timed(|| Ok(()), |(), _: Iterations| Duration::ZERO)
				.window()
				.to_string(),
			"own"
		);
		assert_eq!(
			kept_timed((), |_: &mut (), _: Iterations| Duration::ZERO)
				.window()
				.to_string(),
			"own"
		);
	}

	/// A step between calls, boxed.
	type Step<I> = Box<dyn FnMut(&mut I)>;

	/// [`__private::kept`] as `#[bench]` calls it, from the one closure both of its own run.
	fn kept<I: 'static, O: 'static>(
		input: I,
		call: impl FnMut(&mut I) -> O + 'static,
		before: Option<Step<I>>,
		after: Option<Step<I>>,
	) -> Box<dyn Sampler> {
		let call = Rc::new(RefCell::new(call));
		let measured = call.clone();
		__private::kept(
			input,
			std::mem::needs_drop::<O>(),
			move |input| __private::discard(call.borrow_mut()(input)),
			move |input, measure| measure.run(|| measured.borrow_mut()(input)),
			before,
			after,
		)
	}

	/// A step whose closure names its input's type.
	fn step<I>(step: impl FnMut(&mut I) + 'static) -> Option<Step<I>> {
		Some(Box::new(step))
	}

	fn nothing() -> Box<dyn Sampler> {
		fresh(|| Ok(()), |()| ())
	}

	fn empty_case() -> __private::Prepared {
		__private::prepared(None, || __private::Built {
			derived: None,
			sampler: nothing(),
		})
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
			cases: || single(0, empty_case),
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
				cases: || each(0, ["16", "1024"], |_| empty_case()),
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
			cases: || each(0, [1, 1], |_| empty_case()),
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
			cases: || each(0, ["a\nb"], |_| empty_case()),
		}];
		assert!(cases(&lines, None).err().unwrap().contains("control character"));
		let empty = [Bench {
			file: "benches/a.rs",
			module: "a",
			name: "f",
			cases: || each(0, Vec::<u8>::new(), |_| empty_case()),
		}];
		assert!(cases(&empty, None).unwrap().is_empty());
		// A target whose benchmarks are all compiled out, such as on another OS, lists none.
		assert!(cases(&[], None).unwrap().is_empty());
	}

	#[test]
	fn a_name_with_a_nul_is_refused() {
		assert!(Meter::new("a\0b", false).is_err());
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
	fn a_fresh_input_is_built_just_before_each_call() {
		let _serial = serial();
		let log = Log::default();
		let (made, called) = (log.clone(), log.clone());
		let mut sampler = fresh(
			move || {
				made.borrow_mut().push("make");
				Ok(())
			},
			move |()| {
				called.borrow_mut().push("call");
				Dropped(called.clone())
			},
		);
		// An output to drop, so each call's input is built before it, and its output dropped after.
		sampler.time(2).unwrap();
		assert_eq!(*log.borrow(), ["make", "call", "drop", "make", "call", "drop"]);
		log.borrow_mut().clear();
		sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
		assert_eq!(*log.borrow(), ["make", "call", "drop"]);

		// Setup still runs just before each call, since it may reset what the call reads.
		let log = Log::default();
		let made = log.clone();
		let called = log.clone();
		let mut sampler = fresh(
			move || {
				made.borrow_mut().push("make");
				Ok(1u64)
			},
			move |n: u64| {
				called.borrow_mut().push("call");
				n
			},
		);
		sampler.time(2).unwrap();
		assert_eq!(*log.borrow(), ["make", "call", "make", "call"]);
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
		sampler.time(2).unwrap();
		let each = ["before", "call", "drop", "after"];
		assert_eq!(*log.borrow(), [each, each].concat());
		log.borrow_mut().clear();
		sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
		assert_eq!(*log.borrow(), each);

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
		sampler.time(2).unwrap();
		assert_eq!(*log.borrow(), ["call", "drop", "call", "drop"]);
	}

	#[test]
	fn a_benchmark_that_times_itself_reports_its_own_time() {
		let _serial = serial();
		let mut sampler = kept_timed(0u64, |runs: &mut u64, iterations: Iterations| {
			*runs += 1;
			Duration::from_nanos(iterations.map(|i| i + 1).sum())
		});
		assert_eq!(sampler.time(3).unwrap(), 6);
		let mut sampler = fresh_timed(
			|| Ok(7u64),
			|seven: u64, iterations: Iterations| Duration::from_nanos(seven * iterations.count() as u64),
		);
		assert_eq!(sampler.time(2).unwrap(), 14);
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
			Duration::from_nanos(10 * iterations.count() as u64)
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
		sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
		assert!(
			recorded::values()
				.iter()
				.any(|r| r.to_string() == "sum count 3 test_turns")
		);
		// A counter registered before, but added to by no call since, is no later benchmark's.
		recorded::reset();
		nothing().count(&Meter::new("b", false).unwrap(), 0).unwrap();
		assert!(recorded::values().is_empty());
		recorded::check().unwrap();

		// A sample's line holds its calls' total, before the sample's own.
		let mut out = Vec::new();
		serve("a", sampler, String::new(), "2\n4\n".as_bytes(), &mut out, false).unwrap();
		let out = String::from_utf8(out).unwrap();
		let recorded: Vec<&str> = out.lines().filter(|line| line.starts_with(RECORDED)).collect();
		assert!(recorded.contains(&"swole recorded sum count 6 test_turns a"), "{out}");
		assert!(recorded.contains(&"swole recorded sum count 12 test_turns a"), "{out}");
		let at = |needle: &str| out.find(needle).unwrap();
		assert!(at("swole recorded sum count 6 ") < at("swole sample "), "{out}");
		// Decreasing readings put the peak in the first call. The second sample starts fresh.
		static PEAK: Peak = Peak::new("test_peak").in_bytes();
		let sampler = kept(
			u64::MAX,
			|n: &mut u64| {
				PEAK.record(*n);
				*n -= 1;
			},
			None,
			None,
		);
		let mut out = Vec::new();
		serve("a", sampler, String::new(), "3\n2\n".as_bytes(), &mut out, false).unwrap();
		let out = String::from_utf8(out).unwrap();
		let peaks: Vec<_> = out.lines().filter(|line| line.starts_with(RECORDED)).collect();
		assert_eq!(
			peaks,
			[
				format!("swole recorded max bytes {} test_peak a", u64::MAX),
				format!("swole recorded max bytes {} test_peak a", u64::MAX - 3),
			]
		);
		// A benchmark that times itself records over its own iterations.
		let sampler = kept_timed((), |_: &mut (), iterations: Iterations| {
			TURNS.add(iterations.count() as u64);
			Duration::from_nanos(1)
		});
		let mut out = Vec::new();
		serve("a", sampler, String::new(), "5\n".as_bytes(), &mut out, false).unwrap();
		assert!(
			String::from_utf8(out)
				.unwrap()
				.contains("swole recorded sum count 5 test_turns a")
		);
	}

	#[test]
	fn a_counter_can_overflow_across_calls_in_one_sample() {
		static TOTAL: Counter = Counter::new("test_sample_total");
		let _serial = serial();
		let mut sampler = kept((), |_: &mut ()| TOTAL.add(1 << 63), None, None);
		// Keeping the sampler through calibration must still give each sample its own total.
		for _ in 0..2 {
			time_sample("a", sampler.as_mut(), 1).unwrap();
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
		static PEAK_SETUP: Peak = Peak::new("test_peak_setup");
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
		let sampler = fresh(
			|| {
				SETUP.add(1);
				Ok(())
			},
			|()| (),
		);
		let err = serve("a", sampler, String::new(), "1\n".as_bytes(), Vec::new(), false).unwrap_err();
		outside("test_setup", err);

		let sampler = fresh(
			|| {
				PEAK_SETUP.record(1);
				Ok(())
			},
			|()| (),
		);
		let err = serve("a", sampler, String::new(), "1\n".as_bytes(), Vec::new(), false).unwrap_err();
		assert!(
			err.contains("swole::Peak test_peak_setup was recorded while no call was measured"),
			"{err}"
		);
		recorded::forgive();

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
		sampler.time(1).unwrap();
		BETWEEN.add(1);
		sampler.time(1).unwrap();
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
		sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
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
			|| Ok(()),
			|()| {
				FIRST.add(1);
				SECOND.add(1);
			},
		);
		sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
		assert_eq!(
			recorded::check().unwrap_err(),
			"two swole counters are named test_twice: share one module-level static across benchmarks, or rename one"
		);
		recorded::forgive();

		static COUNTER: Counter = Counter::new("test_counter_peak");
		static PEAK: Peak = Peak::new("test_counter_peak");
		let mut sampler = fresh(
			|| Ok(()),
			|()| {
				COUNTER.add(1);
				PEAK.record(1);
			},
		);
		sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
		assert!(recorded::check().unwrap_err().contains("test_counter_peak"));
		recorded::forgive();
	}
}
