//! Each benchmark's heap allocations, counted in a pass of its own: one call, after its setup,
//! under swole's allocation interposer, which only this pass loads, so its hooks' instructions
//! stay out of every other measure. A call beside which another thread ran is sampled: the pass
//! repeats, and each measure is the median of its repeats, with their least and most.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{Map, Value};

use crate::{Job, Measure, SAMPLES, inputs, perf};

/// The variable that has a harness target count its benchmark's allocations.
const HEAP: &str = "SWOLE_HEAP";

/// What a harness target prints before what the interposer counted, and the benchmark's name.
const ALLOCS: &str = "swole allocs ";

/// What a harness target prints after [`ALLOCS`] for a benchmark whose allocations never reach
/// the interposer.
const BYPASSED: &str = "bypassed ";

/// What a harness target prints before the bytes a call allocated less every byte it freed, and
/// the benchmark's name.
const RETAINED: &str = "swole retained ";

/// What a harness target prints before the heap's net change from just before the case's setup to
/// just before its counted call, and the benchmark's name.
const SETUP: &str = "swole setup ";

const PROFILE: &str = "swole heap profile ";

/// The measures, a call's allocations, their bytes, the most bytes the call's own allocations held
/// at once, the heap it still holds when it returns, and the heap its setup holds as it starts,
/// each with its unit.
pub const MEASURES: [(&str, &str); 5] = [
	("alloc_count", "allocations"),
	("alloc_bytes", "bytes"),
	("peak_live_bytes", "bytes"),
	(RETAINED_BYTES, "bytes"),
	(SETUP_BYTES, "bytes"),
];

/// The call's net change to the heap, which may be negative, so a change of it is its signed
/// difference in bytes, never a percentage.
pub const RETAINED_BYTES: &str = "retained_bytes";

/// The heap's net change from just before the case's setup to just before its call, signed as
/// [`RETAINED_BYTES`] is: what the call's input and the process's other state hold, which the call
/// processes no part of, so no throughput divides it.
pub const SETUP_BYTES: &str = "setup_bytes";

/// Whether `measure`, such as `retained_bytes/item`, derives from a net change to the heap.
pub fn signed(measure: &str) -> bool {
	matches!(measure.split('/').next(), Some(RETAINED_BYTES | SETUP_BYTES))
}

/// One run's counts: the allocations, their bytes, the most bytes live at once, and the net changes
/// to the heap over the call and over its setup.
#[derive(Debug, PartialEq)]
struct Run {
	counts: [u64; 3],
	retained: i64,
	setup: i64,
	profile: Option<[u64; 9]>,
}

/// The size and resize counts from one observed heap window.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Profile {
	counts: [u64; 9],
	sampled: bool,
}

impl Profile {
	/// The allocation profile on one side of a benchmark report.
	pub fn report(&self) -> Value {
		let limits = [Some(16), Some(64), Some(256), Some(1024), Some(4096), Some(65536), None];
		let buckets: Vec<_> = limits
			.into_iter()
			.zip(self.counts)
			.map(|(max_bytes, count)| serde_json::json!({ "max_bytes": max_bytes, "count": count }))
			.collect();
		serde_json::json!({
			"size_histogram": buckets,
			"realloc_growth_count": self.counts[7],
			"realloc_moved_count": self.counts[8],
			"sampled": self.sampled,
		})
	}

	/// Whether the profile is one window of several, its call beside another thread.
	pub fn sampled(&self) -> bool {
		self.sampled
	}

	/// The allocations of 64 bytes or fewer: the histogram's first two buckets.
	pub fn tiny(&self) -> u64 {
		self.counts[0] + self.counts[1]
	}

	/// Every allocation the histogram buckets.
	pub fn total(&self) -> u64 {
		self.counts[..7].iter().sum()
	}

	/// The reallocations that grew their block.
	pub fn growth(&self) -> u64 {
		self.counts[7]
	}

	/// The reallocations that moved their block to grow it.
	pub fn moved(&self) -> u64 {
		self.counts[8]
	}
}

/// What a benchmark's allocation pass found.
#[derive(Debug, PartialEq)]
pub enum Allocs {
	/// Each of [`MEASURES`], with the least and most of its repeats when other threads ran.
	Counted {
		measures: Vec<Measure>,
		profile: Option<Profile>,
	},
	/// The program's global allocator never reaches the interposer, so it has no counts.
	Bypassed,
}

impl Allocs {
	/// Whether other threads ran beside the call or its setup, so its counts are samples.
	pub fn sampled(&self) -> bool {
		matches!(self, Self::Counted { measures, .. } if measures.iter().any(|measure| measure.spread.is_some()))
	}
}

/// The interposer for a pass beside a count, with its randomness and clock when `shimmed`, or
/// beside a time, without them; `None` where swole has none to load: macOS and x86_64 MSVC Windows
/// have only a time's, which build.rs builds.
pub fn library(shimmed: bool) -> Result<Option<PathBuf>, String> {
	let built = cfg!(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))
		|| (cfg!(target_os = "macos") || cfg!(all(target_arch = "x86_64", target_env = "msvc", windows))) && !shimmed;
	built.then(|| crate::preload::heap(shimmed)).transpose()
}

/// How an allocation pass launches, as the pass beside it does.
#[derive(Clone, Copy)]
pub struct Pass<'a> {
	/// The interposer, from [`library`].
	pub library: &'a Path,
	/// Whether the launch is padded, as a count's.
	pub padded: bool,
	/// Whether it runs as a Valgrind guest, as `sim`'s count does.
	pub valgrind: bool,
	/// The run's copies of its executables, which a native pass launches; a Valgrind guest
	/// launches its own [`crate::Launch`].
	pub staged: &'a crate::Staged,
	/// The CPUs the pass beside it runs on, if pinned, so a benchmark that sizes its work by the
	/// CPUs it may use allocates for the same work.
	pub cpus: Option<&'a [usize]>,
}

/// What an allocation pass measured and observed.
pub struct Measurement {
	/// The allocation counts, if the allocator reaches the interposer.
	pub allocs: Allocs,
	/// The allocation pass's inputs when it ran shimmed.
	pub trace: Option<inputs::Trace>,
	/// Why an exact allocation count cannot be trusted, reported with the counting pass's errors.
	pub input_error: Option<String>,
}

/// Counts `job`'s benchmark's allocations and traces its inputs when shimmed, with each run's
/// output under `dir`. Each run must declare the same `throughput` as the process that timed or
/// counted the benchmark, since the allocations are divided by what that one declared.
pub fn measure(
	job: &Job,
	pass: Pass,
	throughput: Option<crate::metrics::Throughput>,
	dir: &Path,
) -> Result<Measurement, String> {
	let name = job.expect.as_deref().expect("a harness job names its benchmark");
	let mut runs = Vec::new();
	let mut trace: Option<inputs::Trace> = None;
	let mut input_error = None;
	for run in 1..=SAMPLES {
		let dir = dir.join(format!("heap-{run}"));
		let (record, read) = once(job, pass, throughput, &dir, name)?;
		if let Some(read) = read {
			match &mut trace {
				Some(trace) => trace.extend(&read),
				None => trace = Some(read),
			}
		}
		let (counted, threaded) = match record {
			Record::Counted(counted, threaded) => (counted, threaded),
			Record::Bypassed => {
				eprintln!(
					"swole: {name}'s global allocator never reaches swole's allocation interposer, as one that maps \
					 memory of its own or a static malloc does, so it has no allocation counts"
				);
				return Ok(Measurement {
					allocs: Allocs::Bypassed,
					trace,
					input_error: None,
				});
			}
		};
		runs.push(counted);
		// A call alone repeats exactly; one beside another thread is sampled.
		if !threaded && run == 1 {
			input_error = trace.as_ref().and_then(|trace| exact_input_error(trace, name, &dir));
			break;
		}
	}
	// Keep the histogram and resize counts from one window. Independent medians of its
	// buckets could add up to a different number of allocations than the reported median.
	runs.sort_by_key(|run| run.counts[0]);
	let profile = runs[runs.len() / 2].profile.map(|counts| Profile {
		counts,
		sampled: runs.len() > 1,
	});
	Ok(Measurement {
		allocs: Allocs::Counted {
			measures: measures(&runs),
			profile,
		},
		trace,
		input_error,
	})
}

/// Why a shimmed pass that counted once cannot report its counts as exact.
fn exact_input_error(trace: &inputs::Trace, name: &str, dir: &Path) -> Option<String> {
	if !trace.window {
		return Some(format!(
			"{name}: its allocation pass never said which call it measured. Its output is in {}",
			dir.display()
		));
	}
	if trace.measured.is_empty() {
		return None;
	}
	let reads: Vec<&str> = trace.measured.iter().map(String::as_str).collect();
	Some(format!(
		"{name}: its allocation pass's measured call {}, so its exact counts would not repeat. \
		 Move each read into setup. Its output is in {}",
		reads.join(", and "),
		dir.display()
	))
}

/// What a harness target said of a benchmark's allocations.
#[derive(Debug, PartialEq)]
enum Record {
	/// The run's counts, and whether another thread ran beside the call.
	Counted(Run, bool),
	/// Its global allocator never reaches the interposer.
	Bypassed,
}

/// One run of the pass.
fn once(
	job: &Job,
	pass: Pass,
	throughput: Option<crate::metrics::Throughput>,
	dir: &Path,
	name: &str,
) -> Result<(Record, Option<inputs::Trace>), String> {
	std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
	let file = |name: &str| {
		std::fs::File::create(dir.join(name)).map_err(|e| format!("cannot create {}: {e}", dir.join(name).display()))
	};
	let mut command = if pass.valgrind {
		job.command()
	} else {
		pass.staged.command(job)?
	};
	command
		.env(HEAP, "1")
		.env_remove(perf::COUNTERS)
		.env_remove(perf::INHERIT)
		.env_remove(perf::ITERATIONS);
	if pass.valgrind {
		crate::resolve_valgrind_lib(&mut command)?;
		crate::mask_rdrand(&mut command, &job.label)?;
		command.env(crate::ONE_CPU, "1");
	}
	if pass.padded {
		command.env(inputs::DIR, dir);
	} else {
		command.env_remove(inputs::DIR);
	}
	let launch = pass
		.valgrind
		.then(|| {
			let patches = crate::patches(job, &mut command)?;
			crate::Launch::new(&command, &job.owned, &patches)
		})
		.transpose()
		.map_err(|err| format!("{}: {err}", job.label))?;
	let command = match &launch {
		Some(launch) => launch.command(&command),
		None => command,
	};
	// From the benchmark's own command, since a Valgrind guest launches it with this environment.
	#[cfg(unix)]
	let env = crate::environment(&command, pass.library, &job.label, pass.padded)?;
	let mut command = if pass.valgrind {
		// Nulgrind gives this pass the same guest CPU as Callgrind without profiling it
		// or replacing the allocator whose calls the interposer measures.
		let mut guest = std::process::Command::new(crate::valgrind_path()?);
		guest
			.args([
				"--tool=none",
				"--command-line-only=yes",
				"--enable-debuginfod=no",
				"--trace-children=yes",
				"--quiet",
			])
			.arg(command.get_program())
			.args(command.get_args());
		if let Some(cwd) = command.get_current_dir() {
			guest.current_dir(cwd);
		}
		guest
	} else {
		command
	};
	// Pin the process we spawn, which may be the Valgrind launcher.
	if let Some(cpus) = pass.cpus {
		perf::pin_command(&mut command, cpus);
	}
	// Windows has no variable that loads a library: swole injects it into the process, which
	// starts suspended until it has.
	#[cfg(windows)]
	let env = {
		crate::inject::suspended(&mut command);
		crate::launched(&command)
	};
	let mut child = command
		.env_clear()
		.envs(env)
		.stdin(Stdio::null())
		.stdout(file("stdout")?)
		.stderr(file("stderr")?)
		.spawn()
		.map_err(|e| format!("cannot run {}: {e}", job.label))?;
	// Pinned before the library loads, and so before the process runs.
	#[cfg(windows)]
	if let Some(cpus) = pass.cpus
		&& let Err(err) = crate::windows::set_affinity(
			std::os::windows::io::AsRawHandle::as_raw_handle(&child) as windows_sys::Win32::Foundation::HANDLE,
			cpus,
		) {
		let _ = child.kill();
		let _ = child.wait();
		return Err(format!("{}: {err}", job.label));
	}
	#[cfg(windows)]
	crate::inject::inject(&mut child, pass.library)
		.map_err(|err| format!("{}: {err}; its output is in {}", job.label, dir.display()))?;
	let pid = child.id().to_string();
	let status = child.wait().map_err(|e| format!("cannot run {}: {e}", job.label))?;
	if !status.success() {
		return Err(format!(
			"{} failed counting allocations ({status}){}; its output is in {}",
			job.label,
			crate::reason(&dir.join("stderr")),
			dir.display()
		));
	}
	let stdout = crate::printed(&dir.join("stdout"))?;
	let declared = crate::metrics::Throughput::declared(&stdout).map_err(|err| format!("{}: {err}", job.label))?;
	if declared.get(name).copied() != throughput {
		return Err(format!(
			"{} declared another throughput (or none) counting allocations than measuring; its output is in {}",
			job.label,
			dir.display()
		));
	}
	let record =
		parse(&stdout, name).map_err(|err| format!("{}: {err}; its output is in {}", job.label, dir.display()))?;
	let record = match record {
		Record::Counted(counted, _) => Record::Counted(counted, perf::threads(&stdout).contains(name)),
		Record::Bypassed => Record::Bypassed,
	};
	let mut trace = pass
		.padded
		.then(|| inputs::Trace::read(dir, &[&pid], &job.label))
		.transpose()?;
	if let Some(trace) = &mut trace {
		trace.linked_library_path(launch.as_ref().and_then(crate::Launch::library_path_read).as_ref());
	}
	Ok((record, trace))
}

/// What a harness target's `stdout` says the interposer counted of `name`; whether another thread
/// ran is left for the caller.
fn parse(stdout: &str, name: &str) -> Result<Record, String> {
	let retained = net(stdout, name, RETAINED, "retained bytes")?;
	let setup = net(stdout, name, SETUP, "setup bytes")?;
	let mut found = None;
	for rest in stdout.lines().filter_map(|line| line.strip_prefix(ALLOCS)) {
		let malformed = || format!("a harness target printed {ALLOCS}{rest}, which no harness prints");
		let (record, of) = match rest.strip_prefix(BYPASSED) {
			Some(of) => (Record::Bypassed, of),
			None => {
				let mut fields = rest.splitn(4, ' ');
				let mut value = || fields.next().and_then(|n| n.parse::<u64>().ok()).ok_or_else(malformed);
				let counted = [value()?, value()?, value()?];
				(
					Record::Counted(
						Run {
							counts: counted,
							retained: 0,
							setup: 0,
							profile: None,
						},
						false,
					),
					fields.next().ok_or_else(malformed)?,
				)
			}
		};
		if of != name {
			return Err(format!("counted the allocations of {of}, not {name}"));
		}
		if found.replace(record).is_some() {
			return Err(format!("counted {name}'s allocations twice"));
		}
	}
	let mut found = found.ok_or_else(|| format!("counted none of {name}'s allocations"))?;
	let profile = profile(stdout, name)?;
	match (&mut found, retained, setup) {
		(Record::Counted(run, _), Some(retained), Some(setup)) => {
			run.retained = retained;
			run.setup = setup;
			if let Some(counts) = profile {
				let total = counts[..7]
					.iter()
					.try_fold(0u64, |total, &count| total.checked_add(count));
				if total != Some(run.counts[0]) || counts[7..].iter().any(|&count| count > run.counts[0]) {
					return Err(format!("{name}'s heap profile disagrees with its allocation count"));
				}
				run.profile = Some(counts);
			}
		}
		(Record::Counted(..), None, _) => {
			return Err(format!("counted {name}'s allocations but not its retained bytes"));
		}
		(Record::Counted(..), _, None) => return Err(format!("counted {name}'s allocations but not its setup bytes")),
		(Record::Bypassed, None, None) if profile.is_none() => {}
		(Record::Bypassed, ..) => return Err(format!("counted {name}'s heap but not its allocations")),
	}
	Ok(found)
}

/// Reads the optional heap profile from harnesses that support it.
fn profile(stdout: &str, name: &str) -> Result<Option<[u64; 9]>, String> {
	let mut found = None;
	for rest in stdout.lines().filter_map(|line| line.strip_prefix(PROFILE)) {
		let malformed = || format!("a harness target printed {PROFILE}{rest}, which no harness prints");
		let mut fields = rest.splitn(10, ' ');
		let mut counts = [0; 9];
		for count in &mut counts {
			*count = fields.next().and_then(|word| word.parse().ok()).ok_or_else(malformed)?;
		}
		let of = fields.next().ok_or_else(malformed)?;
		if of != name {
			return Err(format!("counted the heap profile of {of}, not {name}"));
		}
		if found.replace(counts).is_some() {
			return Err(format!("counted {name}'s heap profile twice"));
		}
	}
	Ok(found)
}

/// The one signed count `stdout` prints of `name` after `prefix`, which says `what` it is, if any.
fn net(stdout: &str, name: &str, prefix: &str, what: &str) -> Result<Option<i64>, String> {
	let mut found = None;
	for rest in stdout.lines().filter_map(|line| line.strip_prefix(prefix)) {
		let (value, of) = rest
			.split_once(' ')
			.and_then(|(value, of)| Some((value.parse::<i64>().ok()?, of)))
			.ok_or_else(|| format!("a harness target printed {prefix}{rest}, which no harness prints"))?;
		if of != name {
			return Err(format!("counted the {what} of {of}, not {name}"));
		}
		if found.replace(value).is_some() {
			return Err(format!("counted {name}'s {what} twice"));
		}
	}
	Ok(found)
}

/// Each of [`MEASURES`] over `runs`: the one run's, or the median of several, with their least and
/// most.
fn measures(runs: &[Run]) -> Vec<Measure> {
	MEASURES
		.iter()
		.enumerate()
		.map(|(i, (name, unit))| {
			let mut values: Vec<f64> = runs
				.iter()
				.map(|run| match i {
					3 => run.retained as f64,
					4 => run.setup as f64,
					_ => run.counts[i] as f64,
				})
				.collect();
			values.sort_unstable_by(f64::total_cmp);
			let mut measure = Measure::new(name, values[values.len() / 2], unit);
			if values.len() > 1 {
				measure.spread = Some((values[0], values[values.len() - 1]));
			}
			measure
		})
		.collect()
}

/// Labels the allocation measures of a report's side, `side`, built from `measures`: each as the
/// allocation pass's own, sampled or exact, and beside them, the call's churn, the bytes it
/// allocated for each of the most it held at once.
pub fn label(measures: &[Measure], side: &mut Map<String, Value>) {
	let find = |name: &str| measures.iter().find(|measure| measure.name == name);
	for (name, _) in MEASURES {
		if let (Some(measure), Some(Value::Object(entry))) = (find(name), side.get_mut(name)) {
			entry.insert("pass".to_owned(), "allocation".into());
			entry.insert("sampled".to_owned(), measure.spread.is_some().into());
		}
	}
	if let (Some(bytes), Some(peak)) = (find("alloc_bytes"), find("peak_live_bytes"))
		&& peak.value > 0.0
	{
		side.insert(
			"alloc_churn".to_owned(),
			serde_json::json!({
				"value": crate::metrics::number(bytes.value / peak.value),
				"unit": "bytes/peak byte",
				"pass": "allocation",
				"sampled": bytes.spread.is_some(),
			}),
		);
	}
}

/// The label of allocation counts taken beside a measure of `fingerprint`, with the interposer's
/// hash after it, since how the interposer counts can move them as the mode's environment does
/// its own: the shimmed one's beside a count, else the one beside a time.
pub fn fingerprint(fingerprint: &str, shimmed: bool) -> String {
	format!("{fingerprint}+{}", crate::preload::heap_hash(shimmed))
}

/// The allocation measures among a benchmark's `measures`, each by the name `metrics.json` gives
/// it under `fingerprint`, from [`fingerprint`], with its unit.
pub fn series<'a>(measures: &'a [Measure], fingerprint: &str) -> Vec<(String, &'static str, &'a Measure)> {
	MEASURES
		.iter()
		.filter_map(|&(name, unit)| {
			let measure = measures.iter().find(|measure| measure.name == name)?;
			Some((format!("{name} ({fingerprint})"), unit, measure))
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
	#[test]
	fn allocation_pass_rejects_failed_launch_exit_and_throughput() {
		let dir = crate::work(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
		let library = library(false).unwrap().unwrap();
		let staged = crate::Staged::new(&dir.join("exe"));
		let pass = Pass {
			library: &library,
			padded: false,
			valgrind: false,
			staged: &staged,
			cpus: None,
		};
		let record = "echo 'swole allocs bypassed fixture'";
		for (command, reason) in [
			(std::process::Command::new(dir.join("absent")), "cannot run fixture"),
			(
				crate::shell(&format!("{record}; echo 'swole: fixture failed' >&2; exit 7"), &dir),
				"failed counting allocations (exit status: 7): fixture failed",
			),
			(
				crate::shell(record, &dir),
				"declared another throughput (or none) counting allocations than measuring",
			),
			(
				crate::shell(&format!("echo 'swole throughput items 8 fixture'; {record}"), &dir),
				"declared another throughput (or none) counting allocations than measuring",
			),
		] {
			let job = crate::tests::harness_job(command);
			let err = once(&job, pass, Some(crate::metrics::Throughput::Bytes(8)), &dir, "fixture").unwrap_err();
			assert!(err.contains(reason), "{err}");
		}
		std::fs::remove_dir_all(dir).unwrap();
	}

	fn run(counts: [u64; 3], retained: i64, setup: i64) -> Run {
		Run {
			counts,
			retained,
			setup,
			profile: None,
		}
	}

	#[test]
	fn parses_the_one_record_of_its_benchmark() {
		let out = "noise\nswole allocs 3 96 64 a\nswole retained 0 a\nswole setup 8 a\nswole ran a\n";
		assert_eq!(parse(out, "a").unwrap(), Record::Counted(run([3, 96, 64], 0, 8), false));
		// Retained and setup bytes, signed, each on a line of its own, before or after the counts.
		assert_eq!(
			parse(
				"swole setup -8 a b\nswole retained -32 a b\nswole allocs 3 96 64 a b\n",
				"a b"
			)
			.unwrap(),
			Record::Counted(run([3, 96, 64], -32, -8), false)
		);
		assert_eq!(parse("swole allocs bypassed a b\n", "a b").unwrap(), Record::Bypassed);
		assert!(parse("swole allocs 3 96 64 b\n", "a").unwrap_err().contains("not a"));
		assert!(
			parse("swole allocs 1 2 3 a\nswole allocs 1 2 3 a\n", "a")
				.unwrap_err()
				.contains("twice")
		);
		for bad in [
			"swole allocs 3 96 a\n",
			"swole allocs x 1 2 a\n",
			"swole allocs 1 2 3\n",
			"swole ran a\n",
			"swole allocs 1 2 3 a\n",
			"swole allocs 1 2 3 a\nswole setup 1 a\n",
			"swole allocs 1 2 3 a\nswole retained 1 a\n",
			"swole allocs 1 2 3 a\nswole retained x a\nswole setup 1 a\n",
			"swole allocs 1 2 3 a\nswole retained 1 b\nswole setup 1 a\n",
			"swole allocs 1 2 3 a\nswole retained 1 a\nswole setup 1 b\n",
			"swole allocs 1 2 3 a\nswole retained 1 a\nswole retained 1 a\nswole setup 1 a\n",
			"swole allocs 1 2 3 a\nswole retained 1 a\nswole setup 1 a\nswole setup 1 a\n",
			"swole retained 1 a\nswole setup 1 a\n",
			"swole allocs bypassed a\nswole retained 1 a\n",
			"swole allocs bypassed a\nswole setup 1 a\n",
		] {
			assert!(parse(bad, "a").is_err(), "{bad}");
		}
		assert_eq!(
			parse(&format!("{out}swole heap profile 0 3 0 0 0 0 0 2 1 a\n"), "a").unwrap(),
			Record::Counted(
				Run {
					profile: Some([0, 3, 0, 0, 0, 0, 0, 2, 1]),
					..run([3, 96, 64], 0, 8)
				},
				false
			)
		);
		for profile in [
			"swole heap profile 0 2 0 0 0 0 0 2 1 a\n",
			"swole heap profile 0 3 0 0 0 0 0 4 1 a\n",
			"swole heap profile 0 3 0 0 0 0 0 2 1 b\n",
			"swole heap profile 0 3 0 0 0 0 0 2 a\n",
			"swole heap profile 0 3 0 0 0 0 0 2 1 a\nswole heap profile 0 3 0 0 0 0 0 2 1 a\n",
		] {
			assert!(parse(&format!("{out}{profile}"), "a").is_err(), "{profile}");
		}
	}

	#[test]
	fn one_run_is_exact_and_several_are_their_median_and_spread() {
		let exact = measures(&[run([3, 96, 64], -8, 512)]);
		assert_eq!(
			exact.iter().map(|m| m.value).collect::<Vec<_>>(),
			[3.0, 96.0, 64.0, -8.0, 512.0]
		);
		assert!(exact.iter().all(|m| m.spread.is_none()));
		assert!(
			!Allocs::Counted {
				measures: exact,
				profile: None
			}
			.sampled()
		);
		let sampled = measures(&[run([5, 10, 8], -4, 1), run([3, 30, 4], 16, 3), run([4, 20, 6], 2, 2)]);
		assert_eq!(sampled[0].value, 4.0);
		assert_eq!(sampled[0].spread, Some((3.0, 5.0)));
		assert_eq!(sampled[1].spread, Some((10.0, 30.0)));
		assert_eq!(sampled[2].value, 6.0);
		assert_eq!(sampled[3].value, 2.0);
		assert_eq!(sampled[3].spread, Some((-4.0, 16.0)));
		assert_eq!(sampled[4].value, 2.0);
		assert_eq!(sampled[4].spread, Some((1.0, 3.0)));
		assert!(
			Allocs::Counted {
				measures: sampled,
				profile: None
			}
			.sampled()
		);
	}

	#[test]
	fn labels_each_measure_and_adds_churn() {
		let mut measures = measures(&[run([2, 300, 100], -50, 64)]);
		measures.push(Measure::new("time", 1.0, "ns"));
		let mut side = crate::metrics::side(&measures);
		let Value::Object(side) = &mut side else { unreachable!() };
		label(&measures, side);
		assert_eq!(side["alloc_count"]["pass"], "allocation");
		assert_eq!(side["peak_live_bytes"]["sampled"], false);
		assert_eq!(side["retained_bytes"]["value"], -50);
		assert_eq!(side["retained_bytes"]["pass"], "allocation");
		assert_eq!(side["setup_bytes"]["value"], 64);
		assert_eq!(side["setup_bytes"]["pass"], "allocation");
		assert_eq!(side["alloc_churn"]["value"], 3);
		assert!(side["time"].get("pass").is_none());
	}
}
