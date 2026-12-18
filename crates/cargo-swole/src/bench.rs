//! Times of the working tree's benchmarks, each alone or paired with a base commit's when their
//! timers match: a sample of one beside a sample of the other, in an order drawn anew for each
//! pair, so host load that drifts or recurs biases neither side. Load still widens the change's interval.
//! Beside each time, what the process used over its samples, and the basic perf counters the
//! host lets swole open, a call's share of each, counted in processes of their own.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Stdio};
use std::time::{Duration, Instant};

use serde_json::Number;

use crate::compare::Checkout;
use crate::fingerprint::Native;
use crate::{Job, Measure, Mode, Options, SAMPLES, cargo, metrics, missing, perf, work};

/// How long a sample's timed part aims to take: long enough that the clock's reads and its
/// resolution vanish in it, short enough that a pair's two samples see the same host and that a
/// preemption spoils few samples, which the median then leaves out.
const SLICE: Duration = Duration::from_millis(1);

/// How long a whole sample may take before its timed part fills a slice, as when steps or inputs
/// built between calls take far longer than the calls.
const WALL: Duration = Duration::from_millis(50);

/// How long a benchmark's samples take at least, both sides of a pair together, before an interval
/// may stop them: long enough that drift or periodic load on the host still has a chance to show.
const FLOOR: Duration = Duration::from_millis(100);

/// How long a benchmark's samples take at most, both sides of a pair together, however wide their
/// interval is, so a noisy benchmark cannot stall a run.
const CAP: Duration = Duration::from_secs(3);

/// The fewest samples, or pairs, a benchmark takes however long they take, which the cap does not
/// cut short: enough for [`ALPHA`]'s interval around their median to leave out the extremes on
/// each side.
const MIN_SAMPLES: usize = 10;

/// How tight a lone side's median interval must be to stop its samples, as half its width in logs,
/// which is about a fraction of the median: 2%.
const TIGHT: f64 = 0.02;

/// How long the first `MIN_SAMPLES` may take for a benchmark to be given more: ten samples leave an
/// interval as wide as their range, so a benchmark whose ten take this long stops there rather than
/// sample for three times as long to a range that is no tighter.
const SLOW: Duration = Duration::from_secs(1);

/// How many times the samples are tested: at `MIN_SAMPLES` and each doubling of that after, once
/// they have taken the floor, so that a check before it tests nothing and spends none.
const CHECKPOINTS: usize = 8;

/// The significance each interval is computed at: the 5% of a 95% interval shared by every look
/// at the samples, one a checkpoint and one when the cap stops them, so that the interval at
/// whichever look stops them, and every one a report prints, holds the median with 95% confidence
/// or more however many looks came before it. A fixed interval peeked at after each sample would
/// stop on a fluke far more often than 5%.
pub(crate) const ALPHA: f64 = 0.05 / (CHECKPOINTS + 1) as f64;

/// The most iterations one sample takes: a benchmark that runs these in under a slice does
/// nothing the clock can see.
const MAX_ITERATIONS: u64 = 1 << 40;

/// What a timed harness target prints, alone on a line, before each sample's nanoseconds.
const SAMPLE: &str = "swole sample ";

/// What a timed harness target prints before the wall clock its sample's rusage covers.
const WALL_CLOCK: &str = "swole wall ";

/// How many bytes each timed process's arguments and environment are padded to: room for a dev
/// shell's several hundred KiB, under the 1 MiB macOS takes in all, its own strings among them.
pub(crate) const LAUNCH: usize = 960 * 1024;

/// How many processes of each side a paired benchmark times, each from its own copy of its
/// executable: where a process lands, such as its executable's pages, its stack, and its heap,
/// moves a short benchmark by up to 15% now and then, and a pair of processes alone would carry that
/// into the whole change.
const REPLICAS: usize = 4;

/// The unit every time is in.
const UNIT: &str = "ns";

/// What a timed harness target prints before its first sample, naming what its clock brackets:
/// `sample`, `call <reasons>`, or `own`.
const TIMING_WINDOW: &str = "swole window ";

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
	let clock_resolution_ns = clock_resolution_ns()?;
	if cfg!(target_os = "linux") {
		eprint!("{}", crate::indent(&native.host.describe()));
	}
	if cfg!(target_os = "linux")
		&& let Err(why) = &native.host.perf
	{
		eprintln!("swole: no perf counters, since {why}: timing by wall clock, with rusage");
	}
	// Each timed process's arguments and environment are padded, which the stack limit must hold.
	#[cfg(target_os = "linux")]
	crate::fits(
		&std::fs::read_to_string("/proc/self/limits").map_err(|e| format!("cannot read /proc/self/limits: {e}"))?,
		LAUNCH,
	)?;
	let perf = native.host.perf.as_ref().ok();
	// Both timed and counting passes run under the preload built to count threads alone when perf
	// is available, which detects even short-lived workers spawned and joined inside a timed sample
	// or counter pass while keeping the host's clock and randomness untouched.
	let preload = perf.map(|_| crate::preload::threads()).transpose()?;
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
			Some(by_name(cargo::jobs(&checkout.dir, &cargo::Build { args: &cargo })?))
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
	let after = match head {
		Some(cargo) => {
			eprintln!("swole: building the working tree");
			by_name(cargo::jobs(Path::new("."), &cargo::Build { args: &cargo })?)
		}
		None => {
			eprintln!("swole: the working tree has nothing the cargo args select, so times none");
			BTreeMap::new()
		}
	};
	let empty = BTreeMap::new();
	let base_jobs = before.as_ref().unwrap_or(&empty);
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
		eprintln!(
			"swole: no allocation counts, since swole's allocation interposer runs on x86_64 Linux and macOS alone"
		);
	}
	let work = work(Path::new("."))?;
	let spawn = |job: &Job, cpus: Option<&[usize]>, dir: &Path| Process::spawn(job, cpus, preload.as_deref(), dir);
	let mut coin = Coin::seeded();
	let mut times = BTreeMap::new();
	// Each benchmark's other measures, by side: the base's, then the head's.
	let mut details: [BTreeMap<String, Vec<Measure>>; 2] = Default::default();
	// The size of the code each benchmark's executable holds, by side, which `--report` records.
	let mut texts: [BTreeMap<String, u64>; 2] = Default::default();
	let mut sizes: [crate::inspect::Texts; 2] = Default::default();
	// Each paired benchmark's changes its paired timing gives, by measure: each recorded count's,
	// and its throughput's.
	let mut changes: BTreeMap<String, BTreeMap<String, metrics::Paired>> = BTreeMap::new();
	// The benchmarks beside which another thread ran, on either side, whose counters, when the
	// host has them, every thread inherited.
	let mut threaded = std::collections::BTreeSet::new();
	// The benchmarks whose counters every thread inherited, on either side.
	let mut every = std::collections::BTreeSet::new();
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
		// Whether another thread first ran after the first call, which picks the CPUs, so both
		// sides time and count again over the wider ones rather than serialized on one.
		let mut widen = false;
		// Each side that saw another thread on the narrow attempt, which the wider one counts as
		// threaded even if its conditional worker happens not to run there.
		let mut saw_worker = [false; 2];
		let libcs_before = libcs.len();
		let (timed, declared, watched) = loop {
			let dir = work.join(if widen {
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
					let spawn_pair = |cpus: Option<&[usize]>| -> Result<[Vec<Process>; 2], String> {
						let side =
							|which: Which, job| Process::replicas(&dir.join(which.name()), |dir| spawn(job, cpus, dir));
						let base = side(Which::Base, base)?;
						match side(Which::Head, head) {
							Ok(head) => Ok([base, head]),
							Err(err) => {
								// Reaped before the head's error returns, which explains the run's failure.
								let _ = Process::finish_all(base);
								Err(err)
							}
						}
					};
					let mut cpus = first;
					let [mut base, mut head] = spawn_pair(cpus.as_deref())?;
					if narrow(
						spreading.as_deref(),
						reservation.as_ref(),
						&name,
						widen || base.iter().chain(&head).any(|process| process.threaded),
					) {
						// Every one reaped, even when one fails, before the narrow ones start.
						Process::finish_all(base).and(Process::finish_all(head))?;
						spreading = None;
						cpus = exclusive.clone();
						[base, head] = spawn_pair(cpus.as_deref())?;
					}
					let declared = [base[0].throughput, head[0].throughput];
					let sampled = (|| {
						alike(
							&name,
							[&base, &head].map(|side| {
								side.iter()
									.map(|process| (process.timer, process.throughput, process.window()))
									.collect()
							}),
						)?;
						if base[0].timer != head[0].timer {
							let before = time_one(&mut base[0])?;
							let after = time_one(&mut head[0])?;
							return Ok((
								Times::Unlike {
									base: before.time,
									head: after.time,
								},
								[before.used, after.used],
							));
						}
						let windows = (base[0].window(), head[0].window());
						let (iterations, pairs) =
							paired(&mut base, &mut head, &mut coin, windows, clock_resolution_ns)?;
						let nanos: Vec<_> = pairs.iter().map(|(b, h)| (b.nanos, h.nanos)).collect();
						// A zero sample cuts sampling short, before the usage estimates have enough samples.
						let timed = Times::pairs(base[0].timer, windows, iterations, &nanos, clock_resolution_ns)
							.map_err(|err| format!("{name}: {err}"))?;
						let used = [
							measured(pairs.iter().map(|(b, _)| b), iterations),
							measured(pairs.iter().map(|(_, h)| h), iterations),
						];
						let totals: Vec<_> = pairs.iter().map(|(b, h)| (&b.recorded, &h.recorded)).collect();
						changes.insert(name.clone(), crate::recorded::paired(&totals, iterations, declared));
						Ok::<_, String>((timed, used))
					})();
					let threaded = [&base, &head].map(|side| side.iter().any(|process| process.threaded));
					for (side, processes) in [("base", &mut base), ("head", &mut head)] {
						for process in processes.iter_mut() {
							libcs.push((format!("{name} ({side})"), process.libc.take()));
						}
					}
					let finished = Process::finish_all(base).and(Process::finish_all(head));
					let (timed, used) = sampled?;
					finished?;
					(timed, used, threaded, declared, cpus)
				}
				(base, head) => {
					let (side, job) = match (base, head) {
						(Some(base), None) => (Which::Base, base),
						(None, Some(head)) => (Which::Head, head),
						_ => unreachable!("every name is one side's"),
					};
					let mut cpus = first;
					let mut process = spawn(job, cpus.as_deref(), &dir.join(side.name()))?;
					if narrow(
						spreading.as_deref(),
						reservation.as_ref(),
						&name,
						widen || process.threaded,
					) {
						process.finish()?;
						spreading = None;
						cpus = exclusive.clone();
						process = spawn(job, cpus.as_deref(), &dir.join(side.name()))?;
					}
					let sampled = time_one(&mut process);
					let side_threaded = process.threaded;
					libcs.push((name.clone(), process.libc.take()));
					let declared = process.throughput;
					let finished = process.finish();
					let Single { time, used } = sampled?;
					finished?;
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
			let mut watched = true;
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
							&dir.join(side.name()),
						)?;
						libcs.push((format!("{name} ({} counters)", side.name()), count_libc));
						if counted.every_thread {
							threaded.insert(name.clone());
							every.insert(name.clone());
							saw_worker[i] = true;
						}
						counted.measures
					}
					None => {
						watched = false;
						Vec::new()
					}
				};
				if let Some(heap) = &heap
					&& let crate::heap::Allocs::Counted { measures: allocs } = crate::heap::measure(
						job,
						crate::heap::Pass {
							library: heap,
							cpus: cpus.as_deref().or(perf.map(|perf| &perf.pmu.cpus[..])),
						},
						declared[i],
						&dir.join(side.name()),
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
					if time.timer == Timer::Wall {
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
			break (timed, declared, watched);
		};
		// A paired rate changes as the work each call does over the paired time ratio, which the
		// time's own change is, rather than as its sides' medians do. When the time verdict itself
		// is unresolved, mark the paired throughput change `unresolved` so `metrics::details` does
		// not fall back to an unlabelled side-median shift.
		if let (
			Times::Both {
				ratio,
				base: time,
				verdict,
				..
			},
			[Some(base), Some(head)],
		) = (&timed, declared)
			&& time.timer == Timer::Wall
			&& let Some(scale) = head.scale(base)
		{
			let paired = if matches!(verdict, Verdict::Unresolved(_)) {
				metrics::Paired {
					change: "unresolved".to_owned(),
					held: false,
				}
			} else {
				metrics::Paired::rate(scale / ratio.value - 1.0)
			};
			changes
				.entry(name.clone())
				.or_default()
				.insert("throughput".to_owned(), paired);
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
		} else if watched {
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
	std::fs::remove_dir_all(&work).map_err(|e| format!("cannot remove {}: {e}", work.display()))?;
	let [base_native, head_native] = rustflags.each_ref().map(|flags| native.with_rustflags(flags));
	let [base_host, head_host] = [&base_native, &head_native].map(Native::label);
	print!("{}", crate::fingerprint_line(&head_host));
	let paired = checkout.is_some();
	let environment_changed = base_host != head_host;
	let (rendered, order) = table(&times, paired, &details, environment_changed);
	print!("{rendered}");
	print!("{}", unresolved_note(&times, clock_resolution_ns));
	if !every.is_empty() {
		let names: Vec<&str> = every.iter().map(String::as_str).collect();
		println!(
			"\nOther threads ran beside {}, so bench counted every thread with counters each inherits, each counter the median of \
			 {SAMPLES} counts, with their least and most ({}), which the scheduler moves.",
			names.join(", "),
			metrics::SAMPLED
		);
	}
	let [base_details, head_details] = &details;
	let pick = metrics::Pick::new(order, options.all_details, paired);
	print!(
		"{}",
		metrics::details(paired.then_some(base_details), head_details, &changes, &pick)
	);
	// A standalone run's own findings; a paired run's causes say why it moved instead.
	let findings = if paired {
		BTreeMap::new()
	} else {
		findings(&times, head_details)
	};
	print!("{}", crate::diagnose::table(&findings, options.all_details));
	let sha = checkout.as_ref().map(|checkout| checkout.sha.as_str());
	if let Some(out) = &options.out {
		file(&times, &details, [&base_host, &head_host], sha)?.write(out)?;
		eprintln!("swole: wrote {}", out.display());
	}
	if let Some(path) = &options.report {
		let profiles = BenchProfiles {
			findings: &findings,
			clock_resolution_ns,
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
		report.write(path)?;
		eprintln!("swole: wrote {}", path.display());
	}
	Ok(())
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
	for sample in samples {
		let used = sample.usage?;
		total.add(&used);
		for (range, count) in [(&mut minor, used.minor_faults), (&mut major, used.major_faults)] {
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
			windows.push((used.user_ns + used.system_ns, window.as_nanos()));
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

/// What a side `used` over its timed `samples`, with what its benchmark recorded over them beside
/// it, a call's share of each.
fn measured<'a>(samples: impl Iterator<Item = &'a Sample> + Clone, iterations: u64) -> Option<Vec<Measure>> {
	let used = usage(samples.clone(), iterations);
	let recorded = crate::recorded::side(samples.map(|sample| &sample.recorded), iterations);
	if recorded.is_empty() {
		return used;
	}
	Some(used.into_iter().flatten().chain(recorded).collect())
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
fn count(job: &Job, perf: &perf::Perf, how: Counting, dir: &Path) -> Result<(Counted, Option<String>), String> {
	if !how.threaded
		&& let Some((values, libc)) = counted(job, &perf.events, how, &dir.join("count"), false)?
	{
		let measures = perf::measures(&perf.events, &values, how.iterations);
		let every_thread = false;
		return Ok((Counted { measures, every_thread }, libc));
	}
	let mut rounds = Vec::new();
	let mut libcs: Vec<(String, Option<String>)> = Vec::new();
	for round in 1..=SAMPLES {
		let label = format!("{} (every thread, count {round})", job.label);
		let (values, libc) = counted(job, &perf.events, how, &dir.join(format!("threads-{round}")), true)?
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

/// Runs `attempt` at each of `perf::PERIODS` in turn, coarser while the kernel throttles its
/// sampling: what it found at the first that took. Fails closed when even the coarsest is
/// throttled, since omitting the throttled stretches skews the shares.
fn backoff<T>(mut attempt: impl FnMut(u64) -> Result<T, Failure>) -> Result<T, String> {
	for (at, &period) in perf::PERIODS.iter().enumerate() {
		match attempt(period) {
			Ok(found) => return Ok(found),
			Err(Failure::Throttled(err)) if at + 1 == perf::PERIODS.len() => {
				return Err(format!("{err}, even every {period} cycles"));
			}
			Err(Failure::Throttled(_)) => {}
			Err(Failure::Other(err)) => return Err(err),
		}
	}
	unreachable!("the coarsest period returns")
}

/// Samples `job`'s benchmark as `how` says, its output under `dir`, in a timed process of its own
/// whose clock starts and stops the sampling, and what `resolve` makes of the samples. Fails for a
/// benchmark that times itself, whose calls may hold work its time leaves out, or one that took no
/// samples.
fn sample<T>(
	job: &Job,
	how: Profiling,
	dir: &Path,
	resolve: impl FnOnce(&Taken) -> Result<T, String>,
) -> Result<T, Failure> {
	#[cfg(target_os = "linux")]
	{
		// Kept until its symbols are resolved, and removed however the profile ends.
		let (mut command, _copied) = Process::command(job, Some(how.cpus), Some(how.preload), dir, true)?;
		let armed = crate::sampling::arm(&mut command, how.sampling, how.cpus)?;
		let mut process = Process::start(&job.label, command, None, dir)?;
		let sampler = how.sampling.sampler;
		let mut rings = armed.rings(process.child.id(), sampler)?;
		let window = process.window();
		if window == TimingWindow::Own {
			process.finish()?;
			return Err(Failure::Other(format!(
				"{} times itself, so its samples could hold work its time leaves out: swole inspect --native samples \
				 only what swole's clock brackets",
				job.label
			)));
		}
		// A sample to warm up, as timing's calibration does, which the profile drops with setup's.
		rings.during(|| process.sample(how.iterations))?.0?;
		// Where the scheduling check starts, so a perf session that held the PMU only during the
		// warm-up neither fails the profile nor hides a later one.
		let warm = rings.times()?;
		let started = Instant::now();
		let mut calls = 0;
		let mut samples = crate::sampling::Samples::new(sampler);
		// A throttled profile is retried at a coarser period, so sampling on would only waste its time.
		while samples.count() < INSPECTED && samples.throttled == 0 && started.elapsed() < INSPECT_WALL {
			let (sample, taken) = rings.during(|| process.sample(how.iterations))?;
			sample?;
			calls += how.iterations;
			samples.add(taken);
		}
		let path = format!("/proc/{}/maps", process.child.id());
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
	cpu: usize,
	preload: &Path,
	dir: &Path,
	mut resolve: impl FnMut(&Taken) -> Result<T, String>,
) -> Result<T, String> {
	let cpus = [cpu];
	let mut process = Process::spawn(job, Some(&cpus), Some(preload), &dir.join("time"))?;
	let timed = time_one(&mut process);
	let finished = process.finish();
	let Single { time, .. } = timed?;
	finished?;
	let how = Profiling {
		sampling,
		cpus: &cpus,
		preload,
		iterations: time.iterations,
		call: time.nanos,
	};
	backoff(|period| {
		sample(
			job,
			Profiling {
				sampling: &sampling.every(period),
				..how
			},
			&dir.join("profile"),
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
	events: &[perf::Event],
	how: Counting,
	dir: &Path,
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
	let mut command = job.command();
	perf::launch(&mut command, cpus, events, every_thread);
	command.env(perf::ITERATIONS, iterations.to_string());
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
	let status = command.status().map_err(|e| format!("cannot run {}: {e}", job.label))?;
	if !status.success() {
		return Err(format!(
			"{} failed counting ({status}){}; its output is in {}",
			job.label,
			crate::reason(&dir.join("stderr")),
			dir.display()
		));
	}
	let path = dir.join("stdout");
	let text = crate::printed(&path)?;
	let declared = metrics::Throughput::declared(&text).map_err(|err| format!("{}: {err}", job.label))?;
	let declared = job.expect.as_ref().and_then(|name| declared.get(name).copied());
	if declared != throughput {
		return Err(format!(
			"{} declared another throughput (or none) counting than timing; its output is in {}",
			job.label,
			dir.display()
		));
	}
	let readings = perf::readings(&text, events.len()).map_err(|err| format!("{}: {err}", job.label))?;
	let reading = match readings.as_slice() {
		[] => {
			return Err(format!(
				"{} printed no count; its output is in {}",
				job.label,
				dir.display()
			));
		}
		[reading] => reading,
		_ => {
			return Err(format!(
				"{} counted more than one benchmark; its output is in {}",
				job.label,
				dir.display()
			));
		}
	};
	let libc = reading
		.libc
		.as_deref()
		.map(crate::fingerprint::validate_libc_record)
		.transpose()?;
	if reading.threaded && !every_thread {
		return Ok(None);
	}
	let libc =
		crate::fingerprint::require_single_libc([(job.label.as_str(), libc.as_deref())], cfg!(target_os = "linux"))?;
	Ok(Some((reading.values.clone(), libc)))
}

/// Jobs by the [`cargo::key`] of the benchmark each runs, which [`cargo::jobs`] keeps unique. The
/// job keeps the name its harness answers to.
fn by_name(jobs: Vec<Job>) -> BTreeMap<String, Job> {
	jobs.into_iter()
		.map(|job| {
			let name = job.expect.as_deref().expect("a Cargo job names its benchmark");
			(cargo::key(name), job)
		})
		.collect()
}

/// The benchmarks of `names` whose `key` one of `wanted` has, or all without `wanted`, failing
/// naming each wanted benchmark none is.
fn select(
	mut names: BTreeSet<String>,
	wanted: Option<&BTreeSet<String>>,
	key: fn(&str) -> String,
) -> Result<BTreeSet<String>, String> {
	if let Some(wanted) = wanted {
		missing(wanted, |name| names.contains(&key(name)))?;
		let wanted: BTreeSet<String> = wanted.iter().map(|name| key(name)).collect();
		names.retain(|name| wanted.contains(name));
	}
	Ok(names)
}

/// One sample of one side.
#[derive(Clone, Debug)]
struct Sample {
	/// What the benchmark's timed part took.
	nanos: u64,
	/// What the request took in all, steps and setup between calls included.
	wall: Duration,
	/// What the process used over the sample, and the wall clock that covers, when its harness says.
	usage: Option<perf::Usage>,
	window: Option<Duration>,
	/// What each of the benchmark's counters recorded over the sample's calls.
	recorded: crate::recorded::Totals,
}

/// A benchmark set up in a process of one side, which runs a sample when asked.
trait Side {
	fn sample(&mut self, iterations: u64) -> Result<Sample, String>;
}

/// The iterations each sample takes: doubled from one until the timed part of a sample of either
/// side takes a slice, or the whole sample its most. The samples it takes warm both sides up, and
/// are dropped.
fn calibrate(sides: &mut [&mut dyn Side]) -> Result<u64, String> {
	let mut iterations = 1;
	loop {
		let mut full = false;
		for side in sides.iter_mut() {
			let sample = side.sample(iterations)?;
			full |= Duration::from_nanos(sample.nanos) >= SLICE || sample.wall >= WALL;
		}
		if full {
			return Ok(iterations);
		}
		if iterations >= MAX_ITERATIONS {
			return Err(format!(
				"{iterations} iterations took under {} ms: the benchmark does nothing the clock sees",
				SLICE.as_millis()
			));
		}
		iterations *= 2;
	}
}

/// Takes what `take` returns, each with the wall it took and its logarithm, a time's or a pair's
/// ratio, until `is_settled` returns `true` at a checkpoint after the floor, or until the cap or,
/// short of that, [`MIN_SAMPLES`], from the first checkpoint on, which none of those stops cuts
/// short. A sample of no time has a log that is not finite, which stops them for whoever reads the
/// samples to refuse by the benchmark's name.
fn until<T>(
	mut is_settled: impl FnMut(&[T], &[f64]) -> bool,
	mut take: impl FnMut() -> Result<(T, Duration, f64), String>,
) -> Result<Vec<T>, String> {
	let mut taken = Vec::new();
	let mut logs = Vec::new();
	let mut spent = Duration::ZERO;
	let (mut looks, mut next) = (0, MIN_SAMPLES);
	loop {
		let (item, wall, log) = take()?;
		spent += wall;
		taken.push(item);
		if !log.is_finite() {
			return Ok(taken);
		}
		logs.push(log);
		if taken.len() < MIN_SAMPLES {
			continue;
		}
		if spent >= CAP {
			return Ok(taken);
		}
		if looks < CHECKPOINTS && taken.len() == next {
			next *= 2;
			if spent >= FLOOR {
				looks += 1;
				if is_settled(&taken, &logs) || (taken.len() == MIN_SAMPLES && spent >= SLOW) {
					return Ok(taken);
				}
			}
		}
	}
}

/// Whether the interval around the median of `logs` is tight, or, when `judged`, decides its
/// verdict: past 2% of no change, or wholly within it, so pairs never stop on an interval that
/// straddles the threshold and more pairs could still flag.
fn settled(logs: &[f64], judged: bool) -> bool {
	let interval = Estimate::median(logs.to_vec(), ALPHA);
	if judged {
		let ratio = interval.map(f64::exp);
		return Verdict::of(ratio) != Verdict::Unchanged || ratio.within_practical();
	}
	(interval.upper - interval.lower) / 2.0 <= TIGHT
}

/// Whether paired samples have settled: stops at the first checkpoint after the floor when the
/// pair is already unresolved (mixed windows or a per-call window near clock resolution), so it
/// never spends the full [`CAP`] chasing a directional verdict it will withhold.
fn paired_settled(
	pairs: &[(Sample, Sample)],
	logs: &[f64],
	iterations: u64,
	(base_window, head_window): (TimingWindow, TimingWindow),
	clock_resolution_ns: f64,
) -> bool {
	if matches!(
		(base_window, head_window),
		(TimingWindow::Sample, TimingWindow::Call(_)) | (TimingWindow::Call(_), TimingWindow::Sample)
	) {
		return true;
	}
	if matches!(
		(base_window, head_window),
		(TimingWindow::Call(_), TimingWindow::Call(_))
	) {
		let base = pairs.iter().map(|(b, _)| b.nanos as f64 / iterations as f64).collect();
		let head = pairs.iter().map(|(_, h)| h.nanos as f64 / iterations as f64).collect();
		let base_med = Estimate::median(base, ALPHA).value;
		let head_med = Estimate::median(head, ALPHA).value;
		if Verdict::unresolved_reason(base_window, head_window, base_med, head_med, clock_resolution_ns).is_some() {
			return true;
		}
	}
	settled(logs, true)
}

/// Samples `side` alone until its time is known well enough.
fn alone(side: &mut dyn Side) -> Result<(u64, Vec<Sample>), String> {
	let iterations = calibrate(&mut [&mut *side])?;
	let samples = until(
		|_, logs| settled(logs, false),
		|| {
			let sample = side.sample(iterations)?;
			let log = (sample.nanos as f64 / iterations as f64).ln();
			let wall = sample.wall;
			Ok((sample, wall, log))
		},
	)?;
	Ok((iterations, samples))
}

/// The measurements of a benchmark timed independently of its counterpart, if any.
struct Single {
	time: Time,
	used: Option<Vec<Measure>>,
}

/// Times one side independently and summarizes its samples.
fn time_one(side: &mut Process) -> Result<Single, String> {
	let (iterations, samples) = alone(side)?;
	let nanos =
		each(iterations, samples.iter().map(|sample| sample.nanos)).map_err(|err| format!("{}: {err}", side.label))?;
	Ok(Single {
		time: Time::median(side.timer, side.window(), iterations, nanos),
		used: measured(samples.iter(), iterations),
	})
}

/// Samples `base` and `head`, as many processes of each, in pairs, in an order `coin` draws anew
/// for each, until their change is known well enough: the iterations each sample took, and each
/// pair, the base's first. Pair `i` takes base process `i mod n` and head process `i + i / n mod n`,
/// so each process takes as many pairs as any other and, every `n²` pairs, pairs with each of the
/// other side's: one that landed badly moves a minority of the pairs, which the median leaves out,
/// rather than every one.
fn paired<B: Side, H: Side>(
	base: &mut [B],
	head: &mut [H],
	coin: &mut Coin,
	windows: (TimingWindow, TimingWindow),
	clock_resolution_ns: f64,
) -> Result<(u64, Vec<(Sample, Sample)>), String> {
	let n = base.len();
	assert!(n > 0 && head.len() == n, "each side has as many processes");
	let iterations = {
		let mut all: Vec<&mut dyn Side> = base
			.iter_mut()
			.map(|side| side as &mut dyn Side)
			.chain(head.iter_mut().map(|side| side as &mut dyn Side))
			.collect();
		calibrate(&mut all)?
	};
	let mut index = 0;
	let pairs = until(
		|pairs, logs| paired_settled(pairs, logs, iterations, windows, clock_resolution_ns),
		|| {
			let (base, head) = (&mut base[index % n], &mut head[(index + index / n) % n]);
			index += 1;
			let (b, h) = if coin.flip() {
				let b = base.sample(iterations)?;
				(b, head.sample(iterations)?)
			} else {
				let h = head.sample(iterations)?;
				(base.sample(iterations)?, h)
			};
			let log = (h.nanos as f64 / b.nanos as f64).ln();
			let wall = b.wall + h.wall;
			Ok(((b, h), wall, log))
		},
	)?;
	Ok((iterations, pairs))
}

/// Fails unless every process of each side declared the timer, window, and throughput its first
/// did, as processes of one executable do: a pair of unlike ones would time apart what no side
/// changed.
fn alike(name: &str, sides: [Vec<(Timer, Option<metrics::Throughput>, TimingWindow)>; 2]) -> Result<(), String> {
	if sides
		.iter()
		.any(|side| side.iter().any(|declared| Some(declared) != side.first()))
	{
		return Err(format!(
			"{name}: processes of one executable declared unlike timers, windows, or throughputs"
		));
	}
	Ok(())
}

/// A stream of fair coin flips: xorshift64*, enough to order a pair, seeded apart in every run
/// so no order recurs with the host's own rhythm.
struct Coin(u64);

impl Coin {
	fn seeded() -> Self {
		use std::hash::BuildHasher;
		let seed = std::collections::hash_map::RandomState::new().hash_one(std::process::id());
		Self(seed | 1)
	}

	fn flip(&mut self) -> bool {
		self.0 ^= self.0 >> 12;
		self.0 ^= self.0 << 25;
		self.0 ^= self.0 >> 27;
		self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 63 == 1
	}
}

/// A median and an interval around it, at the significance [`ALPHA`] gives each look at the samples.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Estimate {
	pub value: f64,
	pub lower: f64,
	pub upper: f64,
}

impl Estimate {
	/// The median of `values` and a distribution-free interval around it, with `alpha` the chance
	/// it leaves the median out: the order statistics that a binomial count of values below the
	/// median puts it between, which a few samples a spike of load stretched cannot move.
	pub(crate) fn median(mut values: Vec<f64>, alpha: f64) -> Self {
		values.sort_by(f64::total_cmp);
		let n = values.len();
		let value = if n % 2 == 1 {
			values[n / 2]
		} else {
			(values[n / 2 - 1] + values[n / 2]) / 2.0
		};
		let k =
			rank(n, alpha).unwrap_or_else(|| panic!("{n} samples are too few for an interval of {alpha} significance"));
		Self {
			value,
			lower: values[k - 1],
			upper: values[n - k],
		}
	}

	/// Whether the whole interval, a ratio, lies within [`PRACTICAL`] of no change.
	fn within_practical(&self) -> bool {
		self.lower >= 1.0 - PRACTICAL && self.upper <= 1.0 + PRACTICAL
	}

	pub(crate) fn map(self, f: impl Fn(f64) -> f64) -> Self {
		Self {
			value: f(self.value),
			lower: f(self.lower),
			upper: f(self.upper),
		}
	}
}

/// The largest `k` for which at most half of `alpha` of samples of `n` values put fewer than `k`
/// below their median: the `k`th smallest and `k`th largest then hold the median with `1 - alpha`
/// confidence or more, none when no `k` does.
fn rank(n: usize, alpha: f64) -> Option<usize> {
	// P(X <= j) for X ~ Binomial(n, 1/2), each term in logs so none underflows before it matters.
	let mut log_term = -(n as f64) * std::f64::consts::LN_2;
	let mut below = 0.0;
	let mut k = 0;
	for j in 0..n {
		below += log_term.exp();
		if below > alpha / 2.0 {
			break;
		}
		k = j + 1;
		log_term += ((n - j) as f64 / (j + 1) as f64).ln();
	}
	(k > 0).then_some(k)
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

/// Probes the host monotonic clock's tick resolution in nanoseconds without confusing clock-read
/// latency for quantization.
fn clock_resolution_ns() -> Result<f64, String> {
	#[cfg(target_os = "macos")]
	{
		#[repr(C)]
		struct MachTimebaseInfo {
			numer: u32,
			denom: u32,
		}
		unsafe extern "C" {
			fn mach_timebase_info(info: *mut MachTimebaseInfo) -> std::ffi::c_int;
		}
		let mut info = MachTimebaseInfo { numer: 0, denom: 0 };
		// SAFETY: `info` is a valid writable `MachTimebaseInfo`.
		let rc = unsafe { mach_timebase_info(&mut info) };
		if rc != 0 {
			return Err(format!("mach_timebase_info failed with status {rc}"));
		}
		if info.numer == 0 || info.denom == 0 {
			return Err(format!(
				"mach_timebase_info returned invalid timebase {}/{}",
				info.numer, info.denom
			));
		}
		Ok(f64::from(info.numer) / f64::from(info.denom))
	}
	#[cfg(windows)]
	{
		crate::windows::clock_resolution_ns()
	}
	#[cfg(target_os = "linux")]
	{
		let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
		// SAFETY: `ts` is a valid writable `timespec`.
		if unsafe { libc::clock_getres(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
			return Err(format!(
				"cannot read CLOCK_MONOTONIC resolution: {}",
				std::io::Error::last_os_error()
			));
		}
		let mut tick = ts.tv_sec as f64 * 1e9 + ts.tv_nsec as f64;
		if !(tick.is_finite() && tick > 0.0) {
			return Err(format!("CLOCK_MONOTONIC reported invalid resolution: {tick} ns"));
		}
		#[cfg(target_arch = "aarch64")]
		if let Some(hw) = aarch64_counter_tick_ns() {
			tick = tick.max(hw);
		}
		if let Some(hw) = linux_clocksource_tick_ns() {
			tick = tick.max(hw);
		}
		if let Some(observed) = observe_monotonic_tick_ns() {
			tick = tick.max(observed);
		}
		Ok(tick)
	}
	#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
	{
		observe_monotonic_tick_ns()
			.ok_or_else(|| "cannot determine monotonic clock tick resolution on this platform".to_owned())
	}
}

/// On Linux, checks `current_clocksource` for clocksources with a spec-fixed coarse tick whose
/// read latency exceeds one tick (so back-to-back reads never return equal timestamps).
#[cfg(target_os = "linux")]
fn linux_clocksource_tick_ns() -> Option<f64> {
	let source = std::fs::read_to_string("/sys/devices/system/clocksource/clocksource0/current_clocksource").ok()?;
	match source.trim() {
		// ACPI Power Management timer is fixed by specification at 3,579,545 Hz (~279.37 ns).
		"acpi_pm" => Some(1e9 / 3_579_545.0),
		_ => None,
	}
}

/// On Linux aarch64, reads the ARM generic timer frequency (`CNTFRQ_EL0`) when the kernel's
/// clocksource is `arch_sys_counter` (or sysfs is unreadable).
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
fn aarch64_counter_tick_ns() -> Option<f64> {
	let source = std::fs::read_to_string("/sys/devices/system/clocksource/clocksource0/current_clocksource");
	if let Ok(source) = source
		&& source.trim() != "arch_sys_counter"
	{
		return None;
	}
	let freq: u64;
	// SAFETY: `cntfrq_el0` is readable from EL0 on AArch64 and has no side effects.
	unsafe {
		std::arch::asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nomem, nostack, preserves_flags));
	}
	(freq > 0).then(|| 1e9 / freq as f64)
}

/// Probes back-to-back `Instant::now()` reads for coarse clock quantization.
#[cfg(not(any(target_os = "macos", windows)))]
fn observe_monotonic_tick_ns() -> Option<f64> {
	const READS: usize = 512;
	let origin = Instant::now();
	let mut stamps = [0u64; READS];
	for slot in &mut stamps {
		*slot = origin.elapsed().as_nanos().min(u64::MAX as u128) as u64;
	}
	observed_tick_ns(&stamps)
}

/// Extracts an observed quantized tick step in nanoseconds from back-to-back monotonic timestamps,
/// returning `None` when reads advance on every call (read latency on a fine clock, not
/// quantization).
#[cfg_attr(
	any(target_os = "macos", windows),
	allow(dead_code, reason = "unit-tested everywhere; called at runtime on Linux")
)]
fn observed_tick_ns(stamps: &[u64]) -> Option<f64> {
	const MIN_EQUAL_READS: usize = 8;
	let mut equal_reads = 0usize;
	let mut min_step: Option<u64> = None;
	let mut prev_equal = false;
	for pair in stamps.windows(2) {
		let delta = pair[1].saturating_sub(pair[0]);
		if delta == 0 {
			equal_reads += 1;
			prev_equal = true;
		} else {
			if prev_equal {
				min_step = Some(min_step.map_or(delta, |cur| cur.min(delta)));
			}
			prev_equal = false;
		}
	}
	(equal_reads >= MIN_EQUAL_READS)
		.then_some(min_step?)
		.map(|ns| ns as f64)
}

/// Why a benchmark's wall-clock timing brackets each call alone instead of a whole sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CallReason {
	Setup,
	Before,
	After,
	InputDrop,
	OutputDrop,
}

impl CallReason {
	const ALL: [(Self, u8, &'static str); 5] = [
		(Self::Setup, 1 << 0, "setup"),
		(Self::Before, 1 << 1, "before"),
		(Self::After, 1 << 2, "after"),
		(Self::InputDrop, 1 << 3, "input_drop"),
		(Self::OutputDrop, 1 << 4, "output_drop"),
	];

	fn bit(self) -> u8 {
		Self::ALL
			.into_iter()
			.find_map(|(reason, bit, _)| (reason == self).then_some(bit))
			.expect("every CallReason has a bit")
	}

	fn parse(name: &str) -> Option<Self> {
		Self::ALL
			.into_iter()
			.find_map(|(reason, _, label)| (label == name).then_some(reason))
	}
}

/// The non-empty canonical set of reasons a benchmark runs per-call timing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CallReasons(u8);

impl CallReasons {
	fn from_list(reasons: &[CallReason]) -> Result<Self, String> {
		if reasons.is_empty() {
			return Err("per-call timing window requires at least one reason".to_owned());
		}
		let mut bits = 0u8;
		for &reason in reasons {
			let bit = reason.bit();
			if bits & bit != 0 {
				return Err(format!("duplicate per-call timing reason {reason:?}"));
			}
			bits |= bit;
		}
		Ok(Self(bits))
	}

	fn parse(raw: &str) -> Result<Self, String> {
		if raw.is_empty() {
			return Err("per-call timing window requires at least one reason".to_owned());
		}
		let mut bits = 0u8;
		for part in raw.split(',') {
			let Some(reason) = CallReason::parse(part) else {
				return Err(format!("unknown per-call timing reason {part:?}"));
			};
			let bit = reason.bit();
			if bits & bit != 0 {
				return Err(format!("duplicate per-call timing reason {part:?}"));
			}
			bits |= bit;
		}
		Ok(Self(bits))
	}

	fn to_vec(self) -> Vec<CallReason> {
		CallReason::ALL
			.into_iter()
			.filter_map(|(reason, bit, _)| (self.0 & bit != 0).then_some(reason))
			.collect()
	}
}

impl std::fmt::Display for CallReasons {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let mut first = true;
		for (_, bit, name) in CallReason::ALL {
			if self.0 & bit != 0 {
				if !first {
					f.write_str(", ")?;
				}
				f.write_str(name)?;
				first = false;
			}
		}
		Ok(())
	}
}

/// What a timed process's clock brackets: a whole `sample`, each `call` with why, or its `own`
/// timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "WindowSerde", into = "WindowSerde")]
pub(crate) enum TimingWindow {
	Sample,
	Call(CallReasons),
	Own,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "window", rename_all = "lowercase")]
enum WindowSerde {
	Sample,
	Call { reasons: Vec<CallReason> },
	Own,
}

impl From<TimingWindow> for WindowSerde {
	fn from(window: TimingWindow) -> Self {
		match window {
			TimingWindow::Sample => Self::Sample,
			TimingWindow::Call(reasons) => Self::Call {
				reasons: reasons.to_vec(),
			},
			TimingWindow::Own => Self::Own,
		}
	}
}

impl TryFrom<WindowSerde> for TimingWindow {
	type Error = String;

	fn try_from(value: WindowSerde) -> Result<Self, Self::Error> {
		match value {
			WindowSerde::Sample => Ok(Self::Sample),
			WindowSerde::Call { reasons } => Ok(Self::Call(CallReasons::from_list(&reasons)?)),
			WindowSerde::Own => Ok(Self::Own),
		}
	}
}

impl TimingWindow {
	fn parse(raw: &str) -> Result<Self, String> {
		match raw {
			"sample" => Ok(Self::Sample),
			"own" => Ok(Self::Own),
			_ => match raw.strip_prefix("call ") {
				Some(reasons) => Ok(Self::Call(CallReasons::parse(reasons)?)),
				None => Err(format!("printed {TIMING_WINDOW}{raw}, which no harness prints")),
			},
		}
	}

	fn name(self) -> &'static str {
		match self {
			Self::Sample => "sample",
			Self::Call(_) => "call",
			Self::Own => "own",
		}
	}
}

impl std::fmt::Display for TimingWindow {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Sample => f.write_str("sample"),
			Self::Call(reasons) => write!(f, "call [{reasons}]"),
			Self::Own => f.write_str("own"),
		}
	}
}

/// Which clock a benchmark's time came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Timer {
	Wall,
	Own,
}

impl Timer {
	fn name(self) -> &'static str {
		match self {
			Self::Wall => "wall",
			Self::Own => "own",
		}
	}

	fn measure(self) -> &'static str {
		match self {
			Self::Wall => "time",
			Self::Own => "own time",
		}
	}
}

/// One side's median time in nanoseconds an iteration, with its timer kind, window, and sample size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Time {
	pub nanos: f64,
	pub timer: Timer,
	pub window: TimingWindow,
	pub iterations: u64,
}

impl Time {
	fn median(timer: Timer, window: TimingWindow, iterations: u64, nanos: Vec<f64>) -> Self {
		Self {
			nanos: Estimate::median(nanos, ALPHA).value,
			timer,
			window,
			iterations,
		}
	}
}

/// How far past no change a paired change's whole interval must lie for its verdict to flag it: 2%,
/// below which a change is too small to gate on.
const PRACTICAL: f64 = 0.02;

/// Why a paired comparison withheld a directional verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnresolvedReason {
	/// One side timed per-sample and the other timed per-call.
	MixedWindow,
	/// Both sides timed per-call with at least one side's per-call duration under
	/// `clock_resolution_ns / PRACTICAL`.
	ShortPerCallWindow,
}

impl UnresolvedReason {
	fn name(self) -> &'static str {
		match self {
			Self::MixedWindow => "mixed_window",
			Self::ShortPerCallWindow => "short_per_call_window",
		}
	}
}

/// What a paired time says: whether the head is slower or faster than the base, unchanged, or
/// unresolved because the timing windows cannot support a directional verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
	Unchanged,
	Faster,
	Slower,
	Unresolved(UnresolvedReason),
}

impl Verdict {
	/// What `ratio`, head over base, says from the interval alone: a change only where its whole
	/// interval, the one the report prints, lies more than [`PRACTICAL`] past no change.
	fn of(ratio: Estimate) -> Self {
		if ratio.lower > 1.0 + PRACTICAL {
			Self::Slower
		} else if ratio.upper < 1.0 - PRACTICAL {
			Self::Faster
		} else {
			Self::Unchanged
		}
	}

	/// Whether `base` and `head`'s timing windows prevent a directional verdict, and why.
	fn unresolved_reason(
		base_window: TimingWindow,
		head_window: TimingWindow,
		base_nanos: f64,
		head_nanos: f64,
		clock_resolution_ns: f64,
	) -> Option<UnresolvedReason> {
		match (base_window, head_window) {
			(TimingWindow::Sample, TimingWindow::Call(_)) | (TimingWindow::Call(_), TimingWindow::Sample) => {
				Some(UnresolvedReason::MixedWindow)
			}
			(TimingWindow::Call(_), TimingWindow::Call(_)) => {
				let threshold_ns = clock_resolution_ns / PRACTICAL;
				if base_nanos < threshold_ns || head_nanos < threshold_ns {
					Some(UnresolvedReason::ShortPerCallWindow)
				} else {
					None
				}
			}
			_ => None,
		}
	}

	/// The full verdict for a paired comparison, withholding directional verdicts when the timing
	/// windows are mixed or per-call near the host clock's tick resolution.
	fn judge(base: Time, head: Time, ratio: Estimate, clock_resolution_ns: f64) -> Self {
		match Self::unresolved_reason(base.window, head.window, base.nanos, head.nanos, clock_resolution_ns) {
			Some(reason) => Self::Unresolved(reason),
			None => Self::of(ratio),
		}
	}

	fn name(self) -> &'static str {
		match self {
			Self::Unchanged => "unchanged",
			Self::Faster => "faster",
			Self::Slower => "slower",
			Self::Unresolved(_) => "unresolved",
		}
	}
}

/// One benchmark's times, with a change interval only from pairs that use the same timer.
#[derive(Debug, PartialEq)]
pub(crate) enum Times {
	Base(Time),
	Head(Time),
	Both {
		base: Time,
		head: Time,
		ratio: Estimate,
		verdict: Verdict,
	},
	Unlike {
		base: Time,
		head: Time,
	},
}

impl Times {
	/// The times of a benchmark both sides have, from pairs of samples, the base's first.
	fn pairs(
		timer: Timer,
		(base_window, head_window): (TimingWindow, TimingWindow),
		iterations: u64,
		pairs: &[(u64, u64)],
		clock_resolution_ns: f64,
	) -> Result<Self, String> {
		let base = each(iterations, pairs.iter().map(|&(base, _)| base))?;
		let head = each(iterations, pairs.iter().map(|&(_, head)| head))?;
		// Each pair's ratio, in logs, so a pair twice as slow weighs as one twice as fast.
		let ratios = base.iter().zip(&head).map(|(b, h)| (h / b).ln()).collect();
		let base = Time::median(timer, base_window, iterations, base);
		let head = Time::median(timer, head_window, iterations, head);
		let ratio = Estimate::median(ratios, ALPHA).map(f64::exp);
		let verdict = Verdict::judge(base, head, ratio, clock_resolution_ns);
		Ok(Self::Both {
			base,
			head,
			ratio,
			verdict,
		})
	}

	/// Whether both sides have it and its verdict says it moved.
	pub(crate) fn flagged(&self) -> bool {
		matches!(
			self,
			Self::Both {
				verdict: Verdict::Faster | Verdict::Slower,
				..
			}
		)
	}

	pub(crate) fn base(&self) -> Option<Time> {
		match self {
			Self::Base(base) | Self::Both { base, .. } | Self::Unlike { base, .. } => Some(*base),
			Self::Head(_) => None,
		}
	}

	pub(crate) fn head(&self) -> Option<Time> {
		match self {
			Self::Head(head) | Self::Both { head, .. } | Self::Unlike { head, .. } => Some(*head),
			Self::Base(_) => None,
		}
	}

	/// A line on what it took, for the progress log.
	fn summary(&self) -> String {
		match self {
			Self::Both {
				ratio,
				verdict: Verdict::Unresolved(UnresolvedReason::MixedWindow),
				..
			} => format!("{} (unresolved: mixed timing window)", change(*ratio)),
			Self::Both {
				ratio,
				verdict: Verdict::Unresolved(UnresolvedReason::ShortPerCallWindow),
				..
			} => format!("{} (unresolved: per-call window near clock resolution)", change(*ratio)),
			Self::Both { ratio, .. } => change(*ratio),
			Self::Unlike { base, head } => {
				format!("{} → {} (timer changed)", duration(base.nanos), duration(head.nanos))
			}
			Self::Base(base) => format!("{} (base only)", duration(base.nanos)),
			Self::Head(head) => duration(head.nanos),
		}
	}
}

/// Each sample's nanoseconds an iteration, refusing a sample that took none, whose ratio to
/// another would be meaningless.
fn each(iterations: u64, samples: impl Iterator<Item = u64>) -> Result<Vec<f64>, String> {
	samples
		.map(|nanos| match nanos {
			0 => Err(format!("a sample of {iterations} iterations took no time")),
			nanos => Ok(nanos as f64 / iterations as f64),
		})
		.collect()
}

/// `nanos` in the unit that suits it.
fn duration(nanos: f64) -> String {
	let (value, unit) = match nanos {
		n if n < 1e3 => (n, "ns"),
		n if n < 1e6 => (n / 1e3, "µs"),
		n if n < 1e9 => (n / 1e6, "ms"),
		n => (n / 1e9, "s"),
	};
	let precision = match value {
		v if v >= 100.0 => 1,
		v if v >= 10.0 => 2,
		_ => 3,
	};
	format!("{value:.precision$} {unit}")
}

/// A ratio of times as the change it is, with its interval.
fn change(ratio: Estimate) -> String {
	let percent = |ratio: f64| format!("{:+.2}%", (ratio - 1.0) * 100.0);
	format!(
		"{} ({} to {})",
		percent(ratio.value),
		percent(ratio.lower),
		percent(ratio.upper)
	)
}

/// Each benchmark's time as a Markdown table, and with a base, the base's and the change: the
/// largest changes whose verdict flags them first, then unresolved, added, removed, or
/// timer-changed benchmarks, then the rest, with a likely cause beside each regression its
/// measures explain. And each benchmark in the table's order, with whether it did not hold.
pub(crate) fn table(
	times: &BTreeMap<String, Times>,
	paired: bool,
	details: &[BTreeMap<String, Vec<Measure>>; 2],
	environment_changed: bool,
) -> (String, Vec<(String, bool)>) {
	let cell = |time: Option<Time>| time.map_or_else(|| "-".to_owned(), |time| duration(time.nanos));
	if !paired {
		let mut out = String::from("| benchmark | time |\n|---|---:|\n");
		for (name, times) in times {
			let head = times.head().expect("an unpaired run times the working tree's alone");
			// A `|` in a name would split its cell.
			writeln!(out, "| {} | {} |", name.replace('|', "\\|"), duration(head.nanos))
				.expect("a String takes every write");
		}
		return (out, times.keys().map(|name| (name.clone(), false)).collect());
	}
	let percent = |ratio: f64| format!("{:+.2}%", (ratio - 1.0) * 100.0);
	let environment = if environment_changed {
		", environment changed"
	} else {
		""
	};
	let rows = times
		.iter()
		.map(|(name, times)| {
			let cells = |change: &str, interval: &str| {
				format!(
					"{} | {} | {change} | {interval}",
					cell(times.base()),
					cell(times.head())
				)
			};
			let status = |change: &str, rank| metrics::Row {
				name,
				cells: cells(change, ""),
				rank,
				impact: 0.0,
				cause: None,
			};
			match times {
				Times::Both { ratio, verdict, .. } => {
					let moved = times.flagged();
					let note = match verdict {
						Verdict::Faster | Verdict::Slower => "",
						Verdict::Unchanged if ratio.within_practical() => " (unchanged)",
						Verdict::Unchanged => " (inconclusive)",
						Verdict::Unresolved(_) => " (unresolved)",
					};
					metrics::Row {
						name,
						cells: cells(
							&format!("{}{note}{environment}", percent(ratio.value)),
							&format!("{} to {}", percent(ratio.lower), percent(ratio.upper)),
						),
						rank: if moved {
							metrics::Rank::Moved
						} else if matches!(verdict, Verdict::Unresolved(_)) {
							metrics::Rank::OneSide
						} else {
							metrics::Rank::Held
						},
						impact: ratio.value.ln().abs(),
						cause: (moved && ratio.value > 1.0)
							.then(|| {
								crate::diagnose::cause(
									details[0].get(name)?,
									details[1].get(name)?,
									Some(ratio.value - 1.0),
								)
							})
							.flatten(),
					}
				}
				Times::Unlike { .. } => status(&format!("timer changed{environment}"), metrics::Rank::OneSide),
				Times::Base(_) => status("removed", metrics::Rank::OneSide),
				Times::Head(_) => status("added", metrics::Rank::OneSide),
			}
		})
		.collect();
	metrics::headline("base | head | change | 95% interval", "---:|---:|---:|---:", rows)
}

/// Explains why any paired rows in `times` were marked `unresolved`, printed below the headline
/// table.
fn unresolved_note(times: &BTreeMap<String, Times>, clock_resolution_ns: f64) -> String {
	let mut mixed = Vec::new();
	let mut short = Vec::new();
	for (name, timed) in times {
		let Times::Both {
			base, head, verdict, ..
		} = timed
		else {
			continue;
		};
		match verdict {
			Verdict::Unresolved(UnresolvedReason::MixedWindow) => {
				mixed.push(format!("{name} (base: {}, head: {})", base.window, head.window));
			}
			Verdict::Unresolved(UnresolvedReason::ShortPerCallWindow) => {
				let windows = if base.window == head.window {
					base.window.to_string()
				} else {
					format!("base: {}, head: {}", base.window, head.window)
				};
				short.push(format!("{name} ({windows})"));
			}
			_ => {}
		}
	}
	let mut out = String::new();
	if !mixed.is_empty() {
		writeln!(
			out,
			"\nUnresolved (mixed timing window: per-call timing adds clock-read overhead that per-sample timing does \
			 not, so no directional verdict is emitted): {}.",
			mixed.join(", ")
		)
		.expect("a String takes every write");
	}
	if !short.is_empty() {
		writeln!(
			out,
			"\nUnresolved (per-call timing window below the 2% clock-resolution threshold of {} for this host's {} \
			 clock tick, so no directional verdict is emitted): {}.",
			duration(clock_resolution_ns / PRACTICAL),
			duration(clock_resolution_ns),
			short.join(", ")
		)
		.expect("a String takes every write");
	}
	out
}

/// The times, allocations, and recorded counters as a `metrics.json`, under each side's fingerprint.
fn file(
	times: &BTreeMap<String, Times>,
	details: &[BTreeMap<String, Vec<Measure>>; 2],
	hosts: [&str; 2],
	base: Option<&str>,
) -> Result<metrics::File, String> {
	let mut units = BTreeMap::new();
	let mut values = |side: usize| -> Result<BTreeMap<String, BTreeMap<String, metrics::Point>>, String> {
		let host = hosts[side];
		let allocs_label = crate::heap::fingerprint(host, crate::Mode::Bench);
		let mut values = BTreeMap::new();
		for (name, times) in times {
			let Some(time) = [times.base(), times.head()][side] else {
				continue;
			};
			let measure = format!("{} ({host})", time.timer.measure());
			units.insert(measure.clone(), UNIT);
			let mut measures = BTreeMap::from([(measure, number(time.nanos).into())]);
			let allocs = details[side].get(name).map(Vec::as_slice).unwrap_or_default();
			for (series, unit, found) in crate::heap::series(allocs, &allocs_label) {
				units.insert(series.clone(), unit);
				measures.insert(series, metrics::Point::of(found)?);
			}
			// A count a call, a sample's total over its calls, which need not be whole.
			for (series, found) in crate::recorded::series(allocs, host) {
				units.insert(series.clone(), crate::recorded::UNIT);
				let point = metrics::Point {
					value: number(found.value),
					spread: found.spread.map(|(lower, upper)| (number(lower), number(upper))),
				};
				measures.insert(series, point);
			}
			values.insert(name.clone(), measures);
		}
		Ok(values)
	};
	let mut samples = Vec::new();
	if let Some(base) = base {
		samples.push(metrics::Sample {
			commit: Some(base.to_owned()),
			values: values(0)?,
		});
	}
	samples.push(metrics::Sample {
		commit: None,
		values: values(1)?,
	});
	Ok(metrics::File { units, samples })
}

/// Every measure of each benchmark, its time and the change's interval among them, as `--report`
/// writes it, the base's from the commit `base` when there is one.
fn report(
	times: &BTreeMap<String, Times>,
	details: &[BTreeMap<String, Vec<Measure>>; 2],
	// The size of the code each benchmark's executable holds, by side.
	texts: &[BTreeMap<String, u64>; 2],
	// Whether another thread ran beside each benchmark, where that is known.
	seen: &BTreeMap<String, bool>,
	profiles: BenchProfiles<'_>,
	// Each side's fingerprint and the host that describes it.
	[(base_host, base_native), (head_host, head_native)]: [(&str, &Native); 2],
	base: Option<&str>,
) -> metrics::Report {
	let mut benchmarks = BTreeMap::new();
	for (name, timed) in times {
		let mut entry = serde_json::Map::new();
		let mut timers = serde_json::Map::new();
		let mut windows = serde_json::Map::new();
		for (i, (side, time)) in [("base", timed.base()), ("head", timed.head())].into_iter().enumerate() {
			let Some(time) = time else { continue };
			let mut measures = vec![Measure::new("time", time.nanos, UNIT)];
			measures.extend(details[i].get(name).cloned().unwrap_or_default());
			entry.insert(side.to_owned(), metrics::side(&measures));
			timers.insert(side.to_owned(), time.timer.name().into());
			windows.insert(
				side.to_owned(),
				serde_json::to_value(time.window).expect("timing window serializes"),
			);
		}
		entry.insert("timers".to_owned(), timers.into());
		entry.insert("windows".to_owned(), windows.into());
		if let Some(text) = metrics::text_bytes(texts[0].get(name), texts[1].get(name)) {
			entry.insert("text_bytes".to_owned(), text);
		}
		if let Some(&threaded) = seen.get(name) {
			entry.insert("threaded".to_owned(), threaded.into());
		}
		if let Some(found) = profiles.findings.get(name) {
			entry.insert(
				"findings".to_owned(),
				found.iter().map(crate::diagnose::Finding::report).collect(),
			);
		}
		if let Times::Both { ratio, verdict, .. } = timed {
			let mut change = serde_json::json!({
				"value": metrics::number(ratio.value),
				"lower": metrics::number(ratio.lower),
				"upper": metrics::number(ratio.upper),
				"unit": "head/base",
				"verdict": verdict.name(),
			});
			if let Verdict::Unresolved(reason) = verdict {
				change["reason"] = reason.name().into();
			}
			entry.insert("change".to_owned(), change);
		}
		benchmarks.insert(name.clone(), entry);
	}
	let base_description = base.filter(|_| base_host != head_host).map(|_| base_native.describe());
	let base = base.map(|commit| metrics::ReportBase {
		commit,
		host: base_description.as_deref().map(|description| (base_host, description)),
	});
	let mut report = metrics::Report::new(Mode::Bench, (head_host, &head_native.describe()), base, benchmarks);
	report.clock_resolution_ns(profiles.clock_resolution_ns);
	report
}

struct BenchProfiles<'a> {
	// Each benchmark's findings, of a standalone run alone.
	findings: &'a BTreeMap<String, Vec<crate::diagnose::Finding>>,
	// The host monotonic clock's tick resolution in nanoseconds.
	clock_resolution_ns: f64,
}

/// What a standalone run flags of each timed benchmark, the likeliest first: from its `details`.
fn findings(
	times: &BTreeMap<String, Times>,
	details: &BTreeMap<String, Vec<Measure>>,
) -> BTreeMap<String, Vec<crate::diagnose::Finding>> {
	times
		.keys()
		.map(|name| {
			let single = crate::diagnose::Single {
				measures: details.get(name).map_or(&[], Vec::as_slice),
				hot_code: None,
				cold: false,
			};
			(name.clone(), crate::diagnose::findings(&single))
		})
		.collect()
}

/// A time to five significant digits, more than load lets a run resolve.
fn number(time: f64) -> Number {
	let rounded: f64 = format!("{time:.4e}").parse().expect("a float reads back");
	Number::from_f64(rounded).expect("a time is finite")
}

/// A copy of a benchmark's executable that a process runs, removed when this drops: once its
/// process exits and anything that reads its symbols is done.
struct Copied(PathBuf);

#[cfg(unix)]
fn equalize_library_path(
	command: &std::process::Command,
	dir: &Path,
	owned: &BTreeMap<PathBuf, String>,
) -> Result<Option<std::ffi::OsString>, String> {
	use std::os::unix::ffi::{OsStrExt, OsStringExt};
	use std::os::unix::fs::DirBuilderExt;
	let Some(value) = command
		.get_envs()
		.find_map(|(key, value)| (key == std::ffi::OsStr::new(crate::LIBRARY_PATH)).then_some(value))
		.flatten()
	else {
		return Ok(None);
	};
	let entries: Vec<&[u8]> = value.as_bytes().split(|byte| matches!(byte, b':' | b';')).collect();
	let width = entries.len().saturating_sub(1).to_string().len();
	let aliases =
		std::path::absolute(dir.join(".lib")).map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
	let mut linked = Vec::with_capacity(value.len());
	let mut separators = value.as_bytes().iter().filter(|byte| matches!(byte, b':' | b';'));
	let mut made = false;
	for (index, raw) in entries.into_iter().enumerate() {
		let entry = Path::new(std::ffi::OsStr::from_bytes(raw));
		let real = entry.canonicalize().ok();
		let owned = entry.is_absolute()
			&& owned
				.keys()
				.any(|root| entry.starts_with(root) || real.as_ref().is_some_and(|real| real.starts_with(root)));
		if owned {
			if !made {
				std::fs::DirBuilder::new()
					.mode(0o700)
					.create(&aliases)
					.map_err(|e| format!("cannot create {}: {e}", aliases.display()))?;
				made = true;
			}
			let link = aliases.join(format!("{index:0width$}"));
			std::os::unix::fs::symlink(entry, &link)
				.map_err(|e| format!("cannot link {} to {}: {e}", link.display(), entry.display()))?;
			linked.extend_from_slice(link.as_os_str().as_bytes());
		} else {
			linked.extend_from_slice(raw);
		}
		if let Some(separator) = separators.next() {
			linked.push(*separator);
		}
	}
	Ok(Some(std::ffi::OsString::from_vec(linked)))
}

impl Drop for Copied {
	fn drop(&mut self) {
		// Remove the executable and any loader aliases left in its launch directory.
		let _ = std::fs::remove_file(&self.0);
		if let Some(parent) = self.0.parent() {
			let _ = std::fs::remove_dir_all(parent.join(".lib"));
		}
	}
}

/// A harness target's process timing one benchmark, set up once, a sample for each request.
struct Process {
	label: String,
	dir: PathBuf,
	child: std::process::Child,
	stdin: ChildStdin,
	stdout: BufReader<ChildStdout>,
	/// The target's own output, apart from its samples.
	log: std::fs::File,
	/// Whether any sample (including warmup/calibration) observed another thread alive or started.
	threaded: bool,
	/// The loaded libc identity reported by this benchmark process on Linux.
	libc: Option<String>,
	/// What each call processes, as this process declared it.
	throughput: Option<metrics::Throughput>,
	/// The clock its benchmark's samples use.
	timer: Timer,
	/// What its clock brackets, as its harness declares before its first sample.
	window: Option<TimingWindow>,
	/// The copy of its executable it runs, removed once it finishes, so a run holds a copy for each
	/// process alive rather than for every process it started.
	copy: Option<Copied>,
}

impl Process {
	/// The timing window this process declared during startup.
	fn window(&self) -> TimingWindow {
		self.window.expect("Process::start requires a timing window")
	}
	/// Starts `job`'s target timing its benchmark, pinned to `cpus` when given, preloading `preload`
	/// (threads-only) when perf counters are available so short-lived workers spawned during timed
	/// samples are detected, its output in `dir`, and waits until its benchmark is set up: a sample
	/// of one call, which no time keeps, answers only after setup, so no kept sample's wall time
	/// takes it in.
	fn spawn(job: &Job, cpus: Option<&[usize]>, preload: Option<&Path>, dir: &Path) -> Result<Self, String> {
		let (command, copied) = Self::command(job, cpus, preload, dir, false)?;
		let mut process = Self::start(&job.label, command, cpus, dir)?;
		process.copy = copied;
		Ok(process)
	}

	/// [`REPLICAS`] processes, each started by `spawn` in its own directory under `dir`. Every one
	/// started is reaped when another fails to start.
	fn replicas(dir: &Path, spawn: impl Fn(&Path) -> Result<Self, String>) -> Result<Vec<Self>, String> {
		let mut processes = Vec::with_capacity(REPLICAS);
		for replica in 0..REPLICAS {
			match spawn(&dir.join(replica.to_string())) {
				Ok(process) => processes.push(process),
				Err(err) => {
					let _ = Self::finish_all(processes);
					return Err(err);
				}
			}
		}
		Ok(processes)
	}

	/// Finishes every one of `processes`, even after one fails, and fails with the first failure.
	fn finish_all(processes: impl IntoIterator<Item = Self>) -> Result<(), String> {
		let mut all = Ok(());
		for process in processes {
			let finished = process.finish();
			all = all.and(finished);
		}
		all
	}

	/// What starts `job`'s target timing, as [`Process::spawn`] says, asked to profile when
	/// `profile`, and the copy of its executable it runs on Unix, removed when that drops.
	fn command(
		job: &Job,
		cpus: Option<&[usize]>,
		preload: Option<&Path>,
		dir: &Path,
		profile: bool,
	) -> Result<(std::process::Command, Option<Copied>), String> {
		std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
		let (mut command, copied) = Self::copied(job, dir)?;

		if let Some(cpus) = cpus {
			perf::pin_command(&mut command, cpus);
			// Windows pins a process once it exists: it starts suspended, for [`Process::start`].
			#[cfg(windows)]
			crate::windows::suspended(&mut command);
		}
		command.env(cargo::HARNESS_TIME, "1");
		// Before the padding, which leaves no room for a variable after it.
		if profile {
			command.env(cargo::HARNESS_PROFILE, "1");
		}
		let env = match preload {
			Some(preload) => crate::environment(&command, preload),
			None => crate::launched(&command),
		};
		// Padded, so the base's process and the head's start their stacks at the same alignment
		// however long each one's path and variables are: unpadded, two byte-identical executables
		// built in two checkouts time apart by a few percent. Windows keeps neither on the stack.
		#[cfg(unix)]
		let env = {
			let mut env = env;
			let args: Vec<&std::ffi::OsStr> = std::iter::once(command.get_program())
				.chain(command.get_args())
				.collect();
			crate::pad(&mut env, &args, LAUNCH).map_err(|err| format!("{}: {err}", job.label))?;
			env
		};
		command.env_clear().envs(env);
		Ok((command, copied))
	}

	/// A command running a copy of `job`'s executable of its own in `dir`, so where the file's pages
	/// land in memory is drawn anew for each process, as noise between processes, rather than fixed
	/// for each side's executable for as long as the host caches it.
	#[cfg(unix)]
	fn copied(job: &Job, dir: &Path) -> Result<(std::process::Command, Option<Copied>), String> {
		// Absolute, since the process runs in its package's directory, and named as the target is,
		// which a profile names its functions' object by.
		let original = Path::new(job.command.get_program());
		let name = original.file_name().unwrap_or(std::ffi::OsStr::new("bench"));
		let program =
			std::path::absolute(dir.join(name)).map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
		crate::copy(original, &program)?;
		let mut command = job.command_running(&program);
		if let Some(path) = equalize_library_path(&command, dir, &job.owned)? {
			command.env(crate::LIBRARY_PATH, path);
		}
		Ok((command, Some(Copied(program))))
	}

	/// The original executable on Windows, which loads a DLL from beside it, where a copy alone in
	/// its directory would fail to start.
	#[cfg(windows)]
	fn copied(job: &Job, _dir: &Path) -> Result<(std::process::Command, Option<Copied>), String> {
		Ok((job.command(), None))
	}

	/// Runs `command`, a target timing the benchmark `label`, as [`Process::spawn`] says: on
	/// Windows, pinned to `cpus` once it exists, which [`Process::command`] started suspended.
	fn start(
		label: &str,
		mut command: std::process::Command,
		cpus: Option<&[usize]>,
		dir: &Path,
	) -> Result<Self, String> {
		let label = label.to_owned();
		std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
		let file = |name: &str| {
			std::fs::File::create(dir.join(name))
				.map_err(|e| format!("cannot create {}: {e}", dir.join(name).display()))
		};
		let mut child = command
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(file("stderr")?)
			.spawn()
			.map_err(|e| format!("cannot run {label}: {e}"))?;
		#[cfg(windows)]
		if let Some(cpus) = cpus {
			crate::windows::pin(&mut child, cpus).map_err(|err| format!("{label}: {err}"))?;
		}
		#[cfg(not(windows))]
		let _ = cpus;
		let stdin = child.stdin.take().expect("stdin is piped");
		let stdout = BufReader::new(child.stdout.take().expect("stdout is piped"));
		let mut process = Self {
			label,
			dir: dir.to_owned(),
			child,
			stdin,
			stdout,
			log: file("stdout")?,
			threaded: false,
			libc: None,
			throughput: None,
			timer: Timer::Wall,
			window: None,
			copy: None,
		};
		process.sample(1)?;
		let Some(window) = process.window else {
			let label = process.label.clone();
			let dir = process.dir.clone();
			let _ = process.finish();
			return Err(format!(
				"{label} printed no {TIMING_WINDOW}record; its output is in {}",
				dir.display()
			));
		};
		if (process.timer == Timer::Own) != (window == TimingWindow::Own) {
			let label = process.label.clone();
			let dir = process.dir.clone();
			let timer = process.timer;
			let _ = process.finish();
			return Err(format!(
				"{label} declared timer {} with timing window {window}; its output is in {}",
				timer.name(),
				dir.display()
			));
		}
		Ok(process)
	}

	/// Why the process stopped answering: how it exited, and where its output is.
	fn failure(&mut self) -> String {
		let status = match self.child.wait() {
			Ok(status) if status.success() => "it exited without timing".to_owned(),
			Ok(status) => status.to_string(),
			Err(e) => format!("cannot wait for it: {e}"),
		};
		format!(
			"{} stopped timing ({status}){}; its output is in {}",
			self.label,
			crate::reason(&self.dir.join("stderr")),
			self.dir.display()
		)
	}

	/// Ends the benchmark: closes its requests, keeps the rest of its output, and fails unless it
	/// exits cleanly.
	fn finish(self) -> Result<(), String> {
		let Self {
			label,
			dir,
			mut child,
			stdin,
			mut stdout,
			mut log,
			copy,
			..
		} = self;
		drop(stdin);
		std::io::copy(&mut stdout, &mut log).map_err(|e| format!("cannot keep {label}'s output: {e}"))?;
		let status = child.wait().map_err(|e| format!("cannot wait for {label}: {e}"))?;
		if !status.success() {
			return Err(format!(
				"{label} failed ({status}){}; its output is in {}",
				crate::reason(&dir.join("stderr")),
				dir.display()
			));
		}
		drop(copy);
		Ok(())
	}
}

impl Side for Process {
	fn sample(&mut self, iterations: u64) -> Result<Sample, String> {
		let started = Instant::now();
		if writeln!(self.stdin, "{iterations}")
			.and_then(|()| self.stdin.flush())
			.is_err()
		{
			return Err(self.failure());
		}
		// Bytes, since the benchmark's own output need not be UTF-8.
		let mut line = Vec::new();
		let mut usage = None;
		let mut window = None;
		let mut threaded = false;
		let mut recorded = Vec::new();
		loop {
			line.clear();
			match self.stdout.read_until(b'\n', &mut line) {
				Ok(0) => return Err(self.failure()),
				Ok(_) => {}
				Err(e) => {
					// It may be waiting on its next request, so stop it rather than wait.
					let _ = self.child.kill();
					let failure = self.failure();
					return Err(format!("cannot read {}'s output ({e}): {failure}", self.label));
				}
			}
			if let Some(nanos) = line
				.strip_prefix(SAMPLE.as_bytes())
				.and_then(|rest| rest.strip_suffix(b"\n"))
			{
				let nanos = std::str::from_utf8(nanos)
					.ok()
					.and_then(|nanos| nanos.parse().ok())
					.ok_or_else(|| {
						format!(
							"{} printed a sample of {:?} nanoseconds",
							self.label,
							String::from_utf8_lossy(nanos)
						)
					})?;
				self.threaded |= threaded;
				return Ok(Sample {
					nanos,
					wall: started.elapsed(),
					usage: usage.take(),
					window: window.take(),
					recorded,
				});
			}
			if let Some(nanos) = line
				.strip_prefix(WALL_CLOCK.as_bytes())
				.and_then(|rest| rest.strip_suffix(b"\n"))
			{
				let nanos = std::str::from_utf8(nanos)
					.ok()
					.and_then(|nanos| nanos.parse().ok())
					.ok_or_else(|| format!("{} printed {WALL_CLOCK}{}", self.label, String::from_utf8_lossy(nanos)))?;
				window = Some(Duration::from_nanos(nanos));
				continue;
			}
			if let Some(rest) = line
				.strip_prefix(crate::recorded::RECORDED.as_bytes())
				.and_then(|rest| rest.strip_suffix(b"\n"))
			{
				let rest = String::from_utf8_lossy(rest);
				let (value, counter, name) =
					crate::recorded::record(&rest).map_err(|err| format!("{}: {err}", self.label))?;
				if name != self.label || recorded.iter().any(|(of, _)| of == counter) {
					return Err(format!("{}: recorded {rest}", self.label));
				}
				recorded.push((counter.to_owned(), value));
				continue;
			}
			if let Some(fields) = line
				.strip_prefix(perf::RUSAGE.as_bytes())
				.and_then(|rest| rest.strip_suffix(b"\n"))
			{
				let fields = String::from_utf8_lossy(fields);
				usage = Some(perf::Usage::parse(&fields).map_err(|err| format!("{}: {err}", self.label))?);
				continue;
			}
			if let Some(raw) = line
				.strip_prefix(perf::LIBC.as_bytes())
				.and_then(|rest| rest.strip_suffix(b"\n"))
			{
				let raw =
					std::str::from_utf8(raw).map_err(|_| format!("{}: printed a non-UTF-8 libc record", self.label))?;
				let resolved =
					crate::fingerprint::validate_libc_record(raw).map_err(|err| format!("{}: {err}", self.label))?;
				if let Some(existing) = &self.libc
					&& existing != &resolved
				{
					return Err(format!(
						"{}: reported conflicting libc builds ({existing}, {resolved})",
						self.label
					));
				}
				self.libc = Some(resolved);
				continue;
			}
			if let Some(rest) = line
				.strip_prefix(metrics::THROUGHPUT.as_bytes())
				.and_then(|rest| rest.strip_suffix(b"\n"))
			{
				let rest = String::from_utf8_lossy(rest);
				let (name, declared) =
					metrics::Throughput::record(&rest).map_err(|err| format!("{}: {err}", self.label))?;
				if name != self.label || self.throughput.is_some_and(|before| before != declared) {
					return Err(format!(
						"{}: declared {} {rest}",
						self.label,
						metrics::THROUGHPUT.trim_end()
					));
				}
				self.throughput = Some(declared);
				continue;
			}
			if let Some(rest) = line
				.strip_prefix(perf::OWN_TIMER.as_bytes())
				.and_then(|rest| rest.strip_suffix(b"\n"))
			{
				if rest != self.label.as_bytes() {
					return Err(format!(
						"{}: declared {}{}",
						self.label,
						perf::OWN_TIMER,
						String::from_utf8_lossy(rest)
					));
				}
				self.timer = Timer::Own;
				continue;
			}
			if line.starts_with(perf::THREADED.as_bytes()) {
				threaded = true;
				continue;
			}
			if let Some(rest) = line
				.strip_prefix(TIMING_WINDOW.as_bytes())
				.and_then(|rest| rest.strip_suffix(b"\n"))
			{
				let rest = std::str::from_utf8(rest)
					.map_err(|_| format!("{}: printed a non-UTF-8 timing window record", self.label))?;
				let declared = TimingWindow::parse(rest).map_err(|err| format!("{}: {err}", self.label))?;
				if let Some(existing) = self.window
					&& existing != declared
				{
					return Err(format!(
						"{}: declared conflicting timing windows ({existing}, {declared})",
						self.label
					));
				}
				self.window = Some(declared);
				continue;
			}
			self.log
				.write_all(&line)
				.map_err(|e| format!("cannot keep {}'s output: {e}", self.label))?;
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[cfg(unix)]
	#[test]
	fn equalizes_owned_library_paths_for_paired_launches() {
		let root = std::env::temp_dir().join(format!("swole-library-path-{}", std::process::id()));
		let owned = root.join("build");
		let first = root.join("aaaaa");
		let second = root.join("bbbbb");
		std::fs::create_dir_all(&owned).unwrap();
		std::fs::create_dir_all(&first).unwrap();
		std::fs::create_dir_all(&second).unwrap();
		let mut command = std::process::Command::new("/bin/sh");
		command.env(crate::LIBRARY_PATH, &owned);
		let paths = BTreeMap::from([(owned.clone(), "build".to_owned())]);
		let one = equalize_library_path(&command, &first, &paths).unwrap().unwrap();
		let two = equalize_library_path(&command, &second, &paths).unwrap().unwrap();
		assert_eq!(one.len(), two.len());
		assert!(
			one.as_encoded_bytes()
				.starts_with(first.join(".lib").as_os_str().as_encoded_bytes())
		);
		std::fs::remove_dir_all(root).unwrap();
	}

	#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
	#[test]
	fn counting_pass_must_repeat_the_timed_throughput() {
		let dir = crate::work(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
		let how = Counting {
			cpus: &perf::allowed().unwrap(),
			preload: Some(&crate::preload::threads().unwrap()),
			iterations: 1,
			throughput: Some(metrics::Throughput::Bytes(8)),
			threaded: false,
		};
		// The fake harness needs no PMU descriptors to print its declaration.
		for script in [":", "echo 'swole throughput bytes 9 fixture'"] {
			let job = crate::tests::harness_job(crate::shell(script, &dir));
			let err = counted(&job, &[], how, &dir, false).err().unwrap();
			assert!(
				err.contains("fixture declared another throughput (or none) counting than timing"),
				"{err}"
			);
		}
		std::fs::remove_dir_all(dir).unwrap();
	}

	/// A side whose samples take what `nanos` says an iteration takes, given the sample's index,
	/// and `step` nanoseconds more an iteration untimed, recording each request in a log shared
	/// with another side.
	struct Fake<'a> {
		name: &'static str,
		nanos: fn(usize) -> u64,
		step: u64,
		log: &'a std::cell::RefCell<Vec<(&'static str, u64)>>,
	}

	impl Side for Fake<'_> {
		fn sample(&mut self, iterations: u64) -> Result<Sample, String> {
			let mut log = self.log.borrow_mut();
			let index = log.iter().filter(|(name, _)| *name == self.name).count();
			log.push((self.name, iterations));
			let nanos = (self.nanos)(index) * iterations;
			Ok(Sample {
				nanos,
				wall: Duration::from_nanos(nanos + self.step * iterations),
				usage: None,
				window: None,
				recorded: Vec::new(),
			})
		}
	}

	#[cfg(unix)]
	#[test]
	fn keeps_a_benchmark_output_that_is_not_utf8() {
		// Beside the test's own executable, in the build's target directory, not a shared one.
		let exe = std::env::current_exe().unwrap();
		let dir = exe.with_file_name(format!("swole-bytes-{}", std::process::id()));
		// A path, as Cargo gives every target, which each process runs a copy of: a script, since
		// macOS runs no copy of its own shell.
		let script = exe.with_file_name(format!("swole-bytes-{}.sh", std::process::id()));
		std::fs::write(
			&script,
			"#!/bin/sh\nfirst=1\nwhile read n; do printf '\\377\\n'; if [ \"$first\" = 1 ]; then echo swole window sample; first=0; fi; echo swole sample $n; done\n",
		)
		.unwrap();
		std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
		let command = std::process::Command::new(&script);
		let job = Job {
			label: "bytes".to_owned(),
			command,
			expect: None,
			build: Default::default(),
			owned: Default::default(),
			scratch: Default::default(),
			rustflags: Default::default(),
		};
		let mut process = Process::spawn(&job, None, None, &dir).unwrap();
		assert_eq!(process.sample(7).unwrap().nanos, 7);
		process.finish().unwrap();
		assert_eq!(std::fs::read(dir.join("stdout")).unwrap(), b"\xff\n\xff\n");
		std::fs::remove_dir_all(&dir).unwrap();
		std::fs::remove_file(&script).unwrap();
	}

	#[test]
	fn calibrates_until_either_side_fills_a_slice() {
		let log = Default::default();
		let mut slow = Fake {
			name: "slow",
			nanos: |_| 1_000_000,
			step: 0,
			log: &log,
		};
		let mut fast = Fake {
			name: "fast",
			nanos: |_| 10_000,
			step: 0,
			log: &log,
		};
		assert_eq!(calibrate(&mut [&mut fast, &mut slow]).unwrap(), 1);
		assert_eq!(calibrate(&mut [&mut fast]).unwrap(), 128);
		// A step of 10 ms an iteration fills a sample's whole by eight iterations.
		let mut stepped = Fake {
			name: "stepped",
			nanos: |_| 1_000,
			step: 10_000_000,
			log: &log,
		};
		assert_eq!(calibrate(&mut [&mut stepped]).unwrap(), 8);
		let mut nothing = Fake {
			name: "nothing",
			nanos: |_| 0,
			step: 0,
			log: &log,
		};
		assert!(calibrate(&mut [&mut nothing]).unwrap_err().contains("does nothing"));
	}

	/// A time of about a millisecond that a hash of `index` moves by up to half either way.
	fn noisy(index: usize) -> u64 {
		let hash = (index as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
		let hash = (hash ^ (hash >> 29)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		500_000 + (hash >> 40) % 1_000_000
	}

	/// The pairs' own wall, both sides together.
	fn wall(pairs: &[(Sample, Sample)]) -> Duration {
		pairs.iter().map(|(b, h)| b.wall + h.wall).sum()
	}

	#[test]
	fn pairs_samples_in_both_orders_until_their_ratio_is_tight() {
		let log = Default::default();
		let mut base = Fake {
			name: "base",
			nanos: |_| 1_000_000,
			step: 0,
			log: &log,
		};
		// A drift that slows each sample, which the pairs see on both sides alike.
		let mut head = Fake {
			name: "head",
			nanos: |index| 1_000_000 + index as u64,
			step: 0,
			log: &log,
		};
		let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
		let (iterations, pairs) = paired(
			std::slice::from_mut(&mut base),
			std::slice::from_mut(&mut head),
			&mut coin,
			(TimingWindow::Sample, TimingWindow::Sample),
			1.0,
		)
		.unwrap();
		assert_eq!(iterations, 1);
		// Each pair takes 2 ms, so the floor's 100 ms is 50 of them, and the first checkpoint
		// after it, 80, stops them far short of the cap.
		assert_eq!(pairs.len(), 80);
		let log = log.borrow();
		let measured = &log[log.len() - 2 * pairs.len()..];
		let firsts: Vec<&str> = measured.chunks(2).map(|pair| pair[0].0).collect();
		assert!(firsts.contains(&"base") && firsts.contains(&"head"), "{firsts:?}");
		for pair in measured.chunks(2) {
			assert_ne!(pair[0].0, pair[1].0, "a pair holds one sample of each side");
		}
	}

	#[test]
	fn stops_on_a_change_only_where_its_verdict_flags_it() {
		// One pair below no change and thirteen above, an interval too wide to be tight: past 2%,
		// its verdict flags it, which a run timing one side alone never judges.
		let logs = |from: f64| -> Vec<f64> {
			std::iter::once(-0.01)
				.chain((0..13).map(|i| from + 0.008 * i as f64))
				.collect()
		};
		assert!(settled(&logs(0.04), true));
		assert!(!settled(&logs(0.04), false));
		// Past no change, but within 2% of it, which the verdict holds unchanged.
		assert!(!settled(&logs(0.005), true));
		// Tight enough for a lone side, but straddling 2%, so more pairs could still flag it.
		let straddling: Vec<f64> = (0..14).map(|i| 0.01 + 0.02 * i as f64 / 13.0).collect();
		assert!(settled(&straddling, false));
		assert!(!settled(&straddling, true));
		// Wholly within 2% of no change decides it unchanged.
		let steady: Vec<f64> = (0..14).map(|i| -0.01 + 0.02 * i as f64 / 13.0).collect();
		assert!(settled(&steady, true));
	}

	#[test]
	fn refuses_processes_of_one_executable_that_declare_unlike_timers_or_windows() {
		let wall = (Timer::Wall, None, TimingWindow::Sample);
		let own = (Timer::Own, None, TimingWindow::Own);
		let call_before = (
			Timer::Wall,
			None,
			TimingWindow::Call(CallReasons::from_list(&[CallReason::Before]).unwrap()),
		);
		let call_after = (
			Timer::Wall,
			None,
			TimingWindow::Call(CallReasons::from_list(&[CallReason::After]).unwrap()),
		);
		assert!(alike("b", [vec![wall; REPLICAS], vec![own; REPLICAS]]).is_ok());
		let err = alike("b", [vec![wall, own], vec![wall, wall]]).unwrap_err();
		assert!(err.contains("unlike timers, windows, or throughputs"), "{err}");
		let err = alike("b", [vec![wall, call_before], vec![wall, wall]]).unwrap_err();
		assert!(err.contains("unlike timers, windows, or throughputs"), "{err}");
		let err = alike("b", [vec![call_before, call_after], vec![wall, wall]]).unwrap_err();
		assert!(err.contains("unlike timers, windows, or throughputs"), "{err}");
	}

	#[test]
	fn pairs_every_process_of_one_side_with_each_of_the_other() {
		let log = Default::default();
		let fake = |name, nanos: fn(usize) -> u64| Fake {
			name,
			nanos,
			step: 0,
			log: &log,
		};
		let mut base = [
			fake("b0", |_| 1_000_000),
			fake("b1", |_| 1_000_000),
			fake("b2", |_| 1_000_000),
		];
		// One head process landed badly, 15% slow, and the others vary a little about no change.
		let mut head = [
			fake("h0", |index| 995_000 + 1_000 * (index as u64 % 11)),
			fake("h1", |_| 1_150_000),
			fake("h2", |index| 1_005_000 - 1_000 * (index as u64 % 11)),
		];
		let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
		let (_, pairs) = paired(
			&mut base,
			&mut head,
			&mut coin,
			(TimingWindow::Sample, TimingWindow::Sample),
			1.0,
		)
		.unwrap();
		let log = log.borrow();
		let measured = &log[log.len() - 2 * pairs.len()..];
		let mut met = std::collections::BTreeMap::new();
		for pair in measured.chunks(2) {
			let mut names = [pair[0].0, pair[1].0];
			names.sort();
			*met.entry(names).or_insert(0) += 1;
		}
		// Every base process meets every head process, each as often as any other within one.
		assert_eq!(met.len(), 9, "{met:?}");
		let (least, most) = (met.values().min().unwrap(), met.values().max().unwrap());
		assert!(most - least <= 1, "{met:?}");
		// The slow process holds a third of the pairs, which the median ratio leaves out.
		let mut ratios: Vec<f64> = pairs.iter().map(|(b, h)| h.nanos as f64 / b.nanos as f64).collect();
		ratios.sort_by(f64::total_cmp);
		let median = ratios[ratios.len() / 2];
		assert!((median - 1.0).abs() < 0.01, "{median}");
	}

	#[test]
	fn stops_at_the_first_checkpoint_after_the_floor_once_a_change_is_clear() {
		let log = Default::default();
		let mut base = Fake {
			name: "base",
			nanos: |_| 1_000_000,
			step: 0,
			log: &log,
		};
		let mut head = Fake {
			name: "head",
			nanos: |index| 1_500_000 + 100_000 * (index as u64 % 3),
			step: 0,
			log: &log,
		};
		let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
		let (_, pairs) = paired(
			std::slice::from_mut(&mut base),
			std::slice::from_mut(&mut head),
			&mut coin,
			(TimingWindow::Sample, TimingWindow::Sample),
			1.0,
		)
		.unwrap();
		// Apart from no change at ten pairs, but those take 27 ms, short of the floor.
		assert_eq!(pairs.len(), 40);
		assert!(wall(&pairs) >= FLOOR);
	}

	#[test]
	fn runs_a_borderline_ratio_up_to_the_cap() {
		let log = Default::default();
		let mut base = Fake {
			name: "base",
			nanos: |_| 1_000_000,
			step: 0,
			log: &log,
		};
		// Half as fast to half again as slow, with no change in the middle.
		let mut head = Fake {
			name: "head",
			nanos: noisy,
			step: 0,
			log: &log,
		};
		let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
		let (_, pairs) = paired(
			std::slice::from_mut(&mut base),
			std::slice::from_mut(&mut head),
			&mut coin,
			(TimingWindow::Sample, TimingWindow::Sample),
			1.0,
		)
		.unwrap();
		let spent = wall(&pairs);
		assert!(spent > Duration::from_secs(1), "{spent:?}");
		assert!(spent >= CAP && spent < CAP + Duration::from_millis(5), "{spent:?}");
	}

	#[test]
	fn stops_slow_pairs_at_the_first_check_rather_than_the_cap() {
		let log = Default::default();
		let mut base = Fake {
			name: "base",
			nanos: |_| 100_000_000,
			step: 0,
			log: &log,
		};
		// A ratio no tighter than the ten pairs' range, which is wide.
		let mut head = Fake {
			name: "head",
			nanos: |index| 100_000_000 + 30_000_000 * (index as u64 % 3),
			step: 0,
			log: &log,
		};
		let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
		let (_, pairs) = paired(
			std::slice::from_mut(&mut base),
			std::slice::from_mut(&mut head),
			&mut coin,
			(TimingWindow::Sample, TimingWindow::Sample),
			1.0,
		)
		.unwrap();
		// Ten of them take over the 1 s the fixed budget took, so more would only run to the cap.
		assert_eq!(pairs.len(), MIN_SAMPLES);
		assert!(wall(&pairs) >= SLOW);
	}

	#[test]
	fn takes_the_fewest_samples_however_long_each_takes() {
		let log = Default::default();
		let mut slow = Fake {
			name: "slow",
			nanos: |_| 1_000_000_000,
			step: 0,
			log: &log,
		};
		let (iterations, samples) = alone(&mut slow).unwrap();
		assert_eq!((iterations, samples.len()), (1, MIN_SAMPLES));
	}

	#[test]
	fn times_a_steady_benchmark_alone_until_its_median_is_tight() {
		let log = Default::default();
		let mut steady = Fake {
			name: "steady",
			nanos: |_| 1_000_000,
			step: 0,
			log: &log,
		};
		let (_, samples) = alone(&mut steady).unwrap();
		// 100 ms is a hundred samples, and the first checkpoint after it is 160.
		assert_eq!(samples.len(), 160);
		let mut rough = Fake {
			name: "rough",
			nanos: noisy,
			step: 0,
			log: &log,
		};
		let (_, samples) = alone(&mut rough).unwrap();
		let spent: Duration = samples.iter().map(|sample| sample.wall).sum();
		assert!(spent >= CAP, "{spent:?}");
	}

	#[test]
	fn spreads_user_time_over_every_sample_including_those_charged_no_tick() {
		let sample = |user_ns| Sample {
			nanos: 1,
			wall: Duration::from_millis(1),
			usage: Some(perf::Usage {
				user_ns,
				system_ns: 3,
				..Default::default()
			}),
			window: None,
			recorded: Vec::new(),
		};
		let samples = [sample(0), sample(4), sample(10)];
		let measures = usage(samples.iter(), 1).unwrap();
		let spread = |name: &str| measures.iter().find(|m| m.name == name).unwrap().spread;
		// A sample the tick gave none of its user time used less than one, so the range reaches zero.
		assert_eq!(spread("user time"), Some((0.0, 10.0)));
		assert_eq!(spread("system time"), Some((3.0, 3.0)));
		let mostly = [sample(0), sample(0), sample(9)];
		let measures = usage(mostly.iter(), 1).unwrap();
		let user = measures.iter().find(|m| m.name == "user time").unwrap();
		assert_eq!((user.value, user.spread), (3.0, Some((0.0, 9.0))));
		let none = [sample(0)];
		let measures = usage(none.iter(), 1).unwrap();
		assert_eq!(
			measures.iter().find(|m| m.name == "user time").unwrap().spread,
			Some((0.0, 0.0))
		);
	}

	#[test]
	fn compares_sub_tick_user_time_by_its_spread() {
		const TICK: u64 = 4_000_000;
		let sample = |user_ns| Sample {
			nanos: 1,
			wall: Duration::from_millis(1),
			usage: Some(perf::Usage {
				user_ns,
				..Default::default()
			}),
			window: None,
			recorded: Vec::new(),
		};
		// A side's user time as a table reads it: its value and spread.
		let side = |ticks: &[u64]| {
			let samples: Vec<_> = ticks.iter().map(|&ticks| sample(ticks * TICK)).collect();
			let measures = usage(samples.iter(), 1).unwrap();
			let user = measures.into_iter().find(|m| m.name == "user time").unwrap();
			(user.value, user.spread)
		};
		let change = |base: &[u64], head: &[u64]| crate::metrics::change(side(base), side(head));
		// Mostly-zero sides read the same, whichever way round, not a drop to nothing.
		for (base, head) in [(&[0, 0, 1][..], &[0, 0, 0][..]), (&[0, 0, 0], &[0, 0, 1])] {
			let change = change(base, head);
			assert!(change.ends_with("(within spread)"), "{change}");
		}
		// Sides whose samples all used ticks still flag a change past their spreads.
		assert!(change(&[2, 2, 3], &[6, 7, 7]).ends_with("(beyond spread)"));
		assert!(change(&[6, 7, 7], &[2, 2, 3]).ends_with("(beyond spread)"));
	}

	#[test]
	fn selects_a_benchmark_named_with_backslashes() {
		let set = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<BTreeSet<_>>();
		let portable = |name: &str| name.replace('\\', "/");
		let names = set(&["benches/a.rs::f", "benches/b.rs::f"]);
		assert_eq!(
			select(names.clone(), Some(&set(&[r"benches\a.rs::f"])), portable),
			Ok(set(&["benches/a.rs::f"]))
		);
		assert_eq!(select(names.clone(), None, portable), Ok(names.clone()));
		assert_eq!(
			select(names.clone(), Some(&set(&[r"benches\c.rs::f"])), portable),
			Err(r"no benchmark is named benches\c.rs::f".to_owned())
		);
		// Off Windows, a backslash is part of the name.
		assert!(select(names, Some(&set(&[r"benches\a.rs::f"])), str::to_owned).is_err());
	}

	#[test]
	fn spreads_windows_cpu_time_over_samples_charged_no_tick() {
		let sample = |user_ns| Sample {
			nanos: 1,
			wall: Duration::from_millis(1),
			usage: Some(perf::Usage {
				user_ns,
				windows: Some((0, 0)),
				..Default::default()
			}),
			window: None,
			recorded: Vec::new(),
		};
		let measures = usage([sample(0), sample(15_625_000)].iter(), 1).unwrap();
		let spread = |name: &str| measures.iter().find(|m| m.name == name).unwrap().spread;
		// A side that also saw a sample charged nothing overlaps one that saw only those.
		assert_eq!(spread("user time"), Some((0.0, 15_625_000.0)));
		assert_eq!(spread("system time"), Some((0.0, 0.0)));
	}

	#[test]
	fn leaves_out_minor_faults_a_sample_lost_count_of() {
		let sample = |minor_faults| Sample {
			nanos: 1,
			wall: Duration::from_millis(1),
			usage: Some(perf::Usage {
				minor_faults,
				..Default::default()
			}),
			window: None,
			recorded: Vec::new(),
		};
		let names = |samples: &[Sample]| -> Vec<String> {
			usage(samples.iter(), 1).unwrap().into_iter().map(|m| m.name).collect()
		};
		assert!(names(&[sample(Some(2)), sample(Some(4))]).contains(&"minor faults".to_owned()));
		let names = names(&[sample(Some(2)), sample(None)]);
		assert!(!names.contains(&"minor faults".to_owned()), "{names:?}");
		// Every other measure stays.
		assert!(names.contains(&"major faults".to_owned()), "{names:?}");
		assert!(names.contains(&"user time".to_owned()), "{names:?}");
	}

	#[test]
	fn leaves_out_how_windows_split_and_kept_the_cpus_busy() {
		let sample = |windows| Sample {
			nanos: 1,
			wall: Duration::from_millis(1),
			usage: Some(perf::Usage {
				user_ns: 15_625_000,
				windows,
				..Default::default()
			}),
			window: Some(Duration::from_millis(16)),
			recorded: Vec::new(),
		};
		let has = |samples: &[Sample], name: &str| usage(samples.iter(), 1).unwrap().iter().any(|m| m.name == name);
		for name in ["CPUs busy", "kernel time share"] {
			// A sample a tick long may be charged two, which would say two CPUs were busy, or all
			// of a tick to the kernel that the benchmark mostly ran in user space.
			assert!(!has(&[sample(Some((0, 0)))], name), "{name}");
			// getrusage's accounting splits its tick by what ran, so a sample's share resolves.
			assert!(has(&[sample(None)], name), "{name}");
		}
	}

	#[test]
	fn rarely_stops_on_a_change_that_is_not_there() {
		// A million-nanosecond sample whose ratio to its pair is as often above 1 as below it, a
		// thousand runs over, each stopped by the same rule as a benchmark, which the checks along
		// the way must not make more than 5% likely to find a change.
		let mut state = 0x2545_f491_4f6c_dd1d_u64;
		let mut found = 0;
		for _ in 0..1000 {
			let logs = until(
				|_, logs| settled(logs, true),
				|| {
					state ^= state << 13;
					state ^= state >> 7;
					state ^= state << 17;
					let log = ((state >> 11) as f64 / (1u64 << 53) as f64 - 0.5) * 0.4;
					Ok((log, Duration::from_millis(2), log))
				},
			)
			.unwrap();
			let interval = Estimate::median(logs, ALPHA).map(f64::exp);
			found += (Verdict::of(interval) != Verdict::Unchanged) as usize;
		}
		assert!(found <= 50, "{found} of 1000 runs found a change that was not there");
	}

	#[test]
	fn ranks_the_order_statistics_an_interval_takes() {
		// P(X <= 0) = 1/64 for six, P(X <= 1) = 11/1024 for ten, and for a hundred, P(X <= 39)
		// is 1.8% and P(X <= 40) 2.8%.
		assert_eq!(rank(6, 0.05), Some(1));
		assert_eq!(rank(10, 0.05), Some(2));
		assert_eq!(rank(100, 0.05), Some(40));
		// Enough samples that their first terms underflow.
		let k = rank(5000, 0.05).unwrap();
		assert!((2429..2432).contains(&k), "{k}");
		// The fewest samples still give the interval every look is computed at one.
		assert_eq!(rank(MIN_SAMPLES, ALPHA), Some(1));
	}

	#[test]
	fn flags_a_change_only_where_its_whole_interval_is_past_two_percent() {
		let verdict = |lower, upper| {
			Verdict::of(Estimate {
				value: (lower + upper) / 2.0,
				lower,
				upper,
			})
		};
		assert_eq!(verdict(1.021, 1.05), Verdict::Slower);
		assert_eq!(verdict(0.95, 0.979), Verdict::Faster);
		// Past no change, but not past 2%, on either side.
		assert_eq!(verdict(1.01, 1.05), Verdict::Unchanged);
		assert_eq!(verdict(0.95, 0.99), Verdict::Unchanged);
		assert_eq!(verdict(1.02, 1.05), Verdict::Unchanged);
		// A wide interval is no change, however far its median moved.
		assert_eq!(verdict(0.9, 1.3), Verdict::Unchanged);
	}

	#[test]
	fn estimates_a_median_its_extremes_cannot_move() {
		let mut values: Vec<f64> = (1..=10).map(f64::from).collect();
		values[9] = 1e9;
		assert_eq!(
			Estimate::median(values, 0.05),
			Estimate {
				value: 5.5,
				lower: 2.0,
				upper: 9.0
			}
		);
	}

	#[test]
	fn a_pair_compares_in_ratios_of_its_own_samples() {
		// The base drifts from 100 to 200 ns; the head is 10% slower than the base beside it.
		let pairs: Vec<(u64, u64)> = (0..10).map(|i| (100 + 10 * i, (110 + 11 * i))).collect();
		let times = Times::pairs(
			Timer::Wall,
			(TimingWindow::Sample, TimingWindow::Sample),
			1,
			&pairs,
			1.0,
		)
		.unwrap();
		let Times::Both { ratio, verdict, .. } = times else {
			panic!("{times:?}")
		};
		assert_eq!(verdict, Verdict::Slower);
		for value in [ratio.value, ratio.lower, ratio.upper] {
			assert!((value - 1.1).abs() < 1e-9, "{ratio:?}");
		}
		assert!(
			Times::pairs(
				Timer::Wall,
				(TimingWindow::Sample, TimingWindow::Sample),
				1,
				&[(0, 1)],
				1.0,
			)
			.unwrap_err()
			.contains("took no time")
		);
	}

	#[test]
	fn tables_and_writes_each_side() {
		let wall = |nanos| Time {
			nanos,
			timer: Timer::Wall,
			window: TimingWindow::Sample,
			iterations: 1,
		};
		let estimate = |value: f64| Estimate {
			value,
			lower: value * 0.9,
			upper: value * 1.1,
		};
		let both = |base: Time, head: Time, ratio: Estimate| Times::Both {
			base,
			head,
			ratio,
			verdict: Verdict::of(ratio),
		};
		let times = BTreeMap::from([
			("a".to_owned(), both(wall(2000.0), wall(1500.0), estimate(0.75))),
			("gone".to_owned(), Times::Base(wall(5.0))),
			("new|x".to_owned(), Times::Head(wall(12_345_678.0))),
		]);
		let mut details: [BTreeMap<String, Vec<Measure>>; 2] = Default::default();
		assert_eq!(
			table(&times, true, &details, false).0,
			"| benchmark | base | head | change | 95% interval |\n|---|---:|---:|---:|---:|\n\
			 | a | 2.000 µs | 1.500 µs | -25.00% | -32.50% to -17.50% |\n\
			 | gone | 5.000 ns | - | removed |  |\n\
			 | new\\|x | - | 12.35 ms | added |  |\n"
		);
		// The largest change first; one whose interval holds none after the benchmarks one side
		// has; and the likely cause beside a regression whose measures explain it.
		let unlike = Times::Unlike {
			base: wall(10.0),
			head: Time {
				timer: Timer::Own,
				window: TimingWindow::Own,
				..wall(1_000.0)
			},
		};
		assert!(!unlike.flagged());
		let mut sorted = BTreeMap::from([
			("held".to_owned(), both(wall(10.0), wall(10.1), estimate(1.01))),
			(
				"slow".to_owned(),
				both(
					wall(10.0),
					wall(12.0),
					Estimate {
						value: 1.2,
						lower: 1.08,
						upper: 1.32,
					},
				),
			),
			("unlike".to_owned(), unlike),
			(
				"steady".to_owned(),
				both(
					wall(10.0),
					wall(10.05),
					Estimate {
						value: 1.005,
						lower: 1.0,
						upper: 1.01,
					},
				),
			),
		]);
		sorted.extend(times.keys().map(|name| (name.clone(), Times::Head(wall(1.0)))).take(1));
		let mpki = |value: f64| vec![Measure::new("cache MPKI:u", value, "MPKI")];
		details[0].insert("slow".to_owned(), mpki(1.0));
		details[1].insert("slow".to_owned(), mpki(3.0));
		let (rendered, order) = table(&sorted, true, &details, false);
		assert_eq!(
			rendered,
			"| benchmark | base | head | change | 95% interval | likely cause |\n|---|---:|---:|---:|---:|---|\n\
			 | slow | 10.00 ns | 12.00 ns | +20.00% | +8.00% to +32.00% | memory-bound (cache MPKI:u 1.000 → 3.000) |\n\
			 | a | - | 1.000 ns | added |  |  |\n\
			 | unlike | 10.00 ns | 1.000 µs | timer changed |  |  |\n\
			 | held | 10.00 ns | 10.10 ns | +1.00% (inconclusive) | -9.10% to +11.10% |  |\n\
			 | steady | 10.00 ns | 10.05 ns | +0.50% (unchanged) | +0.00% to +1.00% |  |\n"
		);
		assert_eq!(
			order,
			[
				("slow", true),
				("a", true),
				("unlike", true),
				("held", false),
				("steady", false)
			]
			.map(|(name, shown)| (name.to_owned(), shown))
		);
		let mut details: [BTreeMap<String, Vec<Measure>>; 2] = Default::default();
		let base = "c".repeat(40);
		details[1].insert(
			"a".to_owned(),
			vec![
				Measure::new("alloc_count", 3.0, "allocations"),
				Measure::new("user time", 1.5, "ns"),
			],
		);
		let json = file(&times, &details, ["x86_64-0123456789ab"; 2], Some(&base))
			.unwrap()
			.json()
			.unwrap();
		let json: serde_json::Value = serde_json::from_str(&json).unwrap();
		let measure = "time (x86_64-0123456789ab)";
		assert_eq!(json["units"][measure], "ns");
		assert_eq!(json["samples"][0]["commit"], base);
		assert_eq!(json["samples"][0]["metrics"]["gone"][measure]["value"], 5.0);
		assert_eq!(
			json["samples"][0]["metrics"]["a"][measure],
			serde_json::json!({ "value": 2000.0 })
		);
		assert!(json["samples"][1].get("commit").is_none());
		// Each side's allocations beside its time, and no other measure.
		let allocs = &format!(
			"alloc_count ({})",
			crate::heap::fingerprint("x86_64-0123456789ab", crate::Mode::Bench)
		);
		assert_eq!(json["units"][allocs], "allocations");
		assert_eq!(json["units"].as_object().unwrap().len(), 2);
		assert_eq!(json["samples"][1]["metrics"]["a"][allocs]["value"], 3);
		assert!(json["samples"][0]["metrics"]["a"].get(allocs).is_none());
		assert_eq!(json["samples"][1]["metrics"]["new|x"][measure]["value"], 12_346_000.0);
		assert!(json["samples"][1]["metrics"].get("gone").is_none());
	}

	/// A profile that the kernel throttles at every period finer than `coarsest`, logging each
	/// period it tried.
	fn throttled_below(coarsest: u64, tried: &mut Vec<u64>) -> impl FnMut(u64) -> Result<Option<u64>, Failure> + '_ {
		move |period| {
			tried.push(period);
			if period < coarsest {
				Err(Failure::Throttled(format!("throttled every {period} cycles")))
			} else {
				Ok(Some(period))
			}
		}
	}

	#[test]
	fn backs_off_to_a_coarser_period_while_throttled() {
		let mut tried = Vec::new();
		let found = backoff(throttled_below(perf::PERIODS[1], &mut tried));
		assert_eq!(found, Ok(Some(perf::PERIODS[1])));
		assert_eq!(tried, perf::PERIODS[..2]);
	}

	#[test]
	fn fails_closed_when_every_period_is_throttled() {
		let mut tried = Vec::new();
		let err = backoff(throttled_below(u64::MAX, &mut tried)).unwrap_err();
		assert_eq!(tried, perf::PERIODS);
		let last = perf::PERIODS[perf::PERIODS.len() - 1];
		assert_eq!(err, format!("throttled every {last} cycles, even every {last} cycles"));
	}

	#[test]
	fn retries_no_other_failure() {
		let mut tried = 0;
		let err = backoff(|_| -> Result<(), _> {
			tried += 1;
			Err(Failure::Other("lost samples".to_owned()))
		})
		.unwrap_err();
		assert_eq!((tried, err.as_str()), (1, "lost samples"));
	}

	#[test]
	fn parses_and_round_trips_timing_windows_and_reasons() {
		assert_eq!(TimingWindow::parse("sample").unwrap(), TimingWindow::Sample);
		assert_eq!(TimingWindow::parse("own").unwrap(), TimingWindow::Own);
		let drop_out = TimingWindow::Call(CallReasons::from_list(&[CallReason::OutputDrop]).unwrap());
		assert_eq!(TimingWindow::parse("call output_drop").unwrap(), drop_out);
		let hooks = TimingWindow::Call(CallReasons::from_list(&[CallReason::Before, CallReason::After]).unwrap());
		assert_eq!(TimingWindow::parse("call before,after").unwrap(), hooks);
		let fresh = TimingWindow::Call(
			CallReasons::from_list(&[CallReason::Setup, CallReason::InputDrop, CallReason::OutputDrop]).unwrap(),
		);
		assert_eq!(TimingWindow::parse("call setup,input_drop,output_drop").unwrap(), fresh);

		for bad in [
			"",
			"call",
			"call ",
			"call bogus",
			"call before,before",
			"sample extra",
			"own extra",
			"unknown",
		] {
			assert!(TimingWindow::parse(bad).is_err(), "{bad:?}");
		}

		for (window, expected) in [
			(TimingWindow::Sample, serde_json::json!({"window": "sample"})),
			(TimingWindow::Own, serde_json::json!({"window": "own"})),
			(
				drop_out,
				serde_json::json!({"window": "call", "reasons": ["output_drop"]}),
			),
			(
				hooks,
				serde_json::json!({"window": "call", "reasons": ["before", "after"]}),
			),
		] {
			let json = serde_json::to_value(window).unwrap();
			assert_eq!(json, expected);
			let round_tripped: TimingWindow = serde_json::from_value(json).unwrap();
			assert_eq!(round_tripped, window);
		}
		assert!(serde_json::from_value::<TimingWindow>(serde_json::json!({"window": "call", "reasons": []})).is_err());
		assert!(
			serde_json::from_value::<TimingWindow>(
				serde_json::json!({"window": "call", "reasons": ["before", "before"]})
			)
			.is_err()
		);
	}

	#[cfg(unix)]
	#[test]
	fn process_requires_window_and_consistent_timer() {
		let exe = std::env::current_exe().unwrap();
		let run_case = |suffix: &str, body: &str| {
			let dir = exe.with_file_name(format!("swole-win-{}-{suffix}", std::process::id()));
			let script = exe.with_file_name(format!("swole-win-{}-{suffix}.sh", std::process::id()));
			std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
			std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
			let job = Job {
				label: "fixture".to_owned(),
				command: std::process::Command::new(&script),
				expect: None,
				build: Default::default(),
				owned: Default::default(),
				scratch: Default::default(),
				rustflags: Default::default(),
			};
			let result = Process::spawn(&job, None, None, &dir).map(|p| {
				let window = p.window();
				p.finish().unwrap();
				window
			});
			let _ = std::fs::remove_dir_all(&dir);
			let _ = std::fs::remove_file(&script);
			result
		};

		let missing = run_case("missing", "while read n; do echo swole sample $n; done").unwrap_err();
		assert!(missing.contains("swole window "), "{missing}");

		let bad_call = run_case(
			"bad-call",
			"while read n; do echo swole window call; echo swole sample $n; done",
		)
		.unwrap_err();
		assert!(bad_call.contains("which no harness prints"), "{bad_call}");

		let own_mismatch = run_case(
			"own-mismatch",
			"while read n; do echo swole timer own fixture; echo swole window sample; echo swole sample $n; done",
		)
		.unwrap_err();
		assert!(
			own_mismatch.contains("declared timer own with timing window sample"),
			"{own_mismatch}"
		);

		let wall_mismatch = run_case(
			"wall-mismatch",
			"while read n; do echo swole window own; echo swole sample $n; done",
		)
		.unwrap_err();
		assert!(
			wall_mismatch.contains("declared timer wall with timing window own"),
			"{wall_mismatch}"
		);

		let conflict = run_case(
			"conflict",
			"while read n; do echo swole window sample; echo swole window call before; echo swole sample $n; done",
		)
		.unwrap_err();
		assert!(conflict.contains("conflicting timing windows"), "{conflict}");

		let non_utf8 = run_case(
			"non-utf8",
			"while read n; do printf 'swole window \\377\\n'; echo swole sample $n; done",
		)
		.unwrap_err();
		assert!(non_utf8.contains("non-UTF-8 timing window record"), "{non_utf8}");

		let ok = run_case(
			"ok",
			"while read n; do echo swole window call before,output_drop; echo swole sample $n; done",
		)
		.unwrap();
		assert_eq!(
			ok,
			TimingWindow::Call(CallReasons::from_list(&[CallReason::Before, CallReason::OutputDrop]).unwrap())
		);
	}

	#[test]
	fn clock_resolution_probing_distinguishes_quantization_from_read_latency() {
		let tick = clock_resolution_ns().unwrap();
		assert!(tick.is_finite() && tick > 0.0, "{tick}");
		#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
		assert!((tick - 125.0 / 3.0).abs() < 1e-9, "{tick}");

		// Unquantized fine clock (e.g. x86_64 TSC via vDSO): every read advances ~20 ns, no repeats.
		let tsc: Vec<u64> = (0..512).map(|i| i * 20).collect();
		assert_eq!(observed_tick_ns(&tsc), None);

		// Quantized 24 MHz clock (41.67 ns tick) sampled every 15 ns, plus one preemption spike.
		let mut coarse: Vec<u64> = (0..512)
			.map(|i| {
				let raw = (i as f64 * 15.0 / (125.0 / 3.0)).floor();
				(raw * (125.0 / 3.0)) as u64
			})
			.collect();
		for slot in &mut coarse[200..] {
			*slot += 50_000;
		}
		assert_eq!(observed_tick_ns(&coarse), Some(41.0));

		// Quantized ACPI PM timer (279 ns tick) sampled every 20 ns.
		let acpi: Vec<u64> = (0..512).map(|i| (i * 20 / 279) * 279).collect();
		assert_eq!(observed_tick_ns(&acpi), Some(279.0));

		// Stuck clock with no positive step returns None.
		assert_eq!(observed_tick_ns(&[0; 64]), None);
	}

	#[test]
	fn withholds_verdict_on_mixed_windows_and_short_per_call_windows() {
		const APPLE_TICK_NS: f64 = 125.0 / 3.0; // threshold = 2083.33 ns
		let drop_out = TimingWindow::Call(CallReasons::from_list(&[CallReason::OutputDrop]).unwrap());
		let before = TimingWindow::Call(CallReasons::from_list(&[CallReason::Before]).unwrap());
		let before_after =
			TimingWindow::Call(CallReasons::from_list(&[CallReason::Before, CallReason::After]).unwrap());

		// Mixed sample/call is unresolved even well above clock resolution with a large shift.
		let mixed_pairs: Vec<(u64, u64)> = vec![(100_000, 150_000); 20];
		let mixed = Times::pairs(Timer::Wall, (TimingWindow::Sample, drop_out), 1, &mixed_pairs, 1.0).unwrap();
		assert!(!mixed.flagged());
		let Times::Both { verdict, ratio, .. } = mixed else {
			panic!("{mixed:?}");
		};
		assert_eq!(verdict, Verdict::Unresolved(UnresolvedReason::MixedWindow));
		assert!((ratio.value - 1.5).abs() < 1e-9);

		// Reversed mixed call/sample is also unresolved.
		let mixed_rev = Times::pairs(Timer::Wall, (before, TimingWindow::Sample), 1, &mixed_pairs, 1.0).unwrap();
		assert!(!mixed_rev.flagged());
		assert!(matches!(
			mixed_rev,
			Times::Both {
				verdict: Verdict::Unresolved(UnresolvedReason::MixedWindow),
				..
			}
		));

		// Short per-call pair below tick_ns / PRACTICAL is unresolved.
		let short_pairs: Vec<(u64, u64)> = vec![(100_000, 135_000); 20]; // 100 ns vs 135 ns per call
		let short = Times::pairs(Timer::Wall, (before, before_after), 1000, &short_pairs, APPLE_TICK_NS).unwrap();
		assert!(!short.flagged());
		assert_eq!(
			short,
			Times::Both {
				base: Time {
					nanos: 100.0,
					timer: Timer::Wall,
					window: before,
					iterations: 1000,
				},
				head: Time {
					nanos: 135.0,
					timer: Timer::Wall,
					window: before_after,
					iterations: 1000,
				},
				ratio: Estimate {
					value: 1.35,
					lower: 1.35,
					upper: 1.35,
				},
				verdict: Verdict::Unresolved(UnresolvedReason::ShortPerCallWindow),
			}
		);

		// Even if only one side is below the threshold, the pair is unresolved.
		let one_short_pairs: Vec<(u64, u64)> = vec![(1_500_000, 3_000_000); 20]; // 1.5 µs vs 3.0 µs
		let one_short = Times::pairs(Timer::Wall, (before, before), 1000, &one_short_pairs, APPLE_TICK_NS).unwrap();
		assert!(!one_short.flagged());
		assert!(matches!(
			one_short,
			Times::Both {
				verdict: Verdict::Unresolved(UnresolvedReason::ShortPerCallWindow),
				..
			}
		));

		// Comfortably long matched call/call compares normally.
		let long_call_pairs: Vec<(u64, u64)> = vec![(5_000_000, 6_000_000); 20]; // 5 µs vs 6 µs
		let long_call = Times::pairs(Timer::Wall, (before, before), 1000, &long_call_pairs, APPLE_TICK_NS).unwrap();
		assert!(long_call.flagged());
		assert!(matches!(
			long_call,
			Times::Both {
				verdict: Verdict::Slower,
				..
			}
		));

		// Matched sample/sample is never gated by per-call clock resolution.
		let short_sample = Times::pairs(
			Timer::Wall,
			(TimingWindow::Sample, TimingWindow::Sample),
			1000,
			&short_pairs,
			APPLE_TICK_NS,
		)
		.unwrap();
		assert!(short_sample.flagged());
		assert!(matches!(
			short_sample,
			Times::Both {
				verdict: Verdict::Slower,
				..
			}
		));

		// Matched own/own is never gated by per-call clock resolution.
		let short_own = Times::pairs(
			Timer::Own,
			(TimingWindow::Own, TimingWindow::Own),
			1000,
			&short_pairs,
			APPLE_TICK_NS,
		)
		.unwrap();
		assert!(short_own.flagged());
		assert!(matches!(
			short_own,
			Times::Both {
				verdict: Verdict::Slower,
				..
			}
		));
	}

	#[test]
	fn unresolved_pairs_stop_at_first_checkpoint_rather_than_cap() {
		let drop_out = TimingWindow::Call(CallReasons::from_list(&[CallReason::OutputDrop]).unwrap());
		// Mixed sample/call with noisy ratios that would otherwise run all the way to CAP.
		let log = Default::default();
		let mut base = Fake {
			name: "base",
			nanos: |_| 1_000_000,
			step: 0,
			log: &log,
		};
		let mut head = Fake {
			name: "head",
			nanos: noisy,
			step: 0,
			log: &log,
		};
		let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
		let (_, pairs) = paired(
			std::slice::from_mut(&mut base),
			std::slice::from_mut(&mut head),
			&mut coin,
			(TimingWindow::Sample, drop_out),
			1.0,
		)
		.unwrap();
		assert!(wall(&pairs) < Duration::from_millis(500), "{:?}", wall(&pairs));
		assert_eq!(pairs.len(), 80);

		// Short per-call pair (100 ns on 41.67 ns clock) with noisy ratios stops at first checkpoint.
		let log = Default::default();
		let mut base = Fake {
			name: "base",
			nanos: |_| 100,
			step: 0,
			log: &log,
		};
		let mut head = Fake {
			name: "head",
			nanos: |index| 75 + (noisy(index) % 50),
			step: 0,
			log: &log,
		};
		let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
		let (iterations, pairs) = paired(
			std::slice::from_mut(&mut base),
			std::slice::from_mut(&mut head),
			&mut coin,
			(drop_out, drop_out),
			125.0 / 3.0,
		)
		.unwrap();
		assert!(iterations > 1);
		assert!(
			wall(&pairs) >= FLOOR && wall(&pairs) < Duration::from_millis(500),
			"{:?}",
			wall(&pairs)
		);
		assert_eq!(pairs.len(), 40);
	}

	#[test]
	fn tables_notes_and_reports_v4_with_json_round_trip() {
		const APPLE_TICK_NS: f64 = 125.0 / 3.0;
		let drop_out = TimingWindow::Call(CallReasons::from_list(&[CallReason::OutputDrop]).unwrap());
		let before = TimingWindow::Call(CallReasons::from_list(&[CallReason::Before]).unwrap());
		let before_after =
			TimingWindow::Call(CallReasons::from_list(&[CallReason::Before, CallReason::After]).unwrap());

		let mk = |nanos, window| Time {
			nanos,
			timer: if window == TimingWindow::Own {
				Timer::Own
			} else {
				Timer::Wall
			},
			window,
			iterations: 1000,
		};
		let big_ratio = Estimate {
			value: 1.35,
			lower: 1.25,
			upper: 1.45,
		};
		let times = BTreeMap::from([
			(
				"mixed".to_owned(),
				Times::Both {
					base: mk(50_000.0, TimingWindow::Sample),
					head: mk(67_500.0, drop_out),
					ratio: big_ratio,
					verdict: Verdict::Unresolved(UnresolvedReason::MixedWindow),
				},
			),
			(
				"short_call".to_owned(),
				Times::Both {
					base: mk(100.0, before),
					head: mk(135.0, before_after),
					ratio: big_ratio,
					verdict: Verdict::Unresolved(UnresolvedReason::ShortPerCallWindow),
				},
			),
			(
				"moved".to_owned(),
				Times::Both {
					base: mk(10_000.0, TimingWindow::Sample),
					head: mk(13_500.0, TimingWindow::Sample),
					ratio: big_ratio,
					verdict: Verdict::Slower,
				},
			),
			("added".to_owned(), Times::Head(mk(500.0, drop_out))),
		]);
		let details: [BTreeMap<String, Vec<Measure>>; 2] = Default::default();
		let (rendered, order) = table(&times, true, &details, false);
		assert!(
			rendered.contains("| mixed | 50.00 µs | 67.50 µs | +35.00% (unresolved) |"),
			"{rendered}"
		);
		assert!(
			rendered.contains("| short_call | 100.0 ns | 135.0 ns | +35.00% (unresolved) |"),
			"{rendered}"
		);
		assert!(!rendered.contains("(unchanged)"), "{rendered}");
		// `moved` ranks first, unresolved rows rank beside one-side rows (never Moved, while
		// still keeping their details visible and not mislabeled as held).
		assert_eq!(
			order,
			vec![
				("moved".to_owned(), true),
				("mixed".to_owned(), true),
				("short_call".to_owned(), true),
				("added".to_owned(), true),
			]
		);

		let note = unresolved_note(&times, APPLE_TICK_NS);
		assert!(
			note.contains("mixed timing window") && note.contains("mixed (base: sample, head: call [output_drop])"),
			"{note}"
		);
		assert!(
			note.contains("2.083 µs")
				&& note.contains("41.67 ns")
				&& note.contains("short_call (base: call [before], head: call [before, after])"),
			"{note}"
		);
		assert!(times["mixed"].summary().contains("(unresolved: mixed timing window)"));
		assert!(
			times["short_call"]
				.summary()
				.contains("(unresolved: per-call window near clock resolution)")
		);

		// Report v4 serialization and strict typed JSON round-trip (paired + standalone).
		let native = Native::probe().unwrap();
		let host = native.label();
		let sha = "a".repeat(40);
		let paired_report = report(
			&times,
			&details,
			&Default::default(),
			&BTreeMap::new(),
			BenchProfiles {
				findings: &BTreeMap::new(),
				clock_resolution_ns: APPLE_TICK_NS,
			},
			[(&host, &native), (&host, &native)],
			Some(&sha),
		);
		let dir = std::env::temp_dir().join(format!("swole-report-v4-{}", std::process::id()));
		let path = dir.join("paired.json");
		paired_report.write(&path).unwrap();
		let text = std::fs::read_to_string(&path).unwrap();
		std::fs::remove_dir_all(&dir).unwrap();

		#[derive(serde::Deserialize)]
		struct ReportV4 {
			schema_version: u64,
			clock_resolution_ns: f64,
			benchmarks: BTreeMap<String, BenchRowV4>,
		}
		#[derive(serde::Deserialize)]
		struct BenchRowV4 {
			timers: BTreeMap<String, Timer>,
			windows: BTreeMap<String, TimingWindow>,
			change: Option<ChangeV4>,
		}
		#[derive(serde::Deserialize)]
		#[serde(deny_unknown_fields)]
		struct ChangeV4 {
			value: f64,
			lower: f64,
			upper: f64,
			unit: String,
			verdict: String,
			reason: Option<String>,
		}

		let parsed: ReportV4 = serde_json::from_str(&text).unwrap();
		assert_eq!(parsed.schema_version, 4);
		assert!((parsed.clock_resolution_ns - 41.667).abs() < 1e-3);

		let mixed_row = &parsed.benchmarks["mixed"];
		assert_eq!(mixed_row.timers["base"], Timer::Wall);
		assert_eq!(mixed_row.windows["base"], TimingWindow::Sample);
		assert_eq!(mixed_row.windows["head"], drop_out);
		let mixed_change = mixed_row.change.as_ref().unwrap();
		assert_eq!(mixed_change.verdict, "unresolved");
		assert_eq!(mixed_change.reason.as_deref(), Some("mixed_window"));
		assert_eq!(mixed_change.unit, "head/base");
		assert!((mixed_change.value - 1.35).abs() < 1e-6);
		assert!((mixed_change.lower - 1.25).abs() < 1e-6);
		assert!((mixed_change.upper - 1.45).abs() < 1e-6);

		let short_row = &parsed.benchmarks["short_call"];
		assert_eq!(short_row.windows["base"], before);
		assert_eq!(short_row.windows["head"], before_after);
		let short_change = short_row.change.as_ref().unwrap();
		assert_eq!(short_change.verdict, "unresolved");
		assert_eq!(short_change.reason.as_deref(), Some("short_per_call_window"));

		let moved_row = &parsed.benchmarks["moved"];
		let moved_change = moved_row.change.as_ref().unwrap();
		assert_eq!(moved_change.verdict, "slower");
		assert_eq!(moved_change.reason, None);

		let added_row = &parsed.benchmarks["added"];
		assert_eq!(added_row.windows.len(), 1);
		assert_eq!(added_row.windows["head"], drop_out);
		assert!(added_row.change.is_none());
	}
}
