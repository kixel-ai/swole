//! Times of the working tree's benchmarks, each alone or paired with a base commit's when their
//! timers match. Each pair takes one sample per side in fresh processes in randomized order,
//! so the interval includes variation between launches as well as host load.
//! Beside each time, what the process used over its samples, and the basic perf counters the
//! host lets swole open, a call's share of each, counted in processes of their own.

mod process;
mod report;
mod stats;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use process::{Process, Single, alike, sample_pair, time_one};
pub(crate) use report::table;
use report::{BenchProfiles, file, findings, report, short_per_call_note, unresolved_note};
pub(crate) use stats::*;

use crate::compare::Checkout;
use crate::fingerprint::Native;
use crate::lifecycle::Child;
use crate::{Job, Measure, Options, SAMPLES, Work, cargo, metrics, perf, protocol, recorded, select, work};

/// How many bytes each timed process's arguments and environment are padded to: room for a dev
/// shell's several hundred KiB, under the 1 MiB macOS takes in all, its own strings among them.
#[cfg(unix)]
pub(crate) const LAUNCH: usize = 960 * 1024;

/// The unit every time is in.
const UNIT: &str = "ns";

/// How many samples `swole inspect --native` takes: what a profile takes for every top source line's
/// share to land within about a point of another run's, by PEBS's cycles or IBS's latency alike
/// (docs/native-inspect.md). A count rather than a span, since a kernel that throttles IBS's raw
/// samples to a coarser period takes a quarter as many a second.
pub(crate) const INSPECTED: u64 = 20_000;

/// How long `swole inspect --native`'s profile may take in all, before it takes [`INSPECTED`].
pub(crate) const INSPECT_WALL: Duration = Duration::from_secs(10);

/// Times the working tree's benchmarks, or with `base` each beside the base's, with what each
/// used and the basic counters the host allows, prints them, and writes them to `--out` and `--report`
/// when given.
pub fn bench(base: Option<&str>, options: &Options) -> Result<(), String> {
	// Probed before anything builds, so the run says first what it can measure.
	let mut native = Native::probe()?;
	let resolution_ns = clock_resolution_ns()?;
	if cfg!(target_os = "linux") {
		eprint!("{}", crate::indent(&native.host.describe()));
	}
	if cfg!(target_os = "linux")
		&& let Err(why) = &native.host.perf
	{
		eprintln!(
			"swole: no perf counters, since {why}: timing by wall clock, with rusage. See `swole doctor` for details"
		);
	}
	// Each timed process's arguments and environment are padded, which the stack limit must hold.
	#[cfg(target_os = "linux")]
	crate::fits(
		&std::fs::read_to_string("/proc/self/limits").map_err(|e| format!("cannot read /proc/self/limits: {e}"))?,
		LAUNCH,
	)?;
	let perf = native.host.perf.as_ref().ok();
	// Even without counters, timing needs to see workers started and joined within a sample
	// to decide which CPUs to run on. The thread preload needs no perf access.
	let preload = cfg!(target_os = "linux").then(crate::preload::threads).transpose()?;
	// Held until the base is timed, so no other compare checks out another commit under it.
	let checkout = base.map(|base| Checkout::new(base, options)).transpose()?;
	// Each side builds only the packages and targets of the Cargo args its revision has.
	let (before, head) = match &checkout {
		Some(checkout) => {
			let sides = checkout.select(options)?;
			(Some((checkout, sides.base)), sides.head)
		}
		None => (None, Some(options.cargo.clone())),
	};
	let before = match before {
		Some((checkout, Some(cargo))) => {
			eprintln!(
				"swole: building {} ({}) in {}",
				checkout.base,
				checkout.short(),
				checkout.dir.display()
			);
			Some(by_name(
				cargo::discover(&checkout.dir, &options.build_args(&cargo, false))?.jobs(),
			))
		}
		Some((checkout, None)) => {
			eprintln!(
				"swole: {} has nothing the cargo args select, so times none",
				checkout.base
			);
			Some(BTreeMap::new())
		}
		None => None,
	};
	// The working tree's targets of other harnesses, when it lists no benchmark.
	let mut foreign = Vec::new();
	let after = match head {
		Some(cargo) => {
			eprintln!("swole: building the working tree");
			let found = cargo::discover(Path::new("."), &options.build_args(&cargo, true))?;
			foreign = found.foreign().to_vec();
			by_name(found.jobs())
		}
		None => {
			eprintln!("swole: the working tree has nothing the cargo args select, so times none");
			BTreeMap::new()
		}
	};
	let empty = BTreeMap::new();
	let base_jobs = before.as_ref().unwrap_or(&empty);
	if base_jobs.is_empty() && !foreign.is_empty() {
		return Err(cargo::foreign("no benchmark ran", &foreign));
	}
	let names = select(
		base_jobs.keys().chain(after.keys()).cloned().collect(),
		options.benchmarks.as_ref(),
		cargo::key,
	)?;
	if names.is_empty() {
		return Err("no benchmark ran".to_owned());
	}
	let base_job = base_jobs.values().next();
	let head_job = after.values().next();
	// With nothing built on one side, the side that ran supplies the only fingerprint.
	let rustflags = [base_job.or(head_job), head_job.or(base_job)]
		.map(|job| job.expect("at least one benchmark built").rustflags.clone());
	let (mut before, mut after) = (before, after);
	// Locked once the builds are done, so a run holds the host's CPUs only while it times.
	let reservation = crate::cores::reserve(perf.map(|perf| &perf.pmu))?;
	let overhead_ns = {
		#[cfg(target_os = "linux")]
		{
			match reservation.as_ref() {
				Some(reservation) => perf::with_affinity(&[reservation.cpu()], || Ok(clock_overhead_ns()))?,
				None => clock_overhead_ns(),
			}
		}
		#[cfg(not(target_os = "linux"))]
		{
			clock_overhead_ns()
		}
	};
	let clock = Clock {
		resolution_ns,
		overhead_ns,
	};
	match &reservation {
		Some(reservation) => {
			eprintln!("swole: {}", reservation.describe());
			native.governor = Some(reservation.governor().to_owned());
		}
		#[cfg(not(windows))]
		None => {
			eprintln!("swole: timing on whichever CPUs the host schedules, since swole pins a CPU on Linux alone")
		}
		#[cfg(windows)]
		None => {}
	}
	let capabilities = crate::doctor::timed(&native.host);
	if let Ok(checks) = &capabilities {
		crate::doctor::warn(checks);
	}
	#[cfg(not(windows))]
	let exclusive = reservation.as_ref().map(|reservation| vec![reservation.cpu()]);
	// Windows pins no CPU, but on a hybrid host every pass runs on the performance cores, so
	// every time is of one kind of core.
	#[cfg(windows)]
	let exclusive = {
		let performance = crate::windows::hybrid_cores()?;
		match &performance {
			Some(cpus) => eprintln!(
				"swole: timing on performance cores {}, on whichever of them Windows schedules, since swole pins a CPU \
				 on Linux alone",
				perf::list(cpus)
			),
			None => {
				eprintln!("swole: timing on whichever CPUs the host schedules, since swole pins a CPU on Linux alone")
			}
		}
		performance
	};
	// Each side's allocations, counted in a pass of their own under the interposer alone, which
	// needs no privilege, so they keep the host's clock and randomness as its times do.
	let heap = crate::heap::library()?;
	if heap.is_none() {
		eprintln!("swole: allocation counts are unavailable on Windows");
	}
	let work = work(Path::new("."))?;
	let spawn = |job: &Job, cpus: Option<&[usize]>, dir: &Work| Process::spawn(job, cpus, preload.as_deref(), dir);
	let mut coin = Coin::seeded();
	let mut times = BTreeMap::new();
	// Each benchmark's other measures, by side: the base's, then the head's.
	let mut details: [BTreeMap<String, Vec<Measure>>; 2] = Default::default();
	// The size of the code each benchmark's executable holds, by side, which the report emits.
	let mut texts: [BTreeMap<String, u64>; 2] = Default::default();
	let mut sizes: [crate::inspect::Texts; 2] = Default::default();
	#[cfg(unix)]
	let mut digests: BTreeMap<PathBuf, String> = BTreeMap::new();
	#[cfg(unix)]
	let mut executables = BTreeMap::new();
	// Each paired benchmark's changes its paired timing gives, by measure: each recorded count's,
	// and its throughput's.
	let mut changes: BTreeMap<String, BTreeMap<String, metrics::Paired>> = BTreeMap::new();
	// The benchmarks beside which another thread ran, on either side, whose counters, when the
	// host has them, every thread inherited.
	let mut threaded = BTreeSet::new();
	// The benchmarks whose counters every thread inherited, on either side.
	let mut every = BTreeSet::new();
	// Whether another thread ran beside each benchmark, where every side was watched or one
	// was seen threaded.
	let mut seen = BTreeMap::new();
	// Mapped libc identity reported by every benchmark process across the run, verifying none is
	// missing (on Linux) and all agree on one libc build.
	let mut libcs: Vec<(String, Option<String>)> = Vec::new();
	let total = names.len();
	for (index, name) in names.into_iter().enumerate() {
		let started = Instant::now();
		let base = before.as_mut().and_then(|jobs| jobs.remove(&name));
		let head = after.remove(&name);
		// One digest per built target, before making the timing copies. Equal executables may
		// still load different libraries or inputs, so this diagnostic never decides a verdict.
		#[cfg(unix)]
		if options.writes_report()
			&& let (Some(base), Some(head)) = (&base, &head)
		{
			let mut digest = |job: &Job| -> Result<String, String> {
				let path = Path::new(job.command.get_program());
				if let Some(hash) = digests.get(path) {
					return Ok(hash.clone());
				}
				let hash = std::fs::File::open(path)
					.and_then(|mut file| crate::inputs::hash_contents(&mut file))
					.map_err(|e| format!("cannot hash {}: {e}", path.display()))?;
				digests.insert(path.to_owned(), hash.clone());
				Ok(hash)
			};
			executables.insert(name.clone(), [digest(base)?, digest(head)?]);
		}
		// Whether another thread first ran after the first call, which picks the CPUs, so both
		// sides time and count again over the wider ones rather than serialized on one.
		let mut widen = false;
		// Each side that saw another thread on the narrow attempt, which the wider one counts as
		// threaded even if its conditional worker happens not to run there.
		let mut saw_worker = [false; 2];
		let libcs_before = libcs.len();
		let (timed, declared) = loop {
			let dir = work.job(if widen {
				format!("{index}-spread")
			} else {
				index.to_string()
			});
			// Every benchmark starts on every CPU swole may time on, so one that checks at setup that it
			// may use the host's CPUs can, and narrows to the reserved CPU once its first call ran no
			// other thread. A threaded one keeps them all.
			let mut spreading = reservation.as_ref().map(|reservation| reservation.cpus().to_vec());
			let first = spreading.clone().or_else(|| exclusive.clone());
			let (timed, used, timed_threaded, declared, cpus) = match (&base, &head) {
				(Some(base), Some(head)) => {
					let spawn_pair = |cpus: Option<&[usize]>, index: usize, reverse: bool| {
						let base = || spawn(base, cpus, &dir.job("base").job(index.to_string()));
						let head = || spawn(head, cpus, &dir.job("head").job(index.to_string()));
						Process::pair(base, head, reverse)
					};
					let mut cpus = first;
					let mut initial = spawn_pair(cpus.as_deref(), 0, coin.flip())?;
					if narrow(
						spreading.as_deref(),
						reservation.as_ref(),
						&name,
						widen || initial.iter().any(|process| process.threaded),
					) {
						Process::finish_pair(initial)?;
						spreading = None;
						cpus = exclusive.clone();
						initial = spawn_pair(cpus.as_deref(), 0, coin.flip())?;
					}
					let declarations = initial.each_ref().map(Process::declaration);
					let [(base_window, base_throughput), (head_window, head_throughput)] = declarations;
					let declared = [base_throughput, head_throughput];
					let mut threaded = [false; 2];
					let mut finish = |mut pair: [Process; 2]| {
						for (i, side) in ["base", "head"].into_iter().enumerate() {
							threaded[i] |= pair[i].threaded;
							libcs.push((format!("{name} ({side})"), pair[i].libc.take()));
						}
						Process::finish_pair(pair)
					};
					let (timed, used) = if base_window.is_own() != head_window.is_own() {
						let before = time_one(&mut initial[0])?;
						let after = time_one(&mut initial[1])?;
						finish(initial)?;
						(
							Times::Unlike {
								base: before.time,
								head: after.time,
							},
							[before.used, after.used],
						)
					} else {
						let [base, head] = &mut initial;
						let iterations = calibrate(&mut [base, head])?;
						finish(initial)?;
						let windows = (base_window, head_window);
						let pairs = paired(iterations, windows, declared, clock, |index| {
							let started = Instant::now();
							let mut pair = spawn_pair(cpus.as_deref(), index, coin.flip())?;
							alike(&name, declarations, pair.each_ref().map(Process::declaration))?;
							let [base, head] = &mut pair;
							let samples = sample_pair(base, head, iterations, &mut coin)?;
							finish(pair)?;
							Ok((samples, started.elapsed()))
						})?;
						let nanos: Vec<_> = pairs.iter().map(|(b, h)| (b.nanos, h.nanos)).collect();
						// A zero sample cuts sampling short, before the usage estimates have enough samples.
						let timed = Times::pairs(windows, iterations, &nanos, declared, clock)
							.map_err(|err| format!("{name}: {err}"))?;
						let before = recorded::samples(pairs.iter().map(|(b, _)| b.recorded.as_slice()))
							.map_err(|err| format!("{name} (base): {err}"))?;
						let after = recorded::samples(pairs.iter().map(|(_, h)| h.recorded.as_slice()))
							.map_err(|err| format!("{name} (head): {err}"))?;
						changes.insert(name.clone(), recorded::paired(&before, &after, declared));
						let used = [
							measured(usage(pairs.iter().map(|(b, _)| b), iterations), before),
							measured(usage(pairs.iter().map(|(_, h)| h), iterations), after),
						];
						(timed, used)
					};
					(timed, used, threaded, declared, cpus)
				}
				(base, head) => {
					let (side, job) = match (base, head) {
						(Some(base), None) => (Which::Base, base),
						(None, Some(head)) => (Which::Head, head),
						_ => unreachable!("every name is one side's"),
					};
					let mut cpus = first;
					let mut process = spawn(job, cpus.as_deref(), &dir.job(side.name()))?;
					if narrow(
						spreading.as_deref(),
						reservation.as_ref(),
						&name,
						widen || process.threaded,
					) {
						process.finish()?;
						spreading = None;
						cpus = exclusive.clone();
						process = spawn(job, cpus.as_deref(), &dir.job(side.name()))?;
					}
					let Single { time, used } = time_one(&mut process)?;
					let side_threaded = process.threaded;
					libcs.push((name.clone(), process.libc.take()));
					let declared = process.throughput;
					process.finish()?;
					let (timed, used, threaded, declared) = match side {
						Which::Base => (
							Times::Base(time),
							[used, None],
							[side_threaded, false],
							[declared, None],
						),
						Which::Head => (
							Times::Head(time),
							[None, used],
							[false, side_threaded],
							[None, declared],
						),
					};
					(timed, used, threaded, declared, cpus)
				}
			};
			let timed_threaded = [timed_threaded[0] || saw_worker[0], timed_threaded[1] || saw_worker[1]];
			for (i, (side, job)) in [(Which::Base, &base), (Which::Head, &head)].into_iter().enumerate() {
				let Some(job) = job else { continue };
				let time = [timed.base(), timed.head()][i].expect("each job was timed");
				if let Some(text) = sizes[i].of(job) {
					texts[i].insert(name.clone(), text);
				}
				if timed_threaded[i] {
					threaded.insert(name.clone());
					saw_worker[i] = true;
				}
				let mut measures = match perf {
					Some(perf) => {
						let (counted, count_libc) = count(
							job,
							perf,
							Counting {
								cpus: cpus.as_deref().unwrap_or(&perf.pmu.cpus),
								preload: preload.as_deref(),
								iterations: time.iterations,
								throughput: declared[i],
								threaded: timed_threaded[i],
							},
							&dir.job(side.name()),
						)?;
						libcs.push((format!("{name} ({} counters)", side.name()), count_libc));
						if counted.every_thread {
							threaded.insert(name.clone());
							every.insert(name.clone());
							saw_worker[i] = true;
						}
						counted.measures
					}
					None => Vec::new(),
				};
				if let Some(heap) = &heap
					&& let crate::heap::Allocs::Counted { measures: allocs } = crate::heap::measure(
						job,
						crate::heap::Pass {
							library: heap,
							cpus: cpus.as_deref().or(perf.map(|perf| &perf.pmu.cpus[..])),
						},
						declared[i],
						&dir.job(side.name()),
					)? {
					measures.extend(allocs);
				}
				if let Some(used) = &used[i] {
					let left_out = perf::Usage::left_out(used);
					if !left_out.is_empty() {
						eprintln!(
							"swole: {name} ({}): {} left out, since macOS's count fell during a sample",
							side.name(),
							left_out.join(", ")
						);
					}
					measures.extend(used.iter().cloned());
				}
				// What derives from the side's time and counts, per what each of its calls processes.
				if let Some(throughput) = declared[i] {
					// A benchmark that returns its own time has counts per byte, but no wall-clock rate.
					let mut all = Vec::new();
					if !time.window.is_own() {
						all.push(Measure::new("time", time.nanos, UNIT));
					}
					all.extend(measures.iter().cloned());
					measures.extend(throughput.measures(&all));
				}
				let derived = crate::diagnose::derive(&measures);
				measures.extend(derived);
				crate::recorded::distinct(&name, &measures)?;
				if !measures.is_empty() {
					details[i].insert(name.clone(), measures);
				}
			}
			if !widen && spreading.is_none() && reservation.is_some() && threaded.contains(&name) {
				widen = true;
				threaded.remove(&name);
				every.remove(&name);
				for side in &mut details {
					side.remove(&name);
				}
				changes.remove(&name);
				libcs.truncate(libcs_before);
				continue;
			}
			break (timed, declared);
		};
		if let Some(rate) = timed.paired_rate(declared) {
			changes
				.entry(name.clone())
				.or_default()
				.insert("throughput".to_owned(), rate);
		}
		if threaded.contains(&name) {
			// Linux says so where it spreads CPUs for it, which Windows does not.
			#[cfg(windows)]
			eprintln!("swole: {name}: other threads observed");
			seen.insert(name.clone(), true);
		} else if cfg!(windows) {
			// The harness sees only the threads alive as a sample starts or ends, which misses one
			// started and joined within the sample, so seeing none leaves the report's `threaded` out rather than
			// saying the benchmark ran alone.
			if [&base, &head].into_iter().flatten().all(|job| job.watched()) {
				eprintln!("swole: {name}: thread coverage unknown (threads alive as each sample starts and ends only)");
			}
		} else if preload.is_some() {
			seen.insert(name.clone(), false);
		}
		eprintln!(
			"swole: [{}/{total}] {name}: {}, {:.1}s",
			index + 1,
			timed.summary(),
			started.elapsed().as_secs_f64()
		);
		times.insert(name, timed);
	}
	let native = match crate::fingerprint::require_single_libc(
		libcs.iter().map(|(label, libc)| (label.as_str(), libc.as_deref())),
		cfg!(target_os = "linux"),
	)? {
		Some(bench_libc) => native.with_libc(Some(bench_libc)),
		None => native,
	};
	// Every process exited cleanly, so the run's output is no longer evidence.
	work.remove()?;
	recorded::compare(&details[0], &details[1])?;
	let [base_native, head_native] = rustflags.each_ref().map(|flags| native.with_rustflags(flags));
	let [base_host, head_host] = [&base_native, &head_native].map(Native::label);
	let paired = checkout.is_some();
	let [base_details, head_details] = &details;
	let sha = checkout.as_ref().map(|checkout| checkout.sha.as_str());
	// Construct the metrics file before rendering, so declaration conflicts fail closed. Write it
	// after the table so a filesystem error does not discard the measurements already collected.
	let output = options
		.out
		.as_ref()
		.map(|_| file(&times, &details, [&base_host, &head_host], sha))
		.transpose()?;
	// A standalone run's own findings; a paired run's causes say why it moved instead.
	let findings = if paired {
		BTreeMap::new()
	} else {
		findings(&times, head_details)
	};
	if !options.json {
		let mut output = crate::fingerprint_line(&head_host);
		let environment_changed = base_host != head_host;
		let (rendered, order) = table(&times, paired, &details, environment_changed);
		output.push_str(&rendered);
		if paired {
			output.push_str(&unresolved_note(&times, clock));
		} else {
			output.push_str(&short_per_call_note(&times, clock));
		}
		if !every.is_empty() {
			let names: Vec<&str> = every.iter().map(String::as_str).collect();
			output.push_str(&format!(
				"\nOther threads ran beside {}, so bench counted every thread with counters each inherits, each counter the median of \
				 {SAMPLES} counts, with their least and most ({}), which the scheduler moves.\n",
				names.join(", "),
				metrics::SAMPLED
			));
		}
		let pick = metrics::Pick::new(order, options.all_details, paired);
		output.push_str(&metrics::details(
			crate::Mode::Bench,
			paired.then_some(base_details),
			head_details,
			&changes,
			&pick,
		));
		output.push_str(&crate::diagnose::table(&findings, options.all_details));
		crate::write_stdout(&output)?;
	}
	if let (Some(out), Some(file)) = (&options.out, output) {
		file.write(out)?;
		eprintln!("swole: wrote {}", out.display());
	}
	options.write_report(|| {
		let profiles = BenchProfiles {
			#[cfg(unix)]
			executables: &executables,
			findings: &findings,
			clock,
		};
		let mut report = report(
			&times,
			&details,
			&texts,
			&seen,
			profiles,
			[(&base_host, &base_native), (&head_host, &head_native)],
			sha,
		);
		report.capabilities(capabilities);
		report
	})
}

/// Whether `name`'s processes, started on `spreading`, narrow to the reserved CPU, since no other
/// thread ran beside its first call; one that ran one keeps the spread, as one CPU would serialize
/// its threads.
fn narrow(
	spreading: Option<&[usize]>,
	reservation: Option<&crate::cores::Reservation>,
	name: &str,
	threaded: bool,
) -> bool {
	let (Some(spread), Some(reservation)) = (spreading, reservation) else {
		return false;
	};
	if threaded {
		eprintln!(
			"swole: {name} runs other threads, so it times on CPUs {} rather than CPU {} alone",
			perf::list(spread),
			reservation.cpu()
		);
		return false;
	}
	true
}

/// What the process used over `samples`, each a call's share of its sample's, user and system
/// time sampled within the least and most one sample used, since the tick splits a sample's CPU
/// time between them, a sample charged none of one included, so a short run's side overlaps the
/// ones it reads the same as, the kernel's share of it, and how busy it kept the CPUs, when its harness says what it
/// used, and says over how long.
fn usage<'a>(samples: impl Iterator<Item = &'a Sample>, iterations: u64) -> Option<Vec<Measure>> {
	let mut total = perf::Usage::default();
	let mut count = 0;
	let mut windows = Some(Vec::new());
	let mut pairs = Vec::new();
	let (mut faults, mut cycles) = ((u64::MAX, 0), (u64::MAX, 0));
	let (mut user, mut system) = ((u64::MAX, 0), (u64::MAX, 0));
	let (mut minor, mut major) = ((u64::MAX, 0), (u64::MAX, 0));
	let (mut voluntary, mut involuntary) = ((u64::MAX, 0), (u64::MAX, 0));
	for sample in samples {
		let used = sample.usage?;
		total.add(&used);
		for (range, count) in [
			(&mut minor, used.minor_faults),
			(&mut major, used.major_faults),
			(&mut voluntary, used.voluntary_switches),
			(&mut involuntary, used.involuntary_switches),
		] {
			if let Some(count) = count {
				*range = (range.0.min(count), range.1.max(count));
			}
		}
		if let Some((f, c)) = used.windows {
			faults = (faults.0.min(f), faults.1.max(f));
			cycles = (cycles.0.min(c), cycles.1.max(c));
		}
		count += 1;
		// Ticks are whole, so a sample charged none used less than one, a reading the range keeps.
		user = (user.0.min(used.user_ns), user.1.max(used.user_ns));
		system = (system.0.min(used.system_ns), system.1.max(used.system_ns));
		pairs.push((used.user_ns, used.system_ns));
		windows = windows.zip(sample.window).map(|(mut windows, window)| {
			windows.push((used.user_ns.saturating_add(used.system_ns), window.as_nanos()));
			windows
		});
	}
	if count == 0 {
		return None;
	}
	let per = |ns: u64| ns as f64 / iterations as f64;
	let mut measures = total.measures(count * iterations);
	// Where no sample used any, there is no spread to leave one out of.
	let ends = |(least, most): (u64, u64)| (if least == u64::MAX { 0 } else { least }, most);
	for measure in &mut measures {
		let (least, most) = match measure.name.as_str() {
			"page faults" => ends(faults),
			"process cycles" => ends(cycles),
			"user time" => ends(user),
			"system time" => ends(system),
			"minor faults" => ends(minor),
			"major faults" => ends(major),
			"voluntary switches" => ends(voluntary),
			"involuntary switches" => ends(involuntary),
			_ => continue,
		};
		// Held to the total's own mean, which the samples left out pull below their least.
		measure.spread = Some((per(least).min(measure.value), per(most).max(measure.value)));
	}
	// Windows charges CPU time a whole clock tick at a time, so a sample may show one more or one
	// fewer than it used, and neither how it split between user and kernel nor how busy it kept
	// the CPUs is known. Elsewhere, the kernel's share needs every sample's split known.
	if total.windows.is_none() {
		if total.split {
			measures.extend(crate::diagnose::kernel_share(pairs));
		}
		// Over the harness's own wall clock, which none of swole's requests and replies add to.
		measures.extend(windows.and_then(crate::diagnose::busy));
	}
	Some(measures)
}

/// What a side used, with its recorded sums per call and sample peaks beside it.
fn measured(used: Option<Vec<Measure>>, samples: recorded::Samples<'_>) -> Option<Vec<Measure>> {
	if samples.is_empty() {
		return used;
	}
	Some(used.into_iter().flatten().chain(recorded::side(samples)).collect())
}

/// What counting a benchmark found: each counter's share of a call, of the calling thread alone,
/// or, when `every_thread`, of every thread, the median of [`SAMPLES`] counts with their least and
/// most.
struct Counted {
	measures: Vec<Measure>,
	every_thread: bool,
}

/// How a benchmark's counter passes run.
#[derive(Clone, Copy)]
struct Counting<'a> {
	/// The CPUs each pass runs on.
	cpus: &'a [usize],
	/// The library each pass runs under, where one counts threads.
	preload: Option<&'a Path>,
	/// How many calls each pass counts over.
	iterations: u64,
	/// What each call processes, as the timed process declared it, which each pass must too.
	throughput: Option<metrics::Throughput>,
	/// Whether the timed samples saw another thread run.
	threaded: bool,
}

/// Counts `job`'s benchmark with `perf`'s counters as `how` says, its output under `dir`: with
/// counters every thread inherits when its samples saw another thread run, or once a count of the
/// calling thread's counters sees one, whose work they miss. Counted by every thread, what the
/// scheduler runs beside a call moves the count, so it counts [`SAMPLES`] times.
fn count(job: &Job, perf: &perf::Perf, how: Counting, dir: &Work) -> Result<(Counted, Option<String>), String> {
	let command = job.command();
	// Stage once for the whole counter pass. Every round must count the same executable, even if
	// another cargo build relinks the working-tree target while samples are being collected.
	let staged = crate::Launch::native(&command, &dir.job("count-exe"), Some(&job.owned))?;
	if !how.threaded
		&& let Some((values, libc)) = counted(job, &staged, &perf.events, how, &dir.job("count"), false)?
	{
		let measures = perf::measures(&perf.events, &values, how.iterations);
		let every_thread = false;
		return Ok((Counted { measures, every_thread }, libc));
	}
	let mut rounds = Vec::new();
	let mut libcs: Vec<(String, Option<String>)> = Vec::new();
	for round in 1..=SAMPLES {
		let label = format!("{} (every thread, count {round})", job.label);
		let (values, libc) = counted(
			job,
			&staged,
			&perf.events,
			how,
			&dir.job(format!("threads-{round}")),
			true,
		)?
		.expect("counters every thread inherits count a threaded call");
		rounds.push(perf::measures(&perf.events, &values, how.iterations));
		libcs.push((label, libc));
	}
	let libc = crate::fingerprint::require_single_libc(
		libcs.iter().map(|(label, libc)| (label.as_str(), libc.as_deref())),
		cfg!(target_os = "linux"),
	)?;
	let measures = crate::summarize(&rounds).map_err(|err| format!("{}: {err}", job.label))?;
	Ok((
		Counted {
			measures,
			every_thread: true,
		},
		libc,
	))
}

/// What `calls` took, at timing's median of `call` nanoseconds each.
fn timed(calls: u64, call: f64) -> Duration {
	Duration::from_secs_f64(calls as f64 * call / 1e9)
}

/// How a benchmark's profile runs.
#[derive(Clone, Copy)]
struct Profiling<'a> {
	sampling: &'a perf::Sampling,
	/// The CPUs its times took, which it samples on.
	cpus: &'a [usize],
	/// The library its process runs under, as a timed one does.
	preload: &'a Path,
	/// The iterations each of its samples takes, as each timed one did.
	iterations: u64,
	/// The side's median nanoseconds a call, as timing found.
	call: f64,
}

/// A profile's samples, as [`sample`] hands them to be resolved.
pub(crate) struct Taken<'a> {
	pub samples: &'a crate::sampling::Samples,
	/// The process's `/proc/<pid>/maps`.
	pub maps: &'a str,
	/// What its clock brackets: `sample`, a sample's calls at once, or `call`, each call alone.
	pub window: &'a str,
	/// How many calls its samples took, and what they took at timing's median call.
	pub calls: u64,
	pub timed: Duration,
	/// The cycles each sample stands for.
	pub period: u64,
	/// Whether another thread ran beside the benchmark.
	pub threaded: bool,
}

/// Why a profile failed: the kernel throttled its sampling, which a coarser period may avoid, or
/// anything else, which none would.
#[derive(Debug, PartialEq)]
enum Failure {
	Throttled(String),
	Other(String),
}

impl From<String> for Failure {
	fn from(err: String) -> Self {
		Self::Other(err)
	}
}

/// Runs `attempt` at each of `periods` in turn, coarser while the kernel throttles its sampling:
/// what it found at the first that took. Always falls back to the coarsest period in `perf::PERIODS`
/// if `periods` is empty, and fails closed when even the coarsest is throttled, since omitting the
/// throttled stretches skews the shares.
fn backoff<T>(periods: &[u64], mut attempt: impl FnMut(u64) -> Result<T, Failure>) -> Result<T, String> {
	let periods = if periods.is_empty() {
		&perf::PERIODS[perf::PERIODS.len() - 1..]
	} else {
		periods
	};
	for (at, &period) in periods.iter().enumerate() {
		match attempt(period) {
			Ok(found) => return Ok(found),
			Err(Failure::Throttled(err)) if at + 1 == periods.len() => {
				return Err(format!("{err}, even every {period} cycles"));
			}
			Err(Failure::Throttled(_)) => {}
			Err(Failure::Other(err)) => return Err(err),
		}
	}
	unreachable!("periods is always non-empty and the last entry returns")
}

/// Samples `job`'s benchmark as `how` says, its output under `dir`, in a timed process of its own
/// whose clock starts and stops the sampling, and what `resolve` makes of the samples. Fails for a
/// benchmark that times itself, whose calls may hold work its time leaves out, or one that took no
/// samples.
fn sample<T>(
	job: &Job,
	how: Profiling,
	dir: &Work,
	resolve: impl FnOnce(&Taken) -> Result<T, String>,
) -> Result<T, Failure> {
	#[cfg(target_os = "linux")]
	{
		// Kept until its symbols are resolved, and removed however the profile ends.
		let (mut command, _copied) = Process::command(job, Some(how.cpus), Some(how.preload), dir, true)?;
		let armed = crate::sampling::arm(&mut command, how.sampling, how.cpus)?;
		let mut process = Process::start(&job.label, command, None, dir)?;
		let sampler = how.sampling.sampler;
		let mut rings = armed.rings(process.child.inner.id())?;
		let window = process.window();
		if window.is_own() {
			process.finish()?;
			return Err(Failure::Other(format!(
				"{} times itself, so its samples could hold work its time leaves out: swole inspect --native samples \
				 only what swole's clock brackets",
				job.label
			)));
		}
		// A sample to warm up, as timing's calibration does, which the profile drops with setup's.
		let mut warmup = crate::sampling::Samples::new(sampler);
		process.sample_while(how.iterations, |fd| rings.wait(fd, &mut warmup))?;
		rings.drain(&mut warmup)?;
		// Where the scheduling check starts, so a perf session that held the PMU only during the
		// warm-up neither fails the profile nor hides a later one.
		let warm = rings.times()?;
		let started = Instant::now();
		let mut calls = 0;
		let mut samples = crate::sampling::Samples::new(sampler);
		// A throttled profile is retried at a coarser period, so sampling on would only waste its time.
		while samples.count() < INSPECTED && samples.throttled == 0 && started.elapsed() < INSPECT_WALL {
			process.sample_while(how.iterations, |fd| rings.wait(fd, &mut samples))?;
			rings.drain(&mut samples)?;
			calls += how.iterations;
		}
		let path = format!("/proc/{}/maps", process.child.inner.id());
		let maps = std::fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
		let threaded = process.threaded;
		process.finish()?;
		// An event the PMU left off for a while, as another holding its precise sampling would,
		// took no samples then, though the kernel reports none lost.
		match rings.scheduled(&warm)? {
			Some(share) if share < 1.0 => {
				return Err(Failure::Other(format!(
					"{}: the PMU sampled it for only {:.1}% of the time its sampling was on, as when another perf \
					 event holds {}, so its profile is incomplete",
					job.label,
					share * 100.0,
					sampler.name()
				)));
			}
			Some(_) => {}
			None => return Err(Failure::Other(format!("{}: its sampling never started", job.label))),
		}
		// A missed sample skews the shares toward the functions still represented. A throttled
		// profile can retry with a coarser period, whose interrupts come slower.
		let failure = if samples.throttled > 0 {
			Failure::Throttled
		} else {
			Failure::Other
		};
		if samples.lost > 0 || samples.throttled > 0 {
			return Err(failure(format!(
				"{}: the kernel dropped {} samples and stopped sampling {} times while profiling it, so its profile \
				 is incomplete: its interrupts took too long, as kernel.perf_event_max_sample_rate shows",
				job.label, samples.lost, samples.throttled
			)));
		}
		// A ring that filled, though read as it filled, may have dropped samples the kernel had no
		// later room to say it dropped.
		if samples.filled > 0 {
			return Err(Failure::Other(format!(
				"{}: a sample of {} calls filled a CPU's ring buffer faster than swole read it while profiling it, so its profile may be incomplete",
				job.label, how.iterations
			)));
		}
		if samples.count() == 0 {
			return Err(Failure::Other(format!(
				"{}: profiling its calls for {} ms took no samples",
				job.label,
				timed(calls, how.call).as_millis()
			)));
		}
		let profile = resolve(&Taken {
			samples: &samples,
			maps: &maps,
			window: window.name(),
			calls,
			timed: timed(calls, how.call),
			period: how.sampling.attr.sample_period,
			threaded,
		})?;
		Ok(profile)
	}
	#[cfg(not(target_os = "linux"))]
	{
		let _ = (job, how, dir, resolve);
		unreachable!("sampling is Linux's")
	}
}

/// What `swole inspect --native` samples of `job`'s benchmark, run on `cpu` under `preload`, its
/// output under `dir`: timed alone first, as `bench` times it, then sampled with `sampling` until it
/// holds [`INSPECTED`] samples, at a coarser period while the kernel throttles it, which `resolve`
/// makes something of while the executable they ran is there to read.
pub(crate) fn inspect<T>(
	job: &Job,
	sampling: &perf::Sampling,
	periods: &[u64],
	cpu: usize,
	preload: &Path,
	dir: &Work,
	mut resolve: impl FnMut(&Taken) -> Result<T, String>,
) -> Result<T, String> {
	let cpus = [cpu];
	let mut process = Process::spawn(job, Some(&cpus), Some(preload), &dir.job("time"))?;
	if process.window().is_own() {
		process.finish()?;
		return Err(format!(
			"{} times itself, so its samples could hold work its time leaves out: swole inspect --native samples only what swole's clock brackets",
			job.label
		));
	}
	let Single { time, .. } = time_one(&mut process)?;
	process.finish()?;
	let how = Profiling {
		sampling,
		cpus: &cpus,
		preload,
		iterations: time.iterations,
		call: time.nanos,
	};
	backoff(periods, |period| {
		sample(
			job,
			Profiling {
				sampling: &sampling.every(period),
				..how
			},
			&dir.job("profile"),
			&mut resolve,
		)
	})
}

/// What one count read: each counter's value, and the benchmark's libc.
type Count = (Vec<u64>, Option<String>);

/// Counts `job`'s benchmark once with `events`, in a process of its own under `dir`: each counter's
/// value over the harness's counted sample of `how`'s iterations, and the benchmark's libc, or
/// none when another thread ran beside counters of the calling thread alone, which miss its work.
fn counted(
	job: &Job,
	staged: &crate::Launch,
	events: &[perf::Event],
	how: Counting,
	dir: &Work,
	every_thread: bool,
) -> Result<Option<Count>, String> {
	let Counting {
		cpus,
		preload,
		iterations,
		throughput,
		..
	} = how;
	std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
	let file = |name: &str| {
		std::fs::File::create(dir.join(name)).map_err(|e| format!("cannot create {}: {e}", dir.join(name).display()))
	};
	let mut command = staged.command(&job.command());
	command.env(protocol::ITERATIONS, iterations.to_string());
	perf::launch(&mut command, cpus, events, every_thread);
	// Bench keeps ASLR and unpadded stacks; preload threads.so without 1 MiB padding.
	let env = match preload {
		Some(preload) => crate::environment(&command, preload),
		None => crate::launched(&command),
	};
	command
		.env_clear()
		.envs(env)
		.stdin(Stdio::null())
		.stdout(file("stdout")?)
		.stderr(file("stderr")?);
	let status = Child::spawn_grouped(&mut command)
		.and_then(|mut child| child.wait())
		.map_err(|e| format!("cannot run {}: {e}", job.label))?;
	if !status.success() {
		return Err(format!(
			"{} failed counting ({status}){}; its output is in {}",
			job.label,
			crate::reason(&dir.join("stderr")),
			dir.kept()
		));
	}
	let path = dir.join("stdout");
	let text = crate::printed(&path)?;
	let mut declared = BTreeMap::new();
	let readings = perf::readings(&text, events.len(), &mut declared).map_err(|err| format!("{}: {err}", job.label))?;
	let declared = job.expect.as_ref().and_then(|name| declared.get(name).copied());
	if declared != throughput {
		return Err(format!(
			"{} declared another throughput (or none) counting than timing; its output is in {}",
			job.label,
			dir.kept()
		));
	}
	let reading = match readings.as_slice() {
		[] => {
			return Err(format!(
				"{} printed no count; its output is in {}",
				job.label,
				dir.kept()
			));
		}
		[reading] => reading,
		_ => {
			return Err(format!(
				"{} counted more than one benchmark; its output is in {}",
				job.label,
				dir.kept()
			));
		}
	};
	if reading.threaded && !every_thread {
		return Ok(None);
	}
	let libc = crate::fingerprint::require_single_libc(
		[(job.label.as_str(), reading.libc.as_deref())],
		cfg!(target_os = "linux"),
	)?;
	Ok(Some((reading.values.clone(), libc)))
}

/// Jobs by the [`cargo::key`] of the benchmark each runs, which [`cargo::discover`] keeps unique. The
/// job keeps the name its harness answers to.
fn by_name(jobs: Vec<Job>) -> BTreeMap<String, Job> {
	jobs.into_iter()
		.map(|job| {
			let name = job.expect.as_deref().expect("a Cargo job names its benchmark");
			(cargo::key(name), job)
		})
		.collect()
}

/// Which side a time is of.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Which {
	Base,
	Head,
}

impl Which {
	fn name(self) -> &'static str {
		match self {
			Which::Base => "base",
			Which::Head => "head",
		}
	}
}

#[cfg(test)]
mod fixtures;
#[cfg(test)]
mod test;
