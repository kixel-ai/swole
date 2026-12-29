//! The runner's side of the harness wire contract. The harness keeps its own copy so benchmark
//! crates need no runner dependency.

#[cfg(any(test, all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use crate::bench::TimingWindow;
use crate::metrics::Throughput;
use crate::perf::Usage;
use crate::recorded::{Aggregation, Reading};

/// Raised together with the harness when a release would no longer interoperate.
pub(crate) const PROTOCOL: u32 = 3;

pub(crate) const HARNESS_ONLY: &str = "SWOLE_BENCH";
pub(crate) const HARNESS_TIME: &str = "SWOLE_TIME";
pub(crate) const HARNESS_LIST: &str = "SWOLE_LIST";
pub(crate) const HARNESS_PROTOCOL: &str = "SWOLE_PROTOCOL";
pub(crate) const HARNESS_PROFILE: &str = "SWOLE_PROFILE";
pub(crate) const HARNESS_HEAP: &str = "SWOLE_HEAP";
pub(crate) const COUNTERS: &str = "SWOLE_COUNTERS";
pub(crate) const INHERIT: &str = "SWOLE_INHERIT";
pub(crate) const ITERATIONS: &str = "SWOLE_ITERATIONS";
pub(crate) const ONE_CPU: &str = "SWOLE_ONE_CPU";

const HARNESS_ENV: [&str; 10] = [
	HARNESS_ONLY,
	HARNESS_LIST,
	HARNESS_PROTOCOL,
	HARNESS_TIME,
	HARNESS_PROFILE,
	HARNESS_HEAP,
	COUNTERS,
	INHERIT,
	ITERATIONS,
	ONE_CPU,
];

/// Only a launch's own measurement may set a harness variable.
pub(crate) fn scrub(command: &mut Command) {
	for name in HARNESS_ENV {
		command.env_remove(name);
	}
}

#[derive(Debug, PartialEq)]
pub(crate) enum Record<'a> {
	Protocol(u32),
	Ran(&'a str),
	Sample(u64),
	Wall(u64),
	Window(TimingWindow),
	Rusage(Usage),
	Recorded(&'a str, Reading<'a>),
	Throughput(&'a str, Throughput),
	OwnTimer(&'a str),
	Threaded(&'a str),
	Libc(String),
	Counted(Counted<'a>),
	Allocs(&'a str, Option<[u64; 3]>),
	Retained(&'a str, i64),
	Setup(&'a str, i64),
}

/// Only the pass that opened the events knows where the values end. A benchmark name can
/// start with a number and contain spaces.
#[derive(Debug, PartialEq)]
pub(crate) struct Counted<'a> {
	first: u64,
	rest: &'a str,
}

impl<'a> Counted<'a> {
	pub(crate) fn split(self, counters: usize) -> Result<(&'a str, Vec<u64>), String> {
		let malformed = || format!("invalid count for {counters} counters: {} {}", self.first, self.rest);
		if counters == 0 {
			return Err(malformed());
		}
		let mut values = vec![self.first];
		let mut name = self.rest;
		for _ in 1..counters {
			let (value, rest) = name.split_once(' ').ok_or_else(malformed)?;
			values.push(value.parse().map_err(|_| malformed())?);
			name = rest;
		}
		if name.is_empty() {
			return Err(malformed());
		}
		Ok((name, values))
	}
}

/// Decode saved output once, skipping the benchmark's own lines just as the live timing pass does.
pub(crate) fn records(stdout: &[u8]) -> impl Iterator<Item = Result<Record<'_>, String>> {
	stdout
		.split(|&b| b == b'\n')
		.filter_map(|line| parse_line(line).transpose())
}

/// Benchmark output may be arbitrary bytes. Only a recognized record has a UTF-8 payload.
pub(crate) fn parse_line<'a>(line: &'a [u8]) -> Result<Option<Record<'a>>, String> {
	let line = line.strip_suffix(b"\n").unwrap_or(line);
	let line = line.strip_suffix(b"\r").unwrap_or(line);
	let Some(body) = line.strip_prefix(b"swole ") else {
		return Ok(None);
	};
	let mut parts = body.splitn(2, |&b| b == b' ');
	let kind = parts.next().expect("split has a first field");
	let payload = parts.next().unwrap_or_default();
	let malformed = || {
		format!(
			"a harness target printed {}, which no harness prints",
			String::from_utf8_lossy(line)
		)
	};
	let text = || {
		let value = std::str::from_utf8(payload).map_err(|_| {
			let label = if kind == b"window" {
				"timing window".into()
			} else {
				String::from_utf8_lossy(kind)
			};
			format!("printed a non-UTF-8 {label} record")
		})?;
		if value.is_empty() {
			return Err(malformed());
		}
		Ok(value)
	};
	let split = |s: &'a str| {
		s.split_once(' ')
			.filter(|(_, rest)| !rest.is_empty())
			.ok_or_else(malformed)
	};
	let record = match kind {
		b"protocol" => Record::Protocol(text()?.parse().map_err(|_| malformed())?),
		b"ran" => Record::Ran(text()?),
		b"sample" => Record::Sample(text()?.parse().map_err(|_| malformed())?),
		b"wall" => Record::Wall(text()?.parse().map_err(|_| malformed())?),
		b"window" => Record::Window(TimingWindow::parse(text()?)?),
		b"rusage" => Record::Rusage(Usage::parse(text()?)?),
		b"timer" => Record::OwnTimer(
			text()?
				.strip_prefix("own ")
				.filter(|s| !s.is_empty())
				.ok_or_else(malformed)?,
		),
		b"threaded" => Record::Threaded(text()?),
		b"libc" => Record::Libc(crate::fingerprint::validate_libc_record(text()?)?),
		b"counted" => {
			let (first, rest) = split(text()?)?;
			Record::Counted(Counted {
				first: first.parse().map_err(|_| malformed())?,
				rest,
			})
		}
		b"throughput" => {
			let (unit, rest) = split(text()?)?;
			let (amount, name) = split(rest)?;
			Record::Throughput(name, Throughput::parse(unit, amount).ok_or_else(malformed)?)
		}
		b"recorded" => {
			let (aggregation, rest) = split(text()?)?;
			let aggregation = match aggregation {
				"sum" => Aggregation::Sum,
				"max" => Aggregation::Max,
				_ => return Err(malformed()),
			};
			let (unit, rest) = split(rest)?;
			let unit = match unit {
				"count" => "count",
				"ns" => "ns",
				"bytes" => "bytes",
				_ => return Err(malformed()),
			};
			let (value, rest) = split(rest)?;
			let (counter, name) = split(rest)?;
			if !(1..=28).contains(&counter.len())
				|| !counter.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
			{
				return Err(malformed());
			}
			Record::Recorded(
				name,
				Reading {
					aggregation,
					unit,
					value: value.parse().map_err(|_| malformed())?,
					counter,
				},
			)
		}
		b"allocs" => {
			let (count, rest) = split(text()?)?;
			if count == "bypassed" {
				Record::Allocs(rest, None)
			} else {
				let (bytes, rest) = split(rest)?;
				let (peak, name) = split(rest)?;
				let value = |s: &str| s.parse().map_err(|_| malformed());
				Record::Allocs(name, Some([value(count)?, value(bytes)?, value(peak)?]))
			}
		}
		b"retained" | b"setup" => {
			let (value, name) = split(text()?)?;
			let value = value.parse().map_err(|_| malformed())?;
			if kind == b"retained" {
				Record::Retained(name, value)
			} else {
				Record::Setup(name, value)
			}
		}
		_ => return Ok(None),
	};
	Ok(Some(record))
}

/// Declarations from the single call the simulator counts for each benchmark.
#[cfg(any(test, all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
#[derive(Debug, Default)]
pub(crate) struct Simulated<'a> {
	pub recorded: BTreeMap<&'a str, Vec<crate::Measure>>,
	pub declared: BTreeMap<String, Throughput>,
	pub self_timed: BTreeSet<&'a str>,
}

#[cfg(any(test, all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
impl<'a> Simulated<'a> {
	pub fn parse(stdout: &'a [u8]) -> Result<Self, String> {
		let mut output = Self::default();
		for record in records(stdout) {
			match record? {
				Record::Recorded(name, reading) => {
					let measure = reading.measure(name, None)?;
					let measures = output.recorded.entry(name).or_default();
					if measures.iter().any(|other| other.name == measure.name) {
						return Err(format!("{name} recorded its counter {} twice", measure.name));
					}
					measures.push(measure);
				}
				Record::Throughput(name, throughput) => Throughput::agree(&mut output.declared, name, throughput)?,
				Record::OwnTimer(name) => {
					output.self_timed.insert(name);
				}
				_ => {}
			}
		}
		Ok(output)
	}
}

#[cfg(test)]
mod test;
