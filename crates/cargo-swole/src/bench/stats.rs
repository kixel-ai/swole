//! Sample calibration, stopping rules, clock probes, and timing verdicts.

use std::time::{Duration, Instant};

use crate::{Measure, metrics, perf};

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

/// The sampling budget, including fresh launches. Setup-heavy pairs may extend it to the
/// second checkpoint, where the interval can exclude an outlying process.
const CAP: Duration = Duration::from_secs(3);

/// Twenty pairs with 300 ms of setup per process need 12 s for setup alone. Allow that on
/// top of the usual budget, checking after every pair once the minimum is in.
const SETUP_CAP: Duration = Duration::from_secs(12 + CAP.as_secs());

/// The fewest samples, or pairs, a benchmark takes however long they take, which the cap does not
/// cut short: enough for [`ALPHA`]'s interval around their median to exist.
const MIN_SAMPLES: usize = 10;

/// How tight a lone side's median interval must be to stop its samples, as half its width in logs,
/// which is about a fraction of the median: 2%.
const TIGHT: f64 = 0.02;

/// Stop a standalone benchmark whose first ten samples take this long. A pair that has spent
/// this much on timed benchmark work alone no longer qualifies for extra setup time.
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

/// One sample of one side.
#[derive(Clone, Debug)]
pub(super) struct Sample {
	/// What the benchmark's timed part took.
	pub(super) nanos: u64,
	/// What the request took in all, steps and setup between calls included.
	pub(super) wall: Duration,
	/// What the process used over the sample, and the wall clock that covers, when its harness says.
	pub(super) usage: Option<perf::Usage>,
	pub(super) window: Option<Duration>,
	/// What each of the benchmark's counters recorded over the sample's calls.
	pub(super) recorded: Vec<Measure>,
}

/// A benchmark set up in a process of one side, which runs a sample when asked.
pub(super) trait Side {
	fn sample(&mut self, iterations: u64) -> Result<Sample, String>;
}

/// Double the batch size from one until either side fills a sample on two consecutive passes.
/// These probes warm up both sides and are discarded.
pub(super) fn calibrate(sides: &mut [&mut dyn Side]) -> Result<u64, String> {
	let mut fills_sample = |iterations| -> Result<bool, String> {
		let mut full = false;
		for side in sides.iter_mut() {
			let sample = side.sample(iterations)?;
			full |= Duration::from_nanos(sample.nanos) >= SLICE || sample.wall >= WALL;
		}
		Ok(full)
	};
	let mut iterations = 1;
	loop {
		// Confirm only a full batch. A single preemption can stretch either clock.
		if fills_sample(iterations)? && fills_sample(iterations)? {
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

/// Take at least [`MIN_SAMPLES`], stopping when the interval settles at a checkpoint after
/// the floor or the wall reaches [`CAP`]. Only `extend` can allow another sample past that
/// cap. A non-finite log stops immediately so the caller can refuse the sample by name.
fn until<T>(
	extend: impl Fn(&[T], Duration) -> bool,
	mut is_settled: impl FnMut(&[T], &[f64], Duration) -> bool,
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
		if looks < CHECKPOINTS && taken.len() == next {
			next *= 2;
			if spent >= FLOOR {
				looks += 1;
				if is_settled(&taken, &logs, spent) {
					return Ok(taken);
				}
			}
		}
		if spent >= CAP && !extend(&taken, spent) {
			return Ok(taken);
		}
	}
}

/// Whether the interval around the median of `logs` is tight, or, when `judged`, decides its
/// verdict: past 2% of no change, or wholly within it, so pairs never stop on an interval that
/// straddles the threshold and more pairs could still flag.
pub(super) fn settled(logs: &[f64], judged: bool) -> bool {
	let interval = Estimate::median(logs.to_vec(), ALPHA);
	if judged {
		let ratio = interval.map(f64::exp);
		return Verdict::of(ratio) != Verdict::Inconclusive;
	}
	(interval.upper - interval.lower) / 2.0 <= TIGHT
}

/// Stop at the first checkpoint after the floor if the comparison is already unresolved.
/// Only per-call windows need the side medians to decide.
fn paired_settled(
	pairs: &[(Sample, Sample)],
	logs: &[f64],
	iterations: u64,
	windows: (TimingWindow, TimingWindow),
	declared: [Option<metrics::Throughput>; 2],
	clock: Clock,
) -> bool {
	let reason = Verdict::unresolved_reason(windows, declared, clock, || {
		let base = pairs.iter().map(|(b, _)| b.nanos as f64 / iterations as f64).collect();
		let head = pairs.iter().map(|(_, h)| h.nanos as f64 / iterations as f64).collect();
		Estimate::median(base, ALPHA)
			.value
			.min(Estimate::median(head, ALPHA).value)
	});
	match reason {
		Some(UnresolvedReason::ThroughputChanged { base, head })
			if !windows.0.is_own() && !windows.1.is_own() && head.scale(base).is_some() =>
		{
			let scale = head.scale(base).expect("same-unit throughput has a scale");
			// `logs` is ln(head time / base time). Throughput is work / time, so its
			// normalized ratio is scale / (head time / base time).
			let normalized = logs.iter().map(|log| scale.ln() - log).collect::<Vec<_>>();
			settled(&normalized, true)
		}
		Some(UnresolvedReason::MixedWindow)
		| Some(UnresolvedReason::ShortPerCallWindow)
		| Some(UnresolvedReason::TimerChanged)
		| Some(UnresolvedReason::ThroughputChanged { .. }) => true,
		None => settled(logs, true),
	}
}

/// Samples `side` alone until its time is known well enough.
pub(super) fn alone(side: &mut dyn Side) -> Result<(u64, Vec<Sample>), String> {
	let iterations = calibrate(&mut [&mut *side])?;
	let samples = until(
		|_, _| false,
		|_, logs, spent| (logs.len() == MIN_SAMPLES && spent >= SLOW) || settled(logs, false),
		|| {
			let sample = side.sample(iterations)?;
			let log = (sample.nanos as f64 / iterations as f64).ln();
			let wall = sample.wall;
			Ok((sample, wall, log))
		},
	)?;
	Ok((iterations, samples))
}

/// Each observation of the ratio needs independent processes. Reusing even a few processes per
/// side makes more samples narrow the interval around the luck of those particular launches.
/// Charge the whole lifetime of each fresh pair. If timed benchmark work was short, let
/// an inconclusive run reach the second checkpoint even when setup used the normal budget.
pub(super) fn paired(
	iterations: u64,
	windows: (TimingWindow, TimingWindow),
	declared: [Option<metrics::Throughput>; 2],
	clock: Clock,
	mut fresh: impl FnMut(usize) -> Result<((Sample, Sample), Duration), String>,
) -> Result<Vec<(Sample, Sample)>, String> {
	let mut index = 0;
	until(
		|pairs: &[(Sample, Sample)], spent| {
			pairs.len() < 2 * MIN_SAMPLES
				&& spent < SETUP_CAP
				&& pairs
					.iter()
					.map(|(b, h)| Duration::from_nanos(b.nanos.saturating_add(h.nanos)))
					.sum::<Duration>()
					< SLOW
		},
		|pairs, logs, _| paired_settled(pairs, logs, iterations, windows, declared, clock),
		|| {
			index += 1;
			let ((b, h), wall) = fresh(index)?;
			let log = (h.nanos as f64 / b.nanos as f64).ln();
			Ok(((b, h), wall, log))
		},
	)
}

/// A stream of fair coin flips: xorshift64*, enough to order a pair, seeded apart in every run
/// so no order recurs with the host's own rhythm.
pub(super) struct Coin(pub(super) u64);

impl Coin {
	pub(super) fn seeded() -> Self {
		use std::hash::BuildHasher;
		let seed = std::collections::hash_map::RandomState::new().hash_one(std::process::id());
		Self(seed | 1)
	}

	pub(super) fn flip(&mut self) -> bool {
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
		self.lower >= 1.0 - metrics::PRACTICAL && self.upper <= 1.0 + metrics::PRACTICAL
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

/// The host clock probes shared by sampling, verdicts and reporting.
#[derive(Clone, Copy)]
pub(super) struct Clock {
	pub(super) resolution_ns: f64,
	pub(super) overhead_ns: f64,
}

impl Clock {
	/// At the boundary a tick already costs 2% or an empty bracket 10% of a call.
	pub(super) fn per_call_threshold_ns(self) -> f64 {
		(self.resolution_ns / metrics::PRACTICAL).max(self.overhead_ns / 0.10)
	}
}

/// Median of batched empty clock brackets. Warm the clock pages first. The probe sets a guard
/// only, never a correction to the measured times. Batching averages coarse clock ticks.
pub(super) fn clock_overhead_ns() -> f64 {
	for _ in 0..10 {
		let start = Instant::now();
		std::hint::black_box(());
		std::hint::black_box(start.elapsed());
	}
	let readings = (0..50 * 128)
		.map(|_| {
			let start = Instant::now();
			std::hint::black_box(());
			start.elapsed().as_nanos() as f64
		})
		.collect::<Vec<_>>();
	clock_overhead_from(&readings)
}

/// Estimate a clock's empty bracket from batched readings. Batching makes coarse ticks visible
/// instead of returning a zero median when most individual brackets quantize away.
pub(super) fn clock_overhead_from(readings: &[f64]) -> f64 {
	let (batches, _) = readings.as_chunks::<128>();
	let means = batches
		.iter()
		.map(|batch| batch.iter().sum::<f64>() / batch.len() as f64)
		.collect();
	Estimate::median(means, ALPHA).value
}

/// Probes the host monotonic clock's tick resolution in nanoseconds without confusing clock-read
/// latency for quantization.
pub(super) fn clock_resolution_ns() -> Result<f64, String> {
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
		// HPET's main counter is fixed by specification at 10 MHz (~100 ns).
		"hpet" => Some(100.0),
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
#[cfg(any(test, not(any(target_os = "macos", windows))))]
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
	InputClone,
	Each,
}

impl CallReason {
	const ALL: [(Self, u8, &'static str); 7] = [
		(Self::Setup, 1 << 0, "setup"),
		(Self::Before, 1 << 1, "before"),
		(Self::After, 1 << 2, "after"),
		(Self::InputDrop, 1 << 3, "input_drop"),
		(Self::OutputDrop, 1 << 4, "output_drop"),
		(Self::InputClone, 1 << 5, "input_clone"),
		(Self::Each, 1 << 6, "each"),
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
	pub(super) fn from_list(reasons: &[CallReason]) -> Result<Self, String> {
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
	pub(super) fn is_own(self) -> bool {
		matches!(self, Self::Own)
	}

	pub(super) fn measure(self) -> &'static str {
		if self.is_own() { "own time" } else { "time" }
	}

	pub(crate) fn parse(raw: &str) -> Result<Self, String> {
		match raw {
			"sample" => Ok(Self::Sample),
			"own" => Ok(Self::Own),
			_ => match raw.strip_prefix("call ") {
				Some(reasons) => Ok(Self::Call(CallReasons::parse(reasons)?)),
				None => Err(format!("printed swole window {raw}, which no harness prints")),
			},
		}
	}

	pub(super) fn name(self) -> &'static str {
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

/// One side's median time in nanoseconds an iteration, with its timing window and sample size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Time {
	pub nanos: f64,
	pub window: TimingWindow,
	pub iterations: u64,
}

impl Time {
	pub(super) fn median(window: TimingWindow, iterations: u64, nanos: Vec<f64>) -> Self {
		Self {
			nanos: Estimate::median(nanos, ALPHA).value,
			window,
			iterations,
		}
	}
}

/// Why a paired comparison withheld a directional verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnresolvedReason {
	/// One side timed per-sample and the other timed per-call.
	MixedWindow,
	/// Both sides timed per-call with at least one side's per-call duration under
	/// the combined clock tick/read-overhead threshold.
	ShortPerCallWindow,
	/// Both sides declared work, but its amount or unit changed.
	ThroughputChanged {
		base: metrics::Throughput,
		head: metrics::Throughput,
	},
	/// The two sides use different timer modes.
	TimerChanged,
}

impl UnresolvedReason {
	pub(super) fn name(self) -> &'static str {
		match self {
			Self::MixedWindow => "mixed_window",
			Self::ShortPerCallWindow => "short_per_call_window",
			Self::ThroughputChanged { .. } => "throughput_changed",
			Self::TimerChanged => "timer_changed",
		}
	}
}

/// What the interval says, or why the comparison cannot support a verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
	Unchanged,
	Inconclusive,
	Faster,
	Slower,
	Unresolved(UnresolvedReason),
}

impl Verdict {
	/// What `ratio`, head over base, says from the interval alone: a change only where its whole
	/// interval, the one the report prints, lies more than [`PRACTICAL`] past no change.
	pub(super) fn of(ratio: Estimate) -> Self {
		if ratio.lower > 1.0 + metrics::PRACTICAL {
			Self::Slower
		} else if ratio.upper < 1.0 - metrics::PRACTICAL {
			Self::Faster
		} else if ratio.within_practical() {
			Self::Unchanged
		} else {
			Self::Inconclusive
		}
	}

	/// Timing issues take precedence because they also invalidate a normalized rate change.
	fn unresolved_reason(
		windows: (TimingWindow, TimingWindow),
		declared: [Option<metrics::Throughput>; 2],
		clock: Clock,
		shorter_ns: impl FnOnce() -> f64,
	) -> Option<UnresolvedReason> {
		match windows {
			(TimingWindow::Own, TimingWindow::Sample | TimingWindow::Call(_))
			| (TimingWindow::Sample | TimingWindow::Call(_), TimingWindow::Own) => {
				return Some(UnresolvedReason::TimerChanged);
			}
			(TimingWindow::Sample, TimingWindow::Call(_)) | (TimingWindow::Call(_), TimingWindow::Sample) => {
				return Some(UnresolvedReason::MixedWindow);
			}
			(TimingWindow::Call(_), TimingWindow::Call(_)) if shorter_ns() <= clock.per_call_threshold_ns() => {
				return Some(UnresolvedReason::ShortPerCallWindow);
			}
			_ => {}
		}
		match declared {
			[Some(base), Some(head)] if base != head => Some(UnresolvedReason::ThroughputChanged { base, head }),
			_ => None,
		}
	}

	fn judge(
		base: Time,
		head: Time,
		ratio: Estimate,
		declared: [Option<metrics::Throughput>; 2],
		clock: Clock,
	) -> Self {
		match Self::unresolved_reason((base.window, head.window), declared, clock, || {
			base.nanos.min(head.nanos)
		}) {
			Some(reason) => Self::Unresolved(reason),
			None => Self::of(ratio),
		}
	}

	pub(super) fn name(self) -> &'static str {
		match self {
			Self::Unchanged => "unchanged",
			Self::Inconclusive => "inconclusive",
			Self::Faster => "faster",
			Self::Slower => "slower",
			Self::Unresolved(_) => "unresolved",
		}
	}
}

/// One benchmark's times, with a change interval only from pairs that use the same timer.
#[derive(Clone, Debug, PartialEq)]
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
	pub(super) fn pairs(
		(base_window, head_window): (TimingWindow, TimingWindow),
		iterations: u64,
		pairs: &[(u64, u64)],
		declared: [Option<metrics::Throughput>; 2],
		clock: Clock,
	) -> Result<Self, String> {
		let base = each(iterations, pairs.iter().map(|&(base, _)| base))?;
		let head = each(iterations, pairs.iter().map(|&(_, head)| head))?;
		// Each pair's ratio, in logs, so a pair twice as slow weighs as one twice as fast.
		let ratios = base.iter().zip(&head).map(|(b, h)| (h / b).ln()).collect();
		let base = Time::median(base_window, iterations, base);
		let head = Time::median(head_window, iterations, head);
		let ratio = Estimate::median(ratios, ALPHA).map(f64::exp);
		let verdict = Verdict::judge(base, head, ratio, declared, clock);
		Ok(Self::Both {
			base,
			head,
			ratio,
			verdict,
		})
	}

	/// Normalize work by the paired time ratio even when the amount changed. If the
	/// windows invalidate the ratio, suppress the side-median comparison in the details.
	pub(super) fn paired_rate(&self, declared: [Option<metrics::Throughput>; 2]) -> Option<metrics::Paired> {
		let Self::Both {
			base: time,
			ratio,
			verdict,
			..
		} = self
		else {
			return None;
		};
		let [Some(base), Some(head)] = declared else {
			return None;
		};
		if time.window.is_own() {
			return None;
		}
		let scale = head.scale(base)?;
		Some(match verdict {
			Verdict::Unresolved(UnresolvedReason::MixedWindow | UnresolvedReason::ShortPerCallWindow) => {
				metrics::Paired {
					change: "unresolved".to_owned(),
					held: false,
				}
			}
			Verdict::Unresolved(UnresolvedReason::ThroughputChanged { .. }) => {
				metrics::Paired::rate(scale / ratio.value, scale / ratio.upper, scale / ratio.lower)
			}
			_ => metrics::Paired::point(scale / ratio.value - 1.0),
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
}

/// Each sample's nanoseconds an iteration, refusing a sample that took none, whose ratio to
/// another would be meaningless.
pub(super) fn each(iterations: u64, samples: impl Iterator<Item = u64>) -> Result<Vec<f64>, String> {
	samples
		.map(|nanos| match nanos {
			0 => Err(format!("a sample of {iterations} iterations took no time")),
			nanos => Ok(nanos as f64 / iterations as f64),
		})
		.collect()
}

#[cfg(test)]
mod test;
