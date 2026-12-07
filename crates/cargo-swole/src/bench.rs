//! Times of the working tree's benchmarks, each alone or paired with a base commit's when their
//! timers match: a sample of one beside a sample of the other, in an order drawn anew for each
//! pair, so host load that drifts or recurs biases neither side. Load still widens the change's interval.
//! Beside each time, what the process used over its samples, and every perf counter the host
//! lets swole open, a call's share of each, counted in processes of their own.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Stdio};
use std::time::{Duration, Instant};

use serde_json::Number;

use crate::compare::Checkout;
use crate::fingerprint::Native;
use crate::{Job, Measure, Mode, Options, SAMPLES, bench_builds, cargo, metrics, missing, perf, work};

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

/// How tight a median's interval must be to stop the samples, as half its width in logs, which is
/// about a fraction of the median: 2%, below which a change is too small to gate on.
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

/// What a harness target prints, with its benchmark's name, when the benchmark returns its own
/// time: a rate over it is not a wall-clock one, so swole derives none.
const OWN_TIMER: &str = "swole timer own ";

/// What a timed harness target prints, alone on a line, before each sample's nanoseconds.
const SAMPLE: &str = "swole sample ";

/// What a timed harness target prints before the wall clock its sample's rusage covers.
const WINDOW: &str = "swole wall ";

/// How many bytes each timed process's arguments and environment are padded to: room for a dev
/// shell's several hundred KiB, under the 1 MiB macOS takes in all, its own strings among them.
const LAUNCH: usize = 960 * 1024;

/// How many processes of each side a paired benchmark times, each from its own copy of its
/// executable: where a process lands, such as its executable's pages, its stack, and its heap,
/// moves a short benchmark by up to 15% now and then, and a pair of processes alone would carry that
/// into the whole change.
const REPLICAS: usize = 4;

/// The unit every time is in.
const UNIT: &str = "ns";

/// The variable that has a timed harness target start and stop every perf event swole opened on
/// it with its clock, so a profile samples what a time holds alone.
const PROFILE: &str = "SWOLE_PROFILE";

/// What a harness target prints when it profiles as [`PROFILE`] asks, before what its clock
/// brackets: `sample`, a sample's calls at once, `call`, each call alone, or `own`, each run of a
/// benchmark that times itself.
const PROFILES: &str = "swole profiles ";

/// How much of its calls' time a profile of one side samples, some 5,000 samples' worth, as
/// timing's median call took: the profile's own clock would add the toggles' syscalls.
const PROFILED: Duration = Duration::from_millis(250);

/// How long a profile of one side may take in all, before its calls fill [`PROFILED`], as when
/// steps between calls take far longer than the calls.
const PROFILE_WALL: Duration = Duration::from_secs(2);

/// How many samples `swole inspect --native` takes: what a profile takes for every top source line's
/// share to land within about a point of another run's, by PEBS's cycles or IBS's latency alike
/// (docs/native-inspect.md). A count rather than a span, since a kernel that throttles IBS's raw
/// samples to a coarser period takes a quarter as many a second.
pub(crate) const INSPECTED: u64 = 20_000;

/// How long `swole inspect --native`'s profile may take in all, before it takes [`INSPECTED`].
pub(crate) const INSPECT_WALL: Duration = Duration::from_secs(10);

/// How much of its calls' time a trace of one side records, as timing's median call took: some
/// hundred samples of a slice.
const TRACED: Duration = Duration::from_millis(100);

/// How long a trace of one side may take in all, before its calls fill [`TRACED`].
const TRACE_WALL: Duration = Duration::from_secs(1);

/// How long a sample of a trace may take, past which its calls stop doubling.
const TRACE_SLICE: Duration = Duration::from_millis(10);

/// Times the working tree's benchmarks, or with `base` each beside the base's, with what each
/// used and every counter the host allows, prints them, and writes them to `--out` and `--report`
/// when given.
pub fn bench(base: Option<&str>, options: &Options) -> Result<(), String> {
	let reuse_failed = Cell::new(false);
	match run(base, options, &reuse_failed) {
		Err(err) if reuse_failed.get() => {
			eprintln!("swole: skipping saved base builds: {err}; building the base from scratch");
			let mut options = options.clone();
			options.base_builds = None;
			run(base, &options, &reuse_failed)
		}
		result => result,
	}
}

fn run(base: Option<&str>, options: &Options, reuse_failed: &Cell<bool>) -> Result<(), String> {
	let export = options
		.save_builds
		.as_ref()
		.map(|_| Checkout::export(options))
		.transpose()?;
	if let Some(path) = &options.save_builds {
		match std::fs::symlink_metadata(path) {
			Ok(_) => return Err(format!("build artifact path {} already exists", path.display())),
			Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
			Err(err) => return Err(format!("cannot check build artifact path {}: {err}", path.display())),
		}
	}
	// Probed before anything builds, so the run says first what it can measure.
	let mut native = Native::probe(Mode::Bench)?;
	eprint!("{}", crate::indent(&native.host.describe()));
	if let Err(why) = &native.host.perf {
		eprintln!("swole: no perf counters, since {why}: timing by wall clock, with rusage");
	}
	// Each timed process's arguments and environment are padded, which the stack limit must hold.
	#[cfg(target_os = "linux")]
	crate::fits(
		&std::fs::read_to_string("/proc/self/limits").map_err(|e| format!("cannot read /proc/self/limits: {e}"))?,
		LAUNCH,
	)?;
	let perf = native.host.perf.as_ref().ok();
	// What samples a changed benchmark's calls, to say which functions changed it.
	let sampling = match native.host.perf.as_ref().map(|perf| &perf.sampling) {
		Ok(Ok(sampling)) => Some(sampling.clone()),
		Ok(Err(why)) | Err(why) => {
			if base.is_some() {
				eprintln!("swole: no functions behind a time change, since {why}");
			} else {
				eprintln!("swole: no hot functions, since {why}");
			}
			None
		}
	};
	if let Some(sampling) = &sampling {
		let (which, what) = if base.is_some() {
			("each changed benchmark", "the functions behind it")
		} else {
			("each benchmark", "its hot functions")
		};
		eprintln!(
			"swole: sampling {which} with {} by {}, every {} cycles, or {} while the kernel throttles it, for {what}",
			perf::Sampling::NAME,
			sampling.sampler.name(),
			perf::PERIODS[0],
			perf::PERIODS[1..]
				.iter()
				.map(u64::to_string)
				.collect::<Vec<_>>()
				.join(" then ")
		);
	}
	// What traces where each benchmark's threads wait off the CPU.
	let tracing = crate::offcpu::Tracing::probe();
	let untraced = tracing.as_ref().err().cloned();
	let tracing = match tracing {
		Ok(tracing) => {
			eprintln!(
				"swole: tracing each benchmark's context switches, wakeups, and futex calls, for where its threads wait off the CPU"
			);
			Some(tracing)
		}
		Err(why) => {
			eprintln!("swole: no off-CPU waits, since {why}");
			None
		}
	};
	// Whether the counters count the kernel too, when there are counters, for the note on threads.
	let kernel = perf.map(|perf| perf.kernel);
	// Both timed and counting passes run under the preload built to count threads alone when perf
	// is available, which detects even short-lived workers spawned and joined inside a timed sample
	// or counter pass while keeping the host's clock and randomness untouched.
	// Windows loads no library a variable names, and its ETW session sees every thread itself.
	let preload = perf
		.filter(|_| cfg!(not(windows)))
		.map(|_| crate::preload::threads())
		.transpose()?;
	// Held until the base is timed, so no other compare checks out another commit under it.
	let checkout = base.map(|base| Checkout::new(base, options)).transpose()?;
	// Each side builds only the packages and targets of the Cargo args its revision has.
	let (before, head) = match &checkout {
		Some(checkout) => {
			let sides = checkout.select(options, export.as_ref())?;
			(Some((checkout, sides.base)), sides.head)
		}
		None => (
			None,
			export
				.as_ref()
				.map_or_else(|| Some(options.cargo.clone()), |head| Some(head.options.cargo.clone())),
		),
	};
	let mut loaded = None;
	let before = match before {
		Some((checkout, Some(cargo))) => {
			if let Some(path) = &options.base_builds {
				match bench_builds::load(path, checkout, &cargo, &native) {
					Ok(builds) => {
						eprintln!(
							"swole: reusing linked benchmarks for {} ({}) from {}",
							checkout.base,
							checkout.short(),
							path.display()
						);
						loaded = Some(builds);
					}
					Err(err) => eprintln!("swole: skipping saved base builds: {err}; building the base from scratch"),
				}
			}
			if let Some(builds) = &mut loaded {
				Some(by_name(std::mem::take(&mut builds.jobs)))
			} else {
				eprintln!(
					"swole: building {} ({}) in {}",
					checkout.base,
					checkout.short(),
					checkout.dir.display()
				);
				let jobs = cargo::jobs(&checkout.dir, &cargo::Build { args: &cargo })?;
				// A base from before a rewrite to swole has only CodSpeed's benchmarks,
				// which a time leaves out, so every benchmark of the head times alone.
				let (codspeed, jobs): (Vec<Job>, Vec<Job>) = jobs.into_iter().partition(|job| job.codspeed);
				if !codspeed.is_empty() {
					eprintln!(
						"swole: the base's {} benchmark(s) of CodSpeed's crates time as none",
						codspeed.len()
					);
				}
				Some(by_name(jobs))
			}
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
	let mut pending_export = None;
	let after = match head {
		Some(cargo) if let Some(head) = &export => {
			eprintln!(
				"swole: building HEAD ({}) in {} for export",
				head.short(),
				head.dir.display()
			);
			let (pending, jobs) = bench_builds::Export::build(head, &cargo, &native)?;
			pending_export = Some(pending);
			by_name(jobs)
		}
		Some(cargo) => {
			eprintln!("swole: building the working tree");
			by_name(cargo::jobs(Path::new("."), &cargo::Build { args: &cargo })?)
		}
		None => {
			if export.is_some() {
				return Err("--save-builds selected no targets at HEAD".to_owned());
			}
			eprintln!("swole: the working tree has nothing the cargo args select, so times none");
			BTreeMap::new()
		}
	};
	// Once the head is built, so a shard names the working tree its build read, a lockfile Cargo
	// rewrote included, for its report to name to the merge.
	// An exported head builds the clean commit's checkout, whatever the working tree became since.
	let head_tree = options
		.shard
		.filter(|_| options.report.is_some())
		.map(|_| match &export {
			Some(head) => crate::compare::git(&head.dir, &["rev-parse", "--verify", "HEAD^{tree}"]),
			None => crate::compare::working_tree(),
		})
		.transpose()?;
	if let Some(job) = after.values().find(|job| job.codspeed) {
		return Err(format!(
			"{} is a benchmark of CodSpeed's crates, which only a count measures: write it with swole, \
			 or leave its target out with cargo's --bench",
			job.label
		));
	}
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
	let sides = |name: &String| {
		[
			before.as_ref().is_some_and(|jobs| jobs.contains_key(name)),
			after.contains_key(name),
		]
	};
	// The benchmarks both sides have, which split the run's significance as they are timed, and so
	// the fewest pairs each takes for an interval at its share: the whole suite's, when sharded.
	let compared = names.iter().filter(|name| sides(name) == [true, true]).count();
	let suite = options.shard.map(|shard| crate::shard::Suite {
		index: shard.index,
		total: shard.total,
		suite_compared: compared,
		suite_names_hash: crate::shard::digest(names.iter().map(|name| (name.as_str(), sides(name)))),
		cargo_args_hash: crate::shard::args(&options.cargo),
	});
	let names = match options.shard {
		Some(shard) => {
			let all = names.len();
			// An empty shard would spawn no process to say which libc the suite's fingerprint holds.
			if shard.total > all {
				return Err(format!(
					"--shard {}/{} splits {all} benchmarks into more shards than it has: shard by {all} or fewer",
					shard.index, shard.total
				));
			}
			let names: BTreeSet<String> = names
				.into_iter()
				.enumerate()
				.filter_map(|(position, name)| shard.takes(position).then_some(name))
				.collect();
			eprintln!(
				"swole: shard {}/{} times {} of the suite's {all} benchmarks, each judged as one of {compared} compared",
				shard.index,
				shard.total,
				names.len()
			);
			names
		}
		None => names,
	};
	let base_job = base_jobs.values().next();
	let head_job = after.values().next();
	// With nothing built on one side, the side that ran supplies the only fingerprint.
	let rustflags = [base_job.or(head_job), head_job.or(base_job)]
		.map(|job| job.expect("at least one benchmark built").rustflags.clone());
	let (mut before, mut after) = (before, after);
	// Leased once the builds are done, so a run holds its core only while it times.
	let reservation = crate::cores::reserve(perf.map(|perf| &perf.pmu))?;
	match &reservation {
		Some(reservation) => {
			eprintln!("swole: {}", reservation.describe());
			native.governor = Some(reservation.governor().to_owned());
		}
		#[cfg(not(windows))]
		None => {
			eprintln!("swole: timing on whichever CPUs the host schedules, since swole leases a core on Linux alone")
		}
		#[cfg(windows)]
		None => {}
	}
	let capabilities = crate::doctor::timed(&native.host, untraced.as_ref(), reservation.as_ref());
	if let Ok(checks) = &capabilities {
		crate::doctor::warn(checks);
	}
	#[cfg(not(windows))]
	let exclusive = reservation.as_ref().map(|reservation| vec![reservation.cpu()]);
	// Windows leases no core, but on a hybrid host every pass runs on the performance cores, as its
	// counts do, so a time and the counts that explain it share one kind of core.
	#[cfg(windows)]
	let exclusive = {
		let performance = crate::windows::hybrid_cores()?;
		match &performance {
			Some(cpus) => eprintln!(
				"swole: timing on performance cores {}, on whichever of them Windows schedules, since swole leases a \
				 core on Linux alone",
				perf::list(cpus)
			),
			None => eprintln!(
				"swole: timing on whichever CPUs the host schedules, since swole leases a core on Linux alone"
			),
		}
		performance
	};
	// What two processes of the same code differ by, which a paired change is judged against: one
	// store for each repository, whose worktrees share it, and the head's fingerprint, opened once
	// the first paired benchmark's processes say which libc they loaded.
	let repo = match &checkout {
		Some(_) => Some(crate::compare::git(
			Path::new("."),
			&["rev-parse", "--path-format=absolute", "--git-common-dir"],
		)?),
		None => None,
	};
	let mut store: Option<crate::timing::Store> = None;

	// Each paired benchmark's pairs' ratios, in logs, which its verdict's interval holds.
	let mut ratios: BTreeMap<String, Vec<f64>> = BTreeMap::new();
	// Each paired benchmark's fresh A/A deviations, the log of each pair's median ratio.
	let mut deviations: BTreeMap<String, Vec<f64>> = BTreeMap::new();
	// Each side's allocations, counted in a pass of their own under the interposer alone, which
	// needs no privilege, so they keep the host's clock and randomness as its times do.
	let heap = crate::heap::library(false)?;
	if heap.is_none() {
		eprintln!(
			"swole: no allocation counts, since swole's allocation interposer runs on x86_64 Linux, macOS, and x86_64 MSVC Windows alone"
		);
	}
	let work = work(Path::new("."))?;
	let spawn = |side: Which, job: &Job, cpus: Option<&[usize]>, dir: &Path| {
		let artifact = loaded.as_ref().filter(|_| matches!(side, Which::Base));
		let process = Process::spawn(job, cpus, preload.as_deref(), dir).inspect_err(|_| {
			if artifact.is_some() {
				reuse_failed.set(true);
			}
		})?;
		if let Some(artifact) = artifact
			&& process.libc != artifact.libc
		{
			let seen = process.libc.clone();
			let _ = process.finish();
			reuse_failed.set(true);
			return Err(format!(
				"{} mapped libc {seen:?}, expected {:?}",
				job.label, artifact.libc
			));
		}
		Ok(process)
	};
	let failed_base = |failed| {
		if loaded.is_some() && failed {
			reuse_failed.set(true);
		}
	};
	let failed_side = |side| move |_: &String| failed_base(matches!(side, Which::Base));
	let mut coin = Coin::seeded();
	let mut times = BTreeMap::new();
	// Each benchmark's other measures, by side: the base's, then the head's.
	let mut details: [BTreeMap<String, Vec<Measure>>; 2] = Default::default();
	let mut alloc_profiles: [BTreeMap<String, crate::heap::Profile>; 2] = Default::default();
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
	// Each changed benchmark's profile, by side, the base's first.
	let mut profiles = BTreeMap::new();
	// Why each changed benchmark that failed to profile has none, until its final verdict.
	let mut unprofiled = BTreeMap::new();
	// Each benchmark's profile, on a standalone run, and whether its clock brackets each call alone.
	let mut hot = BTreeMap::new();
	// The index of the sampling period in `perf::PERIODS` each profile starts at: the coarsest one
	// a profile took after the kernel throttled a finer one, as it likely would again this run.
	let mut period = 0;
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
			// Every benchmark starts on the spread, so one that checks at setup that it may use the
			// host's CPUs can, and narrows to the reserved CPU once its first call ran no other thread.
			// A threaded one keeps the other cores, leased until it is timed and counted. The spread
			// waits for a second CPU where other runs lease every other core, so it is never one.
			let mut spreading = reservation
				.as_ref()
				.map(crate::cores::Reservation::spread)
				.transpose()?;
			let first = spreading
				.as_ref()
				.map(|spread| spread.cpus.clone())
				.or_else(|| exclusive.clone());
			let (mut timed, used, timed_threaded, declared, cpus) = match (&base, &head) {
				(Some(base), Some(head)) => {
					let spawn_pair = |cpus: Option<&[usize]>| -> Result<[Vec<Process>; 2], String> {
						let side = |which: Which, job| {
							Process::replicas(&dir.join(which.name()), |dir| spawn(which, job, cpus, dir))
						};
						let base = side(Which::Base, base)?;
						match side(Which::Head, head) {
							Ok(head) => Ok([base, head]),
							Err(err) => {
								failed_base(Process::finish_all(base).is_err());
								Err(err)
							}
						}
					};
					let mut cpus = first;
					let [mut base, mut head] = spawn_pair(cpus.as_deref())?;
					if narrow(
						spreading.as_ref(),
						reservation.as_ref(),
						&name,
						widen || base.iter().chain(&head).any(|process| process.threaded),
					) {
						// Every one reaped, even when one fails, before the spread is released, so no
						// other run times beside any.
						let finished = Process::finish_all(base);
						failed_base(finished.is_err());
						finished.and(Process::finish_all(head))?;
						spreading = None;
						cpus = exclusive.clone();
						[base, head] = spawn_pair(cpus.as_deref())?;
					}
					let declared = [base[0].throughput, head[0].throughput];
					let sampled = (|| {
						alike(
							&name,
							[&base, &head]
								.map(|side| side.iter().map(|process| (process.timer, process.throughput)).collect()),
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
						let (iterations, pairs) = paired(&mut base, &mut head, compared, &mut coin)?;
						let nanos: Vec<_> = pairs.iter().map(|(b, h)| (b.nanos, h.nanos)).collect();
						// A zero sample cuts sampling short, before the usage estimates have enough samples.
						let timed =
							Times::pairs(base[0].timer, iterations, &nanos).map_err(|err| format!("{name}: {err}"))?;
						ratios.insert(
							name.clone(),
							nanos.iter().map(|&(b, h)| (h as f64 / b as f64).ln()).collect(),
						);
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
					let stopped = base.iter().any(|process| process.stopped);
					let finished = Process::finish_all(base);
					failed_base(stopped || finished.is_err());
					let finished = finished.and(Process::finish_all(head));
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
					let mut process = spawn(side, job, cpus.as_deref(), &dir.join(side.name()))?;
					if narrow(
						spreading.as_ref(),
						reservation.as_ref(),
						&name,
						widen || process.threaded,
					) {
						let finished = process.finish();
						failed_base(matches!(side, Which::Base) && finished.is_err());
						finished?;
						// Released once the wide process has exited, so no other run times beside it.
						spreading = None;
						cpus = exclusive.clone();
						process = spawn(side, job, cpus.as_deref(), &dir.join(side.name()))?;
					}
					let sampled = time_one(&mut process);
					let side_threaded = process.threaded;
					libcs.push((name.clone(), process.libc.take()));
					let declared = process.throughput;
					let stopped = process.stopped;
					let finished = process.finish();
					failed_base(matches!(side, Which::Base) && (stopped || finished.is_err()));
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
						)
						.inspect_err(failed_side(side))?;
						if matches!(side, Which::Base)
							&& let Some(artifact) = &loaded
							&& count_libc != artifact.libc
						{
							failed_base(true);
							return Err(format!(
								"{name} mapped libc {count_libc:?} during counting, expected {:?}",
								artifact.libc
							));
						}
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
					&& let crate::heap::Allocs::Counted {
						measures: allocs,
						profile,
					} = crate::heap::measure(
						job,
						crate::heap::Pass {
							library: heap,
							padded: false,
							valgrind: false,
							// A copy of its own, made now as each timing process's is, so both
							// passes of this side measure the build Cargo's path holds now.
							staged: &crate::Staged::new(&dir.join(side.name()).join("exe")),
							cpus: cpus.as_deref().or(perf.map(|perf| &perf.pmu.cpus[..])),
						},
						declared[i],
						&dir.join(side.name()),
					)
					.inspect_err(failed_side(side))?
					.allocs
				{
					measures.extend(allocs);
					if let Some(profile) = profile {
						alloc_profiles[i].insert(name.clone(), profile);
					}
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
				// On the CPUs the times took, while the run still holds them.
				if let (Some(tracing), Some(cpus)) = (&tracing, cpus.as_deref()) {
					let how = Tracing {
						tracing,
						cpus,
						preload: preload.as_deref(),
						iterations: time.iterations,
						call: time.nanos,
					};
					measures
						.extend(trace(job, how, &dir.join(side.name()).join("trace")).inspect_err(failed_side(side))?);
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
				let derived = crate::diagnose::derive(&measures, true);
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
				for side in &mut alloc_profiles {
					side.remove(&name);
				}
				changes.remove(&name);
				libcs.truncate(libcs_before);
				continue;
			}
			// Pairs of the working tree's processes, launched as the base's and the head's are, on the
			// CPUs the times took while the run still holds them, for how far two processes of the
			// same code stray from no change.
			if let (
				Some(repo),
				Some(head),
				Times::Both {
					base: time,
					ratio,
					judged,
					..
				},
			) = (&repo, &head, &mut timed)
			{
				let store = match &mut store {
					Some(store) => store,
					None => {
						let libc = libcs[libcs_before..].iter().find_map(|(_, libc)| libc.clone());
						let native = match libc {
							Some(libc) => native.with_libc(Some(libc)),
							None => native.clone(),
						};
						store.insert(crate::timing::Store::open(
							&native.with_rustflags(&rustflags[1]).label(),
							repo,
						)?)
					}
				};
				let key = crate::timing::key(&name, time.timer == Timer::Own, compared);
				let drawn = deviations.entry(key.clone()).or_default();
				drawn.clear();
				for pair in 0..store.draws(&key) {
					let dir = dir.join(format!("aa-{pair}"));
					let mut first = Process::replicas(&dir.join("base"), |dir| {
						Process::spawn(head, cpus.as_deref(), preload.as_deref(), dir)
					})?;
					let mut second = Process::replicas(&dir.join("head"), |dir| {
						Process::spawn(head, cpus.as_deref(), preload.as_deref(), dir)
					})?;
					let sampled = paired(&mut first, &mut second, compared, &mut coin);
					// Checked against the run's libc, as every other process is.
					for process in first.iter_mut().chain(&mut second) {
						libcs.push((format!("{name} (A/A)"), process.libc.take()));
					}
					Process::finish_all(first.into_iter().chain(second))?;
					let (iterations, pairs) = sampled?;
					let nanos: Vec<_> = pairs.iter().map(|(b, h)| (b.nanos, h.nanos)).collect();
					let Times::Both { ratio, .. } =
						Times::pairs(time.timer, iterations, &nanos).map_err(|err| format!("{name}: {err}"))?
					else {
						unreachable!("pairs time both sides");
					};
					drawn.push(ratio.value.ln());
				}
				// At the significance each look at the samples has, split across the benchmarks
				// compared, against the floor this run's draws bring it to.
				if let (Some(floor), Some(ratios)) = (store.floor(&key, drawn), ratios.get(&name)) {
					let strict = Estimate::within(ratios.clone(), ALPHA / compared as f64)
						.map(|interval| interval.map(f64::exp));
					*judged = Some((floor, crate::timing::judge(*ratio, strict, &floor, compared)));
				}
			}
			// On the CPUs the times took, while the run still holds them. Wherever the raw interval
			// leaves out no change, which every final verdict's wider interval also leaves out, since
			// the benchmarks that end up paired can be fewer than those judged here.
			if let (Some(sampling), Some(perf), Some(preload), Some(base), Some(head), Some(calls)) =
				(&sampling, perf, &preload, &base, &head, timed.base().zip(timed.head()))
				&& timed.changed()
			{
				let how = Profiling {
					sampling,
					enough: Enough::Span(PROFILED),
					wall: PROFILE_WALL,
					cpus: cpus.as_deref().unwrap_or(&perf.pmu.cpus),
					preload,
					iterations: calls.0.iterations,
					call: calls.0.nanos,
				};
				// The head's only once the base's can be compared with it, and both at one period.
				// A failure waits for the final verdict, which fails the run only for a change it flags.
				let profiled = profile_pair(
					&mut period,
					|period| {
						profile(
							base,
							Profiling {
								sampling: &sampling.every(period),
								..how
							},
							&dir.join("base").join("profile"),
						)?
						.required()
						.map_err(Failure::Other)
					},
					|period| {
						profile(
							head,
							Profiling {
								sampling: &sampling.every(period),
								call: calls.1.nanos,
								..how
							},
							&dir.join("head").join("profile"),
						)?
						.required()
						.map_err(Failure::Other)
					},
				);
				let profiled = profiled.unwrap_or_else(|failed| {
					unprofiled.insert(name.clone(), failed);
					None
				});
				if let Some((base, head)) = profiled {
					// The `prctl`s that start and stop sampling around each call put kernel cycles
					// of their own in each, which a side sampling a whole sample at once lacks.
					if base.0 != head.0 {
						eprintln!(
							"swole: {name}'s clock brackets each {} in the base and each {} in the head, so their samples \
							 hold unlike harness work and name no functions",
							base.0, head.0
						);
					} else {
						profiles.insert(name.clone(), [base.1, head.1]);
					}
				}
			}
			// A standalone run's, on the CPUs its time took, in a process apart from its time's and
			// counters', and a profile that misses samples fails the run, as it has no verdict to wait
			// on. One that took none, as of calls that mostly wait off the CPU, names no functions.
			if checkout.is_none()
				&& let (Some(sampling), Some(perf), Some(preload), Some(head), Times::Head(time)) =
					(&sampling, perf, &preload, &head, &timed)
			{
				// One that times itself is known from its time, so it takes no profiling launch.
				if time.timer == Timer::Own {
					eprintln!(
						"swole: {name} times itself, so its samples could hold work its time leaves out, and name no functions"
					);
					break (timed, declared, watched);
				}
				let how = Profiling {
					sampling,
					enough: Enough::Span(PROFILED),
					wall: PROFILE_WALL,
					cpus: cpus.as_deref().unwrap_or(&perf.pmu.cpus),
					preload,
					iterations: time.iterations,
					call: time.nanos,
				};
				let profiled = backoff(&mut period, |period| {
					profile(
						head,
						Profiling {
							sampling: &sampling.every(period),
							..how
						},
						&dir.join("head").join("profile"),
					)
				})?;
				match profiled {
					Profiled::Sampled { window, profile } => {
						hot.insert(name.clone(), (window == "call", profile));
					}
					Profiled::Unsampled(why) => eprintln!("swole: {why}, so it names no hot functions"),
					Profiled::Own => {}
				}
			}
			break (timed, declared, watched);
		};
		// A paired rate changes as the work each call does over the paired time ratio, which the
		// time's own change is, rather than as its sides' medians do.
		if let (Times::Both { ratio, base: time, .. }, [Some(base), Some(head)]) = (&timed, declared)
			&& time.timer == Timer::Wall
			&& let Some(scale) = head.scale(base)
		{
			changes.entry(name.clone()).or_default().insert(
				"throughput".to_owned(),
				metrics::Paired::rate(scale / ratio.value - 1.0),
			);
		}
		if threaded.contains(&name) {
			// Linux says so where it leases CPUs for it, which Windows does not.
			#[cfg(windows)]
			eprintln!("swole: {name}: other threads observed");
			seen.insert(name.clone(), true);
		} else if cfg!(windows) {
			// The harness sees a thread run inside a sample by its cycles or its attach and detach
			// notifications, which miss one created to skip them however long it lives, and the ETW
			// session's counts see only the calls they count, so seeing none
			// leaves the report's `threaded` out rather than saying the benchmark ran alone.
			if [&base, &head].into_iter().flatten().all(|job| job.watched()) {
				if watched {
					eprintln!(
						"swole: {name}: thread coverage unknown (thread cycles and starts, and counted calls only)"
					);
				} else {
					eprintln!("swole: {name}: thread coverage unknown (thread cycles and starts only)");
				}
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
	// Again over the benchmarks that paired, fewer than both sides have where a timer changed, which
	// split the significance alone: each still has an interval, at a larger share than it sampled for.
	// A shard knows only its own slice's pairs, so it keeps the suite's count, which merging its
	// report with the other shards' judges again over every pair.
	let paired_count = match suite {
		Some(_) => compared,
		None => times
			.values()
			.filter(|times| matches!(times, Times::Both { .. }))
			.count(),
	};
	for (name, times) in &mut times {
		if let Times::Both {
			ratio,
			judged: Some((floor, judged)),
			..
		} = times && let Some(ratios) = ratios.get(name)
		{
			let strict =
				Estimate::within(ratios.clone(), ALPHA / paired_count as f64).map(|interval| interval.map(f64::exp));
			*judged = crate::timing::judge(*ratio, strict, floor, paired_count);
		}
	}
	// Only once every process agreed on the libc the store is keyed by.
	if let Some(store) = store {
		store.learn(&deviations)?;
	}
	// Each shard's, for the merge to fail on as this run does, should it flag the change.
	let unprofiled_why: BTreeMap<String, String> = unprofiled
		.iter()
		.map(|(name, (_, err))| (name.clone(), err.clone()))
		.collect();
	// Before the output it names is removed, and the saved builds are blamed only for the base's.
	unprofiled_flagged(&times, unprofiled).map_err(|(side, err)| {
		failed_base(side == Which::Base);
		err
	})?;
	// Every process exited cleanly, so the run's output is no longer evidence.
	std::fs::remove_dir_all(&work).map_err(|e| format!("cannot remove {}: {e}", work.display()))?;
	let publication = options
		.save_builds
		.as_deref()
		.zip(pending_export)
		.map(|(path, export)| (bench_builds::Destination::reserve(path), export));
	let [base_native, head_native] = rustflags.each_ref().map(|flags| native.with_rustflags(flags));
	let [base_host, head_host] = [&base_native, &head_native].map(Native::label);
	eprintln!("swole: fingerprint {head_host}");
	let paired = checkout.is_some();
	let environment_changed = base_host != head_host;
	let (rendered, order) = table(&times, paired, &details, environment_changed);
	print!("{rendered}");
	if let Some(kernel) = kernel.filter(|_| !every.is_empty()) {
		let names: Vec<&str> = every.iter().map(String::as_str).collect();
		// The kernel's work to start and stop counting stays in an inherited count, which no
		// read in user space keeps out, and a floor would take other threads' work with it.
		let kernel = if cfg!(windows) {
			""
		} else if kernel {
			" Each :k count of theirs also holds the kernel's own work to start and stop counting, some 10,000 to \
			 20,000 instructions a call, and more with each thread alive."
		} else {
			""
		};
		// Windows' session counts each thread's stretches on a CPU, which no counter inherits.
		let how = if cfg!(windows) {
			"each thread's stretches on a CPU, of one that ran across a call's edge its share by time"
		} else {
			"counters each inherits"
		};
		println!(
			"\nOther threads ran beside {}, so bench counted every thread with {how}, each counter the median of \
			 {SAMPLES} counts, with their least and most ({}), which the scheduler moves.{kernel}",
			names.join(", "),
			metrics::SAMPLED
		);
	}
	let [base_details, head_details] = &details;
	// The functions behind each change follow the details, of the same benchmarks in their order.
	let pick = metrics::Pick::new(order, options.all_details, paired);
	print!(
		"{}",
		metrics::details(paired.then_some(base_details), head_details, &changes, &pick)
	);
	// Each benchmark whose Windows counts are mostly the edges' own work, which no diagnosis,
	// cause, or scaling fit reads, said rather than left silent.
	for (name, measures) in head_details {
		let base = base_details
			.get(name)
			.filter(|_| paired)
			.and_then(|measures| crate::diagnose::edge_share(measures));
		let (side, share) = match (crate::diagnose::edge_share(measures), base) {
			(Some(share), _) => ("its counts", share),
			(None, Some(share)) => ("its base's counts", share),
			(None, None) => continue,
		};
		eprintln!(
			"swole: {name}: no diagnosis reads {side}: the edges' own work is {:.0}% of the least, past {:.0}%",
			100.0 * share,
			100.0 * crate::diagnose::EDGES
		);
	}
	let [base_timed, head_timed] = swept(&times, &details);
	print!("{}", crate::scaling::table(paired.then_some(&base_timed), &head_timed));
	// A standalone run's own findings; a paired run's causes say why it moved instead.
	let findings = if paired {
		BTreeMap::new()
	} else {
		findings(&times, head_details, &alloc_profiles[1], &head_timed, &every)
	};
	if let Some(sampling) = &sampling {
		print!("{}", crate::profile::table(&profiles, pick.names(), sampling.sampler));
		print!(
			"{}",
			crate::profile::hottest(&hot, times.len(), options.all_details, sampling.sampler)
		);
	}
	print!("{}", crate::diagnose::table(&findings, options.all_details));
	let sha = checkout.as_ref().map(|checkout| checkout.sha.as_str());
	if let Some(out) = &options.out {
		file(&times, &details, [&base_host, &head_host], sha)?.write(out)?;
		eprintln!("swole: wrote {}", out.display());
	}
	if let Some(path) = &options.report {
		let functions = functions(&profiles, &hot);
		let profiles = BenchProfiles {
			functions: &functions,
			allocations: &alloc_profiles,
			findings: &findings,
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
		if let (Some(suite), Some(head_tree)) = (&suite, &head_tree) {
			report.shard(
				suite,
				head_tree,
				times
					.iter()
					.map(|(name, times)| {
						let entry = crate::shard::Entry::of(times, ratios.get(name), unprofiled_why.get(name));
						(name.clone(), entry)
					})
					.collect(),
			);
		}
		report.write(path)?;
		eprintln!("swole: wrote {}", path.display());
	}
	if let Some((destination, export)) = publication {
		export.write(&destination?, &native)?;
	}
	Ok(())
}

/// Whether `name`'s processes, started on `spreading`, narrow to the reserved CPU, since no other
/// thread ran beside its first call; one that ran one keeps the spread, as one CPU would serialize
/// its threads.
fn narrow(
	spreading: Option<&crate::cores::Spread>,
	reservation: Option<&crate::cores::Reservation>,
	name: &str,
	threaded: bool,
) -> bool {
	let (Some(spread), Some(reservation)) = (spreading, reservation) else {
		return false;
	};
	if threaded {
		eprintln!(
			"swole: {name} runs other threads, so it times on CPUs {}, every core no other swole run leases, rather \
			 than CPU {} alone",
			perf::list(&spread.cpus),
			reservation.cpu()
		);
		return false;
	}
	true
}

/// What the process used over `samples`, each a call's share of its sample's, user and system
/// time sampled within the least and most one sample used, since the tick splits a sample's CPU
/// time between them, a sample charged none of one included, so a short run's side overlaps the
/// ones it reads the same as and a clock estimated over user time is left out where that spans
/// zero, the kernel's share of it, and how busy it kept the CPUs, when its harness says what it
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
		// Ticks are whole, so a sample charged none used less than one, a reading the range keeps;
		// a ratio over it leaves itself out where the range reaches zero.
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

/// Counts `job`'s benchmark with each of `perf`'s passes as `how` says, its output under `dir`:
/// with counters every thread inherits when its samples saw another thread run, or once a pass of
/// the calling thread's counters sees one, whose work they miss. Counted by every thread, what the
/// scheduler runs beside a call moves the count, so each pass counts [`SAMPLES`] times.
fn count(job: &Job, perf: &perf::Perf, how: Counting, dir: &Path) -> Result<(Counted, Option<String>), String> {
	if !how.threaded {
		match passes(job, &perf.passes, how, dir, false)? {
			Passes::Measures(measures, libc) => {
				let every_thread = false;
				return Ok((Counted { measures, every_thread }, libc));
			}
			Passes::Threaded => {}
		}
	}
	let mut rounds = Vec::new();
	let mut libcs: Vec<(String, Option<String>)> = Vec::new();
	for round in 1..=SAMPLES {
		let label = format!("{} (every thread, count {round})", job.label);
		match passes(job, &perf.passes, how, &dir.join(format!("threads-{round}")), true)? {
			Passes::Measures(measures, libc) => {
				rounds.push(measures);
				libcs.push((label, libc));
			}
			Passes::Threaded => unreachable!("counters every thread inherits count a threaded call"),
		}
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
	/// When it has sampled enough, and how long it may take in all before it has.
	enough: Enough,
	wall: Duration,
	/// The CPUs its times took, which it samples on.
	cpus: &'a [usize],
	/// The library its process runs under, as a timed one does.
	preload: &'a Path,
	/// The iterations each of its samples takes, as each timed one did.
	iterations: u64,
	/// The side's median nanoseconds a call, as timing found.
	call: f64,
}

/// When a profile has sampled enough of a benchmark's calls.
#[derive(Clone, Copy)]
enum Enough {
	/// Once its calls took this long, as timing's median call says.
	Span(Duration),
	/// Once it holds this many samples.
	Samples(u64),
}

impl Enough {
	/// Whether `calls` calls of `call` nanoseconds each, which took `samples`, are enough.
	fn reached(self, calls: u64, call: f64, samples: &crate::profile::Samples) -> bool {
		match self {
			Self::Span(span) => timed(calls, call) >= span,
			Self::Samples(count) => samples.count() >= count,
		}
	}
}

/// What a profile found, when none of its samples went missing.
enum Profiled<T = crate::profile::Profile> {
	/// The benchmark times itself, so its samples could hold work its time leaves out.
	Own,
	/// Its calls ran too few cycles for a sample, as this says.
	Unsampled(String),
	/// What its clock brackets, `sample` or `call`, and what its samples resolve to.
	Sampled { window: String, profile: T },
}

/// A profile's samples, as [`sample`] hands them to be resolved.
pub(crate) struct Taken<'a> {
	pub samples: &'a crate::profile::Samples,
	/// The process's `/proc/<pid>/maps`.
	pub maps: &'a str,
	/// What its clock brackets: `sample`, a sample's calls at once, or `call`, each call alone.
	pub window: &'a str,
	/// How many calls its samples took, and what they took at timing's median call.
	pub calls: u64,
	pub timed: Duration,
	/// The cycles each sample stands for.
	pub period: u64,
	/// The executable the process ran, a copy of the job's that exists until resolving ends.
	pub executable: Option<&'a Path>,
	/// Whether another thread ran beside the benchmark.
	pub threaded: bool,
}

impl Profiled {
	/// Its window and profile, none for a benchmark that times itself, and an error for one that
	/// took no samples, as a change it is to explain must have.
	fn required(self) -> Result<Option<(String, crate::profile::Profile)>, String> {
		match self {
			Self::Own => Ok(None),
			Self::Unsampled(why) => Err(why),
			Self::Sampled { window, profile } => Ok(Some((window, profile))),
		}
	}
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

/// Runs `attempt` at each of `perf::PERIODS` from the `at`th on, coarser while the kernel
/// throttles its sampling, leaving `at` at the period that took: what it found there. Fails closed
/// when even the coarsest is throttled, since omitting the throttled stretches skews function shares.
fn backoff<T>(at: &mut usize, mut attempt: impl FnMut(u64) -> Result<T, Failure>) -> Result<T, String> {
	loop {
		match attempt(perf::PERIODS[*at]) {
			Ok(found) => return Ok(found),
			Err(Failure::Throttled(err)) if *at + 1 == perf::PERIODS.len() => {
				return Err(format!("{err}, even every {} cycles", perf::PERIODS[*at]));
			}
			Err(Failure::Throttled(_)) => *at += 1,
			Err(Failure::Other(err)) => return Err(err),
		}
	}
}

/// Profiles the base, then the head, from the `at`th of `perf::PERIODS` on, until both took at the
/// same period, which it leaves `at` at, so their functions' shares compare at one resolution:
/// whichever side was throttled into a coarser period than the other's takes the other again at
/// that one. None once either side names no functions, and which side failed otherwise.
fn profile_pair<T, U>(
	at: &mut usize,
	mut base: impl FnMut(u64) -> Result<Option<T>, Failure>,
	mut head: impl FnMut(u64) -> Result<Option<U>, Failure>,
) -> Result<Option<(T, U)>, (Which, String)> {
	let Some(mut base_found) = backoff(at, &mut base).map_err(|err| (Which::Base, err))? else {
		return Ok(None);
	};
	let mut based = *at;
	let Some(mut head_found) = backoff(at, &mut head).map_err(|err| (Which::Head, err))? else {
		return Ok(None);
	};
	let mut headed = *at;
	// Each side only ever moves coarser, from the other's period, so this ends at the last period
	// at the latest.
	while based != headed {
		if based < headed {
			let Some(found) = backoff(at, &mut base).map_err(|err| (Which::Base, err))? else {
				return Ok(None);
			};
			(based, base_found) = (*at, found);
		} else {
			let Some(found) = backoff(at, &mut head).map_err(|err| (Which::Head, err))? else {
				return Ok(None);
			};
			(headed, head_found) = (*at, found);
		}
	}
	Ok(Some((base_found, head_found)))
}

/// Fails with the first of `unprofiled`'s profile failures, by benchmark and with the side that
/// failed, whose change `times`'s final verdict flags, and says why each other one has no profile.
fn unprofiled_flagged(
	times: &BTreeMap<String, Times>,
	unprofiled: BTreeMap<String, (Which, String)>,
) -> Result<(), (Which, String)> {
	for (name, (side, err)) in unprofiled {
		if times.get(&name).is_some_and(Times::flagged) {
			return Err((side, err));
		}
		eprintln!("swole: {name} has no profile, which its unchanged verdict leaves out: {err}");
	}
	Ok(())
}

/// Profiles `job`'s benchmark as `how` says, its output under `dir`, in a timed process of its own
/// whose clock starts and stops the sampling, so its samples take neither the time's nor the
/// counters' place: what its clock brackets, and the functions behind its samples. None when the
/// benchmark times itself, whose calls may hold work its time leaves out.
fn profile(job: &Job, how: Profiling, dir: &Path) -> Result<Profiled, Failure> {
	let profiled = sample(job, how, dir, |taken| {
		let profile = taken.samples.resolve(taken.maps, taken.calls)?;
		if profile
			.bare
			.iter()
			.any(|object| Some(Path::new(object)) == taken.executable)
		{
			eprintln!(
				"swole: {} has neither symbols nor debug info, so its samples name no function: a profile that sets \
				 `strip` past what bench builds with removes them",
				job.label
			);
		}
		Ok(profile)
	})?;
	if let Profiled::Own = profiled {
		eprintln!(
			"swole: {} times itself, so its samples could hold work its time leaves out, and name no functions",
			job.label
		);
	}
	Ok(profiled)
}

/// Samples `job`'s benchmark as [`profile`] does, and what `resolve` makes of the samples.
fn sample<T>(
	job: &Job,
	how: Profiling,
	dir: &Path,
	resolve: impl FnOnce(&Taken) -> Result<T, String>,
) -> Result<Profiled<T>, Failure> {
	#[cfg(target_os = "linux")]
	{
		// Kept until its symbols are resolved, and removed however the profile ends.
		let (mut command, _copied) = Process::command(job, Some(how.cpus), Some(how.preload), dir, true)?;
		// The kernel names a mapping by its real path, which is the copy's.
		let executable = std::fs::canonicalize(command.get_program()).ok();
		let armed = crate::profile::arm(&mut command, how.sampling, how.cpus)?;
		let mut process = Process::start(&job.label, command, None, dir)?;
		let sampler = how.sampling.sampler;
		let mut rings = armed.rings(process.child.id(), sampler)?;
		let Some(window) = process.profiles.take() else {
			let failure = profiled_nothing(&job.label, &process.dir);
			process.finish()?;
			return Err(failure.into());
		};
		if window == "own" {
			process.finish()?;
			return Ok(Profiled::Own);
		}
		// A sample to warm up, as timing's calibration does, which the profile drops with setup's.
		rings.during(|| process.sample(how.iterations))?.0?;
		// Where the scheduling check starts, so a perf session that held the PMU only during the
		// warm-up neither fails the profile nor hides a later one.
		let warm = rings.times()?;
		let started = Instant::now();
		let mut calls = 0;
		let mut samples = crate::profile::Samples::new(sampler);
		// A throttled profile is retried at a coarser period, so sampling on would only waste its time.
		while !how.enough.reached(calls, how.call, &samples) && samples.throttled == 0 && started.elapsed() < how.wall {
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
			return Ok(Profiled::Unsampled(format!(
				"{}: profiling its calls for {} ms took no samples",
				job.label,
				timed(calls, how.call).as_millis()
			)));
		}
		let profile = resolve(&Taken {
			samples: &samples,
			maps: &maps,
			window: &window,
			calls,
			timed: timed(calls, how.call),
			period: how.sampling.attr.sample_period,
			executable: executable.as_deref(),
			threaded,
		})?;
		Ok(Profiled::Sampled { window, profile })
	}
	#[cfg(not(target_os = "linux"))]
	{
		let _ = (job, how, dir, resolve);
		unreachable!("sampling is Linux's")
	}
}

/// What `swole inspect --native` samples of `job`'s benchmark, run on `cpu` under `preload`, its
/// output under `dir`: timed alone first, as `bench` times it, then sampled with `sampling` until it
/// holds [`INSPECTED`] samples, at a coarser period while the kernel throttles it, as `bench`'s
/// profiles are, which `resolve` makes something of while the executable they ran is there to read.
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
		enough: Enough::Samples(INSPECTED),
		wall: INSPECT_WALL,
		cpus: &cpus,
		preload,
		iterations: time.iterations,
		call: time.nanos,
	};
	let profiled = backoff(&mut 0, |period| {
		sample(
			job,
			Profiling {
				sampling: &sampling.every(period),
				..how
			},
			&dir.join("profile"),
			&mut resolve,
		)
	})?;
	match profiled {
		Profiled::Sampled { profile, .. } => Ok(profile),
		Profiled::Unsampled(why) => Err(why),
		Profiled::Own => Err(format!(
			"{} times itself, so its samples could hold work its time leaves out: swole inspect --native samples \
			 only what swole's clock brackets",
			job.label
		)),
	}
}

/// How a benchmark's trace runs.
#[derive(Clone, Copy)]
struct Tracing<'a> {
	tracing: &'a crate::offcpu::Tracing,
	/// The CPUs its times took, which it traces on.
	cpus: &'a [usize],
	/// The library its process runs under, as a timed one does.
	preload: Option<&'a Path>,
	/// The iterations a timed sample took, which none of its samples takes more of.
	iterations: u64,
	/// The side's median nanoseconds a call, as timing found.
	call: f64,
}

/// The failure of a harness target asked to profile that never said what its clock brackets.
fn profiled_nothing(label: &str, dir: &Path) -> String {
	format!(
		"{label} printed no {}record though asked to profile; its output is in {}",
		PROFILES,
		dir.display()
	)
}

/// Where `job`'s benchmark's threads wait off the CPU, as `how` says, its output under `dir`: a
/// timed process of its own records its threads' context switches, wakeups, and futex calls while its clock
/// runs, so the records take neither the time's nor the counters' place. A call's share of each
/// wait, or none when the benchmark times itself, whose calls may hold waits its time leaves out.
fn trace(job: &Job, how: Tracing, dir: &Path) -> Result<Vec<Measure>, String> {
	#[cfg(target_os = "linux")]
	{
		// Kept until its locks are resolved, and removed however the trace ends.
		let (mut command, _copied) = Process::command(job, Some(how.cpus), how.preload, dir, true)?;
		let tracing = how.tracing.clone();
		let armed = crate::profile::hand(
			&mut command,
			how.cpus,
			crate::offcpu::Tracing::EVENTS,
			move |cpu, fds| tracing.open(cpu, fds),
		)?;
		let mut process = Process::start(&job.label, command, None, dir)?;
		let mut rings = crate::offcpu::Rings::new(how.tracing, armed.receive()?, process.child.id())?;
		let Some(window) = process.profiles.take() else {
			let failure = profiled_nothing(&job.label, &process.dir);
			process.finish()?;
			return Err(failure);
		};
		if window == "own" {
			process.finish()?;
			eprintln!(
				"swole: {} times itself, so its calls could hold waits its time leaves out, and it has no off-CPU waits",
				job.label
			);
			return Ok(Vec::new());
		}
		// A call to warm up, which the trace drops with setup's.
		rings.during(|| process.sample(1))?.0?;
		let started = Instant::now();
		let mut calls = 0;
		// Samples grow from one call, doubling while one takes under a slice of the wall clock, to
		// as many calls as a timed one: the rings take every process's records on their CPUs, and
		// a clock that brackets each call alone starts and stops the events on each CPU each call.
		let (mut iterations, mut most) = (1, how.iterations);
		let mut samples = Vec::new();
		while timed(calls, how.call) < TRACED && started.elapsed() < TRACE_WALL {
			let begun = Instant::now();
			let (sample, drained) = rings.during(|| process.sample(iterations))?;
			sample?;
			// A record dropped would leave a wait open, or never open one, so a sample whose events
			// lost any counts nothing, and no later sample takes as many calls.
			if drained.lost > 0 {
				most = (iterations / 2).max(1);
				iterations = most;
				continue;
			}
			// Its clock times each call alone, or the whole sample, and a window the trace missed,
			// as one a thread the benchmark moved off the traced CPUs opened, would hide its waits.
			let waits = drained.waits();
			let windows = if window == "call" { iterations } else { 1 };
			if waits.windows != windows {
				process.finish()?;
				return Err(format!(
					"{}: its trace saw {} of a sample's {windows} timed windows, as when the benchmark moves its thread off the CPUs swole leased it, so its waits would go unseen",
					job.label, waits.windows
				));
			}
			calls += iterations;
			samples.push((waits, iterations));
			if begun.elapsed() < TRACE_SLICE {
				iterations = (iterations * 2).min(most);
			}
		}
		if samples.is_empty() {
			process.finish()?;
			return Err(format!(
				"{}: every sample of its trace lost records its ring buffers had no room for, of its own calls' context switches, wakeups, and futex calls or other processes' on its CPUs",
				job.label
			));
		}
		let path = format!("/proc/{}/maps", process.child.id());
		let maps = std::fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
		process.finish()?;
		let locks = crate::offcpu::locks(samples.iter().flat_map(|(waits, _)| waits.sites()), &maps)?;
		Ok(crate::offcpu::measures(&samples, &locks))
	}
	#[cfg(not(target_os = "linux"))]
	{
		let _ = (job, how, dir);
		unreachable!("tracing is Linux's")
	}
}

/// What one round of passes, with extra samples for top-down counters, found.
enum Passes {
	/// Each counter's share of a call, and the benchmark's libc.
	Measures(Vec<Measure>, Option<String>),
	/// Another thread ran beside a call, whose work counters of the calling thread miss.
	Threaded,
}

/// Counts each pass in its own process under `dir`. A single-threaded count repeats only the
/// passes needed for the top-down spread, and on Windows every pass, whose counts hold the kernel's
/// work at each call's edges. The caller repeats inherited counts as whole rounds.
fn passes(job: &Job, plan: &[perf::Pass], how: Counting, dir: &Path, every_thread: bool) -> Result<Passes, String> {
	let Counting {
		cpus,
		preload,
		iterations,
		throughput,
		..
	} = how;
	let mut values: Vec<Vec<_>> = Vec::with_capacity(plan.len());
	let mut libcs: Vec<(String, Option<String>)> = Vec::new();
	let passes = plan.iter().enumerate().flat_map(|(i, pass)| {
		let samples = if !every_thread && (cfg!(windows) || pass.has_topdown()) {
			SAMPLES
		} else {
			1
		};
		(0..samples).map(move |round| (i, pass, round))
	});
	for (i, pass, round) in passes {
		let dir = dir.join(format!("pass-{}", i + 1));
		let dir = if round == 0 {
			values.push(Vec::new());
			dir
		} else {
			dir.join(format!("sample-{}", round + 1))
		};
		std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
		let file = |name: &str| {
			std::fs::File::create(dir.join(name))
				.map_err(|e| format!("cannot create {}: {e}", dir.join(name).display()))
		};
		let mut command = job.command();
		perf::launch(
			&mut command,
			cpus,
			pass,
			perf::Launch {
				fixed: false,
				every_thread,
			},
		);
		command.env(perf::ITERATIONS, iterations.to_string());
		// Bench keeps ASLR and unpadded stacks; preload threads.so without 1 MiB padding.
		let env = match preload {
			Some(preload) => crate::environment(&command, preload, &job.label, false)?,
			None => crate::launched(&command),
		};
		command
			.env_clear()
			.envs(env)
			.stdin(Stdio::null())
			.stdout(file("stdout")?)
			.stderr(file("stderr")?);
		#[cfg(windows)]
		let (status, ran) = crate::etw::broker::run(command, cpus, pass).map_err(|err| format!("{}: {err}", job.label))?;
		#[cfg(not(windows))]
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
		let readings = perf::readings(&text, pass.len()).map_err(|err| format!("{}: {err}", job.label))?;
		match readings.as_slice() {
			[] => {
				return Err(format!(
					"{} printed no count; its output is in {}",
					job.label,
					dir.display()
				));
			}
			[reading] => {
				let verified = reading
					.libc
					.as_deref()
					.map(crate::fingerprint::validate_libc_record)
					.transpose()?;
				libcs.push((job.label.clone(), verified));
				if reading.threaded && !every_thread {
					return Ok(Passes::Threaded);
				}
				// The counts the session holds between the windows' edges, where another thread may run too.
				#[cfg(windows)]
				let reading = &ran
					.count(reading, every_thread)
					.map_err(|err| format!("{}: {err}; its output is in {}", job.label, dir.display()))?;
				#[cfg(windows)]
				if reading.threaded && !every_thread {
					return Ok(Passes::Threaded);
				}
				// Over the calls the harness counted, stratified over the sample's iterations.
				let calls = reading.calls.ok_or_else(|| {
					format!(
						"{} counted over {iterations} iterations but never said how many calls; its output is in {}",
						job.label,
						dir.display()
					)
				})?;
				values[i].push((reading.values.clone(), calls));
			}
			_ => {
				return Err(format!(
					"{} counted more than one benchmark; its output is in {}",
					job.label,
					dir.display()
				));
			}
		}
	}
	let libc = crate::fingerprint::require_single_libc(
		libcs.iter().map(|(label, libc)| (label.as_str(), libc.as_deref())),
		cfg!(target_os = "linux"),
	)?;
	let measures = perf::sampled_measures(plan, &values).map_err(|err| format!("{}: {err}", job.label))?;
	// The edges' own work each count holds, which decides whether a diagnosis reads them.
	#[cfg(windows)]
	let measures = [measures, crate::etw::edges()].concat();
	Ok(Passes::Measures(measures, libc))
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
/// ratio, until the interval around those logs' median is tight, or, when `apart` gives a
/// significance, the interval at that one leaves out no change, at a checkpoint after the floor, or
/// until the cap or, short of that, the fewest samples: `fewest`, from the first checkpoint on,
/// which none of those stops cuts short.
/// A sample of no time has a log that is not finite, which stops them for whoever reads the samples
/// to refuse by the benchmark's name.
fn until<T>(
	apart: Option<f64>,
	fewest: usize,
	mut take: impl FnMut() -> Result<(T, Duration, f64), String>,
) -> Result<Vec<T>, String> {
	let mut taken = Vec::new();
	let mut logs = Vec::new();
	let mut spent = Duration::ZERO;
	let (mut looks, mut next) = (0, fewest);
	loop {
		let (item, wall, log) = take()?;
		spent += wall;
		taken.push(item);
		if !log.is_finite() {
			return Ok(taken);
		}
		logs.push(log);
		if taken.len() < fewest {
			continue;
		}
		if spent >= CAP {
			return Ok(taken);
		}
		if looks < CHECKPOINTS && taken.len() == next {
			next *= 2;
			if spent >= FLOOR {
				looks += 1;
				if settled(&logs, apart) || (taken.len() == fewest && spent >= SLOW) {
					return Ok(taken);
				}
			}
		}
	}
}

/// Whether the interval around the median of `logs` is tight, or, when `apart` gives a
/// significance, the interval at that one leaves out zero: the one a verdict judges, so pairs never
/// stop on a change too slight for it.
fn settled(logs: &[f64], apart: Option<f64>) -> bool {
	let interval = Estimate::median(logs.to_vec(), ALPHA);
	let apart = apart
		.and_then(|alpha| Estimate::within(logs.to_vec(), alpha))
		.is_some_and(|interval| interval.lower > 0.0 || interval.upper < 0.0);
	apart || (interval.upper - interval.lower) / 2.0 <= TIGHT
}

/// Samples `side` alone until its time is known well enough.
fn alone(side: &mut dyn Side) -> Result<(u64, Vec<Sample>), String> {
	let iterations = calibrate(&mut [&mut *side])?;
	let samples = until(None, MIN_SAMPLES, || {
		let sample = side.sample(iterations)?;
		let log = (sample.nanos as f64 / iterations as f64).ln();
		let wall = sample.wall;
		Ok((sample, wall, log))
	})?;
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
		time: Time::median(side.timer, iterations, nanos),
		used: measured(samples.iter(), iterations),
	})
}

/// Samples `base` and `head`, as many processes of each, in pairs, in an order `coin` draws anew
/// for each, until their change is known well enough: the iterations each sample took, and each
/// pair, the base's first. Pair `i` takes base process `i mod n` and head process `i + i / n mod n`,
/// so each process takes as many pairs as any other and, every `n²` pairs, pairs with each of the
/// other side's: one that landed badly moves a minority of the pairs, which the median leaves out,
/// rather than every one. A run comparing `compared` benchmarks takes as many pairs as [`fewest`]
/// says and stops on a change at the significance its verdict has, so every comparison and A/A
/// pair of it samples alike.
fn paired<B: Side, H: Side>(
	base: &mut [B],
	head: &mut [H],
	compared: usize,
	coin: &mut Coin,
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
	let pairs = until(Some(ALPHA / compared.max(1) as f64), fewest(compared), || {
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
	})?;
	Ok((iterations, pairs))
}

/// Fails unless every process of each side declared the timer and throughput its first did, as
/// processes of one executable do: a pair of unlike ones would time apart what no side changed.
fn alike(name: &str, sides: [Vec<(Timer, Option<metrics::Throughput>)>; 2]) -> Result<(), String> {
	if sides
		.iter()
		.any(|side| side.iter().any(|declared| Some(declared) != side.first()))
	{
		return Err(format!(
			"{name}: processes of one executable declared unlike timers or throughputs"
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
	pub(crate) fn median(values: Vec<f64>, alpha: f64) -> Self {
		let n = values.len();
		Self::within(values, alpha)
			.unwrap_or_else(|| panic!("{n} samples are too few for an interval of {alpha} significance"))
	}

	/// The [median](Self::median) of `values` and its interval, none when they are too few for an
	/// interval of `alpha` significance.
	pub(crate) fn within(mut values: Vec<f64>, alpha: f64) -> Option<Self> {
		values.sort_by(f64::total_cmp);
		let n = values.len();
		let value = if n % 2 == 1 {
			values[n / 2]
		} else {
			(values[n / 2 - 1] + values[n / 2]) / 2.0
		};
		let k = rank(n, alpha)?;
		Some(Self {
			value,
			lower: values[k - 1],
			upper: values[n - k],
		})
	}

	pub(crate) fn map(self, f: impl Fn(f64) -> f64) -> Self {
		Self {
			value: f(self.value),
			lower: f(self.lower),
			upper: f(self.upper),
		}
	}
}

/// The fewest pairs whose interval at the significance a run comparing `compared` benchmarks leaves
/// each has any order statistics, so every paired change gets a verdict.
fn fewest(compared: usize) -> usize {
	(MIN_SAMPLES..)
		.find(|&n| rank(n, ALPHA / compared.max(1) as f64).is_some())
		.expect("enough pairs give any significance an interval")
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

/// One side's median time in nanoseconds an iteration, with its timer kind and sample size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Time {
	pub nanos: f64,
	pub timer: Timer,
	pub iterations: u64,
}

impl Time {
	fn median(timer: Timer, iterations: u64, nanos: Vec<f64>) -> Self {
		Self {
			nanos: Estimate::median(nanos, ALPHA).value,
			timer,
			iterations,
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
		/// Its floor and what the change says against it, once the run has judged it.
		judged: Option<(crate::timing::Floor, crate::timing::Judged)>,
	},
	Unlike {
		base: Time,
		head: Time,
	},
}

impl Times {
	/// The times of a benchmark both sides have, from pairs of samples, the base's first.
	fn pairs(timer: Timer, iterations: u64, pairs: &[(u64, u64)]) -> Result<Self, String> {
		let base = each(iterations, pairs.iter().map(|&(base, _)| base))?;
		let head = each(iterations, pairs.iter().map(|&(_, head)| head))?;
		// Each pair's ratio, in logs, so a pair twice as slow weighs as one twice as fast.
		let ratios = base.iter().zip(&head).map(|(b, h)| (h / b).ln()).collect();
		Ok(Self::Both {
			base: Time::median(timer, iterations, base),
			head: Time::median(timer, iterations, head),
			ratio: Estimate::median(ratios, ALPHA).map(f64::exp),
			judged: None,
		})
	}

	/// Whether both sides have it and its interval leaves out no change.
	fn changed(&self) -> bool {
		matches!(self, Self::Both { ratio, .. } if ratio.lower > 1.0 || ratio.upper < 1.0)
	}

	/// Whether it ranks as moved: past its floor by its verdict where it has one, and by its raw
	/// interval otherwise.
	pub(crate) fn flagged(&self) -> bool {
		match self {
			Self::Both {
				judged: Some((_, judged)),
				..
			} => judged.verdict != crate::timing::Verdict::Unchanged,
			_ => self.changed(),
		}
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
/// largest changes whose interval excludes none first, then added, removed, or timer-changed
/// benchmarks, then the rest, with a likely cause beside each regression its measures explain. And
/// each benchmark in the table's order, with whether it moved.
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
				Times::Both { ratio, judged, .. } => {
					// Judged against its floor where it has one, as every paired run's has, and by its
					// interval alone otherwise.
					let moved = times.flagged();
					let note = match judged {
						Some((_, judged)) if judged.verdict == crate::timing::Verdict::Unchanged => {
							" (within noise)".to_owned()
						}
						Some((_, judged)) if judged.times.is_infinite() => " (no noise observed)".to_owned(),
						// Rounded up, so a change past its threshold never reads as equal to it.
						Some((_, judged)) => format!(" ({:.1}× noise)", (judged.times * 10.0).ceil() / 10.0),
						None => String::new(),
					};
					metrics::Row {
						name,
						cells: cells(
							&format!("{}{note}{environment}", percent(ratio.value)),
							&format!("{} to {}", percent(ratio.lower), percent(ratio.upper)),
						),
						rank: if moved {
							metrics::Rank::Moved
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
		let allocs_label = crate::heap::fingerprint(host, false);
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

/// Each profiled benchmark's functions as `--report` writes them, by side: both of a changed
/// benchmark's from `paired`, or the head's alone from a standalone run's `hot`.
fn functions(
	paired: &BTreeMap<String, [crate::profile::Profile; 2]>,
	hot: &BTreeMap<String, (bool, crate::profile::Profile)>,
) -> BTreeMap<String, serde_json::Value> {
	let paired = paired.iter().map(|(name, [base, head])| {
		let functions = serde_json::json!({
			"base": crate::profile::report(base),
			"head": crate::profile::report(head),
		});
		(name.clone(), functions)
	});
	let hot = hot.iter().map(|(name, (_, head))| {
		(
			name.clone(),
			serde_json::json!({ "head": crate::profile::report(head) }),
		)
	});
	paired.chain(hot).collect()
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
		let mut allocations = serde_json::Map::new();
		for (i, (side, time)) in [("base", timed.base()), ("head", timed.head())].into_iter().enumerate() {
			let Some(time) = time else { continue };
			let mut measures = vec![Measure::new("time", time.nanos, UNIT)];
			measures.extend(details[i].get(name).cloned().unwrap_or_default());
			if let Some(profile) = profiles.allocations[i].get(name) {
				allocations.insert(side.to_owned(), profile.report());
			}
			entry.insert(side.to_owned(), metrics::side(&measures));
			timers.insert(side.to_owned(), time.timer.name().into());
		}
		entry.insert("timers".to_owned(), timers.into());
		if !allocations.is_empty() {
			entry.insert("alloc_profile".to_owned(), allocations.into());
		}
		if let Some(text) = metrics::text_bytes(texts[0].get(name), texts[1].get(name)) {
			entry.insert("text_bytes".to_owned(), text);
		}
		if let Some(&threaded) = seen.get(name) {
			entry.insert("threaded".to_owned(), threaded.into());
		}
		if let Some(functions) = profiles.functions.get(name) {
			entry.insert("functions".to_owned(), functions.clone());
		}
		if let Some(found) = profiles.findings.get(name) {
			entry.insert(
				"findings".to_owned(),
				found.iter().map(crate::diagnose::Finding::report).collect(),
			);
		}
		if let Times::Both { ratio, judged, .. } = timed {
			let mut change = serde_json::json!({
				"value": metrics::number(ratio.value),
				"lower": metrics::number(ratio.lower),
				"upper": metrics::number(ratio.upper),
				"unit": "head/base",
			});
			if let Some((floor, judged)) = judged {
				verdict(&mut change, judged);
				entry.insert(
					"noise".to_owned(),
					serde_json::json!({
						"deviation": metrics::number(floor.deviation),
						"pairs": floor.pairs,
					}),
				);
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
	let [base_timed, head_timed] = swept(times, details);
	let scaling = crate::scaling::report(base.is_some().then_some(&base_timed), &head_timed);
	metrics::Report::new(
		Mode::Bench,
		(head_host, &head_native.describe()),
		base,
		benchmarks,
		scaling,
	)
}

/// Writes `judged`'s verdict and cutoff into a reported `change`.
pub(crate) fn verdict(change: &mut serde_json::Value, judged: &crate::timing::Judged) {
	change["verdict"] = judged.verdict.name().into();
	change["cutoff"] = judged.cutoff.map_or(serde_json::Value::Null, metrics::number);
}

struct BenchProfiles<'a> {
	// Each profiled benchmark's functions, as [`functions`] writes them.
	functions: &'a BTreeMap<String, serde_json::Value>,
	allocations: &'a [BTreeMap<String, crate::heap::Profile>; 2],
	// Each benchmark's findings, of a standalone run alone.
	findings: &'a BTreeMap<String, Vec<crate::diagnose::Finding>>,
}

/// What a standalone run flags of each timed benchmark, the likeliest first: from its time and
/// `details`, its allocation pass's `profiles`, and the growth of its sweep in `timed`, which
/// [`swept`] gives.
fn findings(
	times: &BTreeMap<String, Times>,
	details: &BTreeMap<String, Vec<Measure>>,
	profiles: &BTreeMap<String, crate::heap::Profile>,
	timed: &BTreeMap<String, Vec<Measure>>,
	// The benchmarks counted with counters every thread inherits.
	inherited: &std::collections::BTreeSet<String>,
) -> BTreeMap<String, Vec<crate::diagnose::Finding>> {
	let quadratic = crate::scaling::quadratic(timed);
	times
		.keys()
		.map(|name| {
			let single = crate::diagnose::Single {
				measures: details.get(name).map_or(&[], Vec::as_slice),
				profile: profiles.get(name),
				quadratic: quadratic.get(name).map_or(&[], Vec::as_slice),
				hot_code: None,
				cold: false,
				inherited: inherited.contains(name),
			};
			(name.clone(), crate::diagnose::findings(&single))
		})
		.collect()
}

/// Each side's measures with its wall-clock time, which a sweep's scaling fits beside them.
pub(crate) fn swept(
	times: &BTreeMap<String, Times>,
	details: &[BTreeMap<String, Vec<Measure>>; 2],
) -> [BTreeMap<String, Vec<Measure>>; 2] {
	[0, 1].map(|side| {
		let mut measures = details[side].clone();
		for (name, times) in times {
			if let Some(time) = [times.base(), times.head()][side].filter(|time| time.timer == Timer::Wall) {
				measures
					.entry(name.clone())
					.or_default()
					.push(Measure::new("time", time.nanos, UNIT));
			}
		}
		measures
	})
}

/// A time to five significant digits, more than load lets a run resolve.
fn number(time: f64) -> Number {
	let rounded: f64 = format!("{time:.4e}").parse().expect("a float reads back");
	Number::from_f64(rounded).expect("a time is finite")
}

/// A copy of a benchmark's executable that a process runs, removed when this drops: once its
/// process exits and anything that reads its symbols is done.
struct Copied(PathBuf);

impl Drop for Copied {
	fn drop(&mut self) {
		// What is left is in the run's own directory, which a run that succeeds removes.
		let _ = std::fs::remove_file(&self.0);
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
	stopped: bool,
	/// The loaded libc identity reported by this benchmark process on Linux.
	libc: Option<String>,
	/// What each call processes, as this process declared it.
	throughput: Option<metrics::Throughput>,
	/// The clock its benchmark's samples use.
	timer: Timer,
	/// What its clock brackets, when its harness starts and stops a profile's sampling with it,
	/// as it says once.
	profiles: Option<String>,
	/// The copy of its executable it runs, removed once it finishes, so a run holds a copy for each
	/// process alive rather than for every process it started.
	copy: Option<Copied>,
}

impl Process {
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
			crate::inject::suspended(&mut command);
		}
		command.env(cargo::HARNESS_TIME, "1");
		// Before the padding, which leaves no room for a variable after it.
		if profile {
			command.env(PROFILE, "1");
		}
		let env = match preload {
			Some(preload) => crate::environment(&command, preload, &job.label, false)?,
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
	/// land in memory is drawn anew for each process, as noise its floor measures, rather than fixed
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
		Ok((job.command_running(&program), Some(Copied(program))))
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
			stopped: false,
			libc: None,
			throughput: None,
			timer: Timer::Wall,
			profiles: None,
			copy: None,
		};
		process.sample(1)?;
		Ok(process)
	}

	/// Why the process stopped answering: how it exited, and where its output is.
	fn failure(&mut self) -> String {
		self.stopped = true;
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
				.strip_prefix(WINDOW.as_bytes())
				.and_then(|rest| rest.strip_suffix(b"\n"))
			{
				let nanos = std::str::from_utf8(nanos)
					.ok()
					.and_then(|nanos| nanos.parse().ok())
					.ok_or_else(|| format!("{} printed {WINDOW}{}", self.label, String::from_utf8_lossy(nanos)))?;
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
				.strip_prefix(OWN_TIMER.as_bytes())
				.and_then(|rest| rest.strip_suffix(b"\n"))
			{
				if rest != self.label.as_bytes() {
					return Err(format!(
						"{}: declared {OWN_TIMER}{}",
						self.label,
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
			if let Some(window) = line
				.strip_prefix(PROFILES.as_bytes())
				.and_then(|rest| rest.strip_suffix(b"\n"))
			{
				self.profiles = Some(String::from_utf8_lossy(window).into_owned());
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
		let plan = [perf::Pass {
			groups: vec![],
			read: false,
		}];
		for script in [":", "echo 'swole throughput bytes 9 fixture'"] {
			let job = crate::tests::harness_job(crate::shell(script, &dir));
			let err = passes(&job, &plan, how, &dir, false).err().unwrap();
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
			"#!/bin/sh\nwhile read n; do printf '\\377\\n'; echo swole sample $n; done\n",
		)
		.unwrap();
		std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
		let command = std::process::Command::new(&script);
		let job = Job {
			label: "bytes".to_owned(),
			command,
			expect: None,
			codspeed: false,
			build: Default::default(),
			owned: Default::default(),
			scratch: Default::default(),
			rustflags: Default::default(),
			valgrind_only: false,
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
			1,
			&mut coin,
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
	fn stops_on_a_change_only_at_the_significance_its_verdict_judges() {
		// One pair below no change and thirteen well above: apart at one benchmark's significance,
		// but not at a 39-case suite's share, which still reaches the low pair.
		let logs: Vec<f64> = std::iter::once(-0.01)
			.chain((0..13).map(|i| 0.04 + 0.008 * i as f64))
			.collect();
		assert!(settled(&logs, Some(ALPHA)));
		assert!(!settled(&logs, Some(ALPHA / 39.0)));
		assert!(!settled(&logs, None));
	}

	#[test]
	fn refuses_processes_of_one_executable_that_declare_unlike_timers() {
		let wall = (Timer::Wall, None);
		assert!(alike("b", [vec![wall; REPLICAS], vec![(Timer::Own, None); REPLICAS]]).is_ok());
		let err = alike("b", [vec![wall, (Timer::Own, None)], vec![wall, wall]]).unwrap_err();
		assert!(err.contains("unlike timers"), "{err}");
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
		let (_, pairs) = paired(&mut base, &mut head, 1, &mut coin).unwrap();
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
			1,
			&mut coin,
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
			1,
			&mut coin,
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
			1,
			&mut coin,
		)
		.unwrap();
		// Ten of them take over the 1 s the fixed budget took, so more would only run to the cap.
		assert_eq!(pairs.len(), MIN_SAMPLES);
		assert!(wall(&pairs) >= SLOW);
		// A suite whose share of the significance needs more pairs for an interval takes them first.
		let (_, pairs) = paired(
			std::slice::from_mut(&mut base),
			std::slice::from_mut(&mut head),
			39,
			&mut coin,
		)
		.unwrap();
		assert_eq!(pairs.len(), fewest(39));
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
			let logs = until(Some(ALPHA), MIN_SAMPLES, || {
				state ^= state << 13;
				state ^= state >> 7;
				state ^= state << 17;
				let log = ((state >> 11) as f64 / (1u64 << 53) as f64 - 0.5) * 0.4;
				Ok((log, Duration::from_millis(2), log))
			})
			.unwrap();
			let interval = Estimate::median(logs, ALPHA);
			found += (interval.lower > 0.0 || interval.upper < 0.0) as usize;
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
		assert_eq!(rank(MIN_SAMPLES, ALPHA / 39.0), None);
		// So a suite of 39 takes enough pairs that each has an interval at its share.
		assert_eq!(fewest(1), MIN_SAMPLES);
		assert!(rank(fewest(39), ALPHA / 39.0).is_some());
		assert_eq!(rank(fewest(39) - 1, ALPHA / 39.0), None);
	}

	#[test]
	fn keeps_floors_apart_for_suites_that_take_the_same_fewest_pairs() {
		// Equal fewest pairs, but each stops sampling a change at its own significance.
		let (small, large) = (30, 39);
		assert_eq!(fewest(small), fewest(large));
		assert_ne!(
			crate::timing::key("b", false, small),
			crate::timing::key("b", false, large)
		);
	}

	#[test]
	fn fails_for_a_profile_only_where_the_final_verdict_flags_its_change() {
		let wall = Time {
			nanos: 10.0,
			timer: Timer::Wall,
			iterations: 1,
		};
		// Each raw interval leaves out no change, so each was profiled.
		let both = |verdict| Times::Both {
			base: wall,
			head: wall,
			ratio: Estimate {
				value: 1.02,
				lower: 1.01,
				upper: 1.03,
			},
			judged: Some((
				crate::timing::Floor {
					deviation: 0.01,
					pairs: 8,
				},
				crate::timing::Judged {
					verdict,
					cutoff: None,
					times: 1.0,
				},
			)),
		};
		let times = BTreeMap::from([
			("held".to_owned(), both(crate::timing::Verdict::Unchanged)),
			("slow".to_owned(), both(crate::timing::Verdict::Slower)),
		]);
		let failed = |name: &str, side| BTreeMap::from([(name.to_owned(), (side, format!("{name} dropped samples")))]);
		assert_eq!(unprofiled_flagged(&times, failed("held", Which::Base)), Ok(()));
		// The side goes with the error, so only a base's failure blames saved base builds.
		for side in [Which::Base, Which::Head] {
			assert_eq!(
				unprofiled_flagged(&times, failed("slow", side)),
				Err((side, "slow dropped samples".to_owned()))
			);
		}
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
		let times = Times::pairs(Timer::Wall, 1, &pairs).unwrap();
		let Times::Both { ratio, .. } = times else {
			panic!("{times:?}")
		};
		for value in [ratio.value, ratio.lower, ratio.upper] {
			assert!((value - 1.1).abs() < 1e-9, "{ratio:?}");
		}
		assert!(
			Times::pairs(Timer::Wall, 1, &[(0, 1)])
				.unwrap_err()
				.contains("took no time")
		);
	}

	#[test]
	fn tables_and_writes_each_side() {
		let wall = |nanos| Time {
			nanos,
			timer: Timer::Wall,
			iterations: 1,
		};
		let estimate = |value: f64| Estimate {
			value,
			lower: value * 0.9,
			upper: value * 1.1,
		};
		let times = BTreeMap::from([
			(
				"a".to_owned(),
				Times::Both {
					base: wall(2000.0),
					head: wall(1500.0),
					ratio: estimate(0.75),
					judged: None,
				},
			),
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
				..wall(1_000.0)
			},
		};
		assert!(!unlike.changed());
		let mut sorted = BTreeMap::from([
			(
				"held".to_owned(),
				Times::Both {
					base: wall(10.0),
					head: wall(10.1),
					ratio: estimate(1.01),
					judged: None,
				},
			),
			(
				"slow".to_owned(),
				Times::Both {
					base: wall(10.0),
					head: wall(12.0),
					ratio: estimate(1.2),
					judged: None,
				},
			),
			("unlike".to_owned(), unlike),
		]);
		sorted.extend(times.keys().map(|name| (name.clone(), Times::Head(wall(1.0)))).take(1));
		let mpki = |value: f64| vec![Measure::new("LLC MPKI:u", value, "MPKI")];
		details[0].insert("slow".to_owned(), mpki(1.0));
		details[1].insert("slow".to_owned(), mpki(3.0));
		// Each paired change beside its verdict against its floor, which ranks it.
		let floor = crate::timing::Floor {
			deviation: 0.01,
			pairs: 8,
		};
		let judged = |verdict, times| crate::timing::Judged {
			verdict,
			cutoff: Some(1.05),
			times,
		};
		let judged = BTreeMap::from([
			("slow".to_owned(), (floor, judged(crate::timing::Verdict::Slower, 2.04))),
			(
				"held".to_owned(),
				(floor, judged(crate::timing::Verdict::Unchanged, 0.2)),
			),
		]);
		for (name, judged) in judged {
			if let Some(Times::Both { judged: slot, .. }) = sorted.get_mut(&name) {
				*slot = Some(judged);
			}
		}
		let (rendered, order) = table(&sorted, true, &details, false);
		assert_eq!(
			rendered,
			"| benchmark | base | head | change | 95% interval | likely cause |\n|---|---:|---:|---:|---:|---|\n\
			 | slow | 10.00 ns | 12.00 ns | +20.00% (2.1× noise) | +8.00% to +32.00% | memory-bound (LLC MPKI:u 1.000 → 3.000) |\n\
			 | a | - | 1.000 ns | added |  |  |\n\
			 | unlike | 10.00 ns | 1.000 µs | timer changed |  |  |\n\
			 | held | 10.00 ns | 10.10 ns | +1.00% (within noise) | -9.10% to +11.10% |  |\n"
		);
		assert_eq!(
			order,
			[("slow", true), ("a", true), ("unlike", true), ("held", false)]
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
			crate::heap::fingerprint("x86_64-0123456789ab", false)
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
		let mut at = 0;
		let found = backoff(&mut at, throttled_below(perf::PERIODS[1], &mut tried));
		assert_eq!((at, found), (1, Ok(Some(perf::PERIODS[1]))));
		assert_eq!(tried, perf::PERIODS[..2]);
		// A later profile starts where this one ended.
		tried.clear();
		let found = backoff(&mut at, throttled_below(0, &mut tried));
		assert_eq!(
			(at, found, tried),
			(1, Ok(Some(perf::PERIODS[1])), vec![perf::PERIODS[1]])
		);
	}

	#[test]
	fn fails_closed_when_every_period_is_throttled() {
		let mut tried = Vec::new();
		let err = backoff(&mut 0, throttled_below(u64::MAX, &mut tried)).unwrap_err();
		assert_eq!(tried, perf::PERIODS);
		let last = perf::PERIODS[perf::PERIODS.len() - 1];
		assert_eq!(err, format!("throttled every {last} cycles, even every {last} cycles"));
	}

	#[test]
	fn retries_no_other_failure() {
		let mut tried = 0;
		let err = backoff(&mut 0, |_| -> Result<(), _> {
			tried += 1;
			Err(Failure::Other("lost samples".to_owned()))
		})
		.unwrap_err();
		assert_eq!((tried, err.as_str()), (1, "lost samples"));
	}

	#[test]
	fn profiles_both_sides_at_the_head_s_coarser_period() {
		let (mut base, mut head) = (Vec::new(), Vec::new());
		let mut at = 0;
		let profiled = profile_pair(
			&mut at,
			throttled_below(0, &mut base),
			throttled_below(perf::PERIODS[2], &mut head),
		);
		assert_eq!((at, profiled), (2, Ok(Some((perf::PERIODS[2], perf::PERIODS[2])))));
		// The base again at the head's period, and the head's profile there kept.
		assert_eq!(base, [perf::PERIODS[0], perf::PERIODS[2]]);
		assert_eq!(head, perf::PERIODS);
	}

	#[test]
	fn profiles_the_head_again_at_the_base_s_coarser_period() {
		let (mut base, mut head) = (Vec::new(), Vec::new());
		// The base throttles only once the head moved it on, as a load that rose would.
		let mut calls = 0;
		let mut at = 0;
		let profiled = profile_pair(
			&mut at,
			|period| {
				base.push(period);
				calls += 1;
				if calls == 2 && period < perf::PERIODS[2] {
					Err(Failure::Throttled("throttled".to_owned()))
				} else {
					Ok(Some(period))
				}
			},
			throttled_below(perf::PERIODS[1], &mut head),
		);
		assert_eq!((at, profiled), (2, Ok(Some((perf::PERIODS[2], perf::PERIODS[2])))));
		assert_eq!(base, [perf::PERIODS[0], perf::PERIODS[1], perf::PERIODS[2]]);
		assert_eq!(head, [perf::PERIODS[0], perf::PERIODS[1], perf::PERIODS[2]]);
	}

	#[test]
	fn names_the_side_whose_sampling_stayed_throttled() {
		let (mut base, mut head) = (Vec::new(), Vec::new());
		let profiled = profile_pair(
			&mut 0,
			throttled_below(0, &mut base),
			throttled_below(u64::MAX, &mut head),
		);
		assert!(matches!(profiled, Err((Which::Head, _))), "{profiled:?}");
	}
}
