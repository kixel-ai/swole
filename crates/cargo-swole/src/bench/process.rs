//! Timed harness startup, sampling protocol, and shutdown.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{ChildStdout, Stdio};
use std::time::{Duration, Instant};

#[cfg(unix)]
use super::LAUNCH;
use super::stats::{Coin, Sample, Side, Time, TimingWindow, alone, each};
use super::{measured, usage};
use crate::lifecycle::Child;
use crate::protocol::{self, Record};
use crate::{Job, Launch, Measure, Work, metrics, perf, recorded};

/// The measurements of a benchmark timed independently of its counterpart, if any.
pub(super) struct Single {
	pub(super) time: Time,
	pub(super) used: Option<Vec<Measure>>,
}

/// Times one side independently and summarizes its samples.
pub(super) fn time_one(side: &mut Process) -> Result<Single, String> {
	let (iterations, samples) = alone(side)?;
	let nanos =
		each(iterations, samples.iter().map(|sample| sample.nanos)).map_err(|err| format!("{}: {err}", side.label))?;
	Ok(Single {
		time: Time::median(side.window(), iterations, nanos),
		used: measured(
			usage(samples.iter(), iterations),
			recorded::samples(samples.iter().map(|sample| sample.recorded.as_slice()))
				.map_err(|err| format!("{}: {err}", side.label))?,
		),
	})
}

/// Both processes are set up before either timed sample. Each has already run one call at
/// startup. Warm up by doubling through the full batch, as the counter pass does. Draw the timing
/// order independently of the launch order so neither side consistently runs on the warmer CPU.
pub(super) fn sample_pair(
	base: &mut dyn Side,
	head: &mut dyn Side,
	iterations: u64,
	coin: &mut Coin,
) -> Result<(Sample, Sample), String> {
	let mut take = |batch| -> Result<_, String> {
		if coin.flip() {
			Ok((base.sample(batch)?, head.sample(batch)?))
		} else {
			let h = head.sample(batch)?;
			Ok((base.sample(batch)?, h))
		}
	};
	debug_assert!(iterations.is_power_of_two());
	for power in 0..=iterations.ilog2() {
		take(1 << power)?;
	}
	take(iterations)
}

type Declaration = (TimingWindow, Option<metrics::Throughput>);

/// Every process must agree with the one that calibrated its side.
pub(super) fn alike(name: &str, expected: [Declaration; 2], observed: [Declaration; 2]) -> Result<(), String> {
	if expected != observed {
		return Err(format!(
			"{name}: processes of one executable declared unlike timing windows or throughputs"
		));
	}
	Ok(())
}

/// A harness target's process timing one benchmark, set up once, a sample for each request.
pub(super) struct Process {
	label: String,
	dir: Work,
	pub(super) child: Child,
	stdout: ChildStdout,
	/// Buffered bytes already read from `stdout`, unread starting at `buf_pos`.
	buf: Vec<u8>,
	buf_pos: usize,
	/// The target's own output, apart from its samples.
	log: std::fs::File,
	/// Whether any sample (including warmup/calibration) observed another thread alive or started.
	pub(super) threaded: bool,
	/// The loaded libc identity reported by this benchmark process on Linux.
	pub(super) libc: Option<String>,
	/// What each call processes, as this process declared it.
	pub(super) throughput: Option<metrics::Throughput>,
	/// What its clock brackets, as its harness declares before its first sample.
	window: Option<TimingWindow>,
	/// The copy of its executable it runs, removed once it finishes, so a run holds a copy for each
	/// process alive rather than for every process it started.
	copy: Option<Launch>,
}

impl Process {
	/// The timing window this process declared during startup.
	pub(super) fn window(&self) -> TimingWindow {
		self.window.expect("Process::start requires a timing window")
	}
	/// Starts `job`'s target timing its benchmark, pinned to `cpus` when given, preloading `preload`
	/// (threads-only) on Linux so short-lived workers spawned during timed
	/// samples are detected, its output in `dir`, and waits until its benchmark is set up: a sample
	/// of one call, which no time keeps, answers only after setup, so no kept sample's wall time
	/// takes it in.
	pub(super) fn spawn(job: &Job, cpus: Option<&[usize]>, preload: Option<&Path>, dir: &Work) -> Result<Self, String> {
		let (command, copied) = Self::command(job, cpus, preload, dir, false)?;
		let mut process = Self::start(&job.label, command, cpus, dir)?;
		process.copy = Some(copied);
		Ok(process)
	}

	pub(super) fn declaration(&self) -> Declaration {
		(self.window(), self.throughput)
	}

	/// Launch in either order but always return the base first. Reap the first process if the
	/// second fails to start.
	pub(super) fn pair(
		base: impl FnOnce() -> Result<Self, String>,
		head: impl FnOnce() -> Result<Self, String>,
		reverse: bool,
	) -> Result<[Self; 2], String> {
		if reverse {
			let head = head()?;
			Ok([base()?, head])
		} else {
			Ok([base()?, head()?])
		}
	}

	pub(super) fn finish_pair([base, head]: [Self; 2]) -> Result<(), String> {
		base.finish()?;
		head.finish()
	}

	/// What starts `job`'s target timing, as [`Process::spawn`] says, asked to profile when
	/// `profile`, and the copy of its executable it runs on Unix, removed when that drops.
	pub(super) fn command(
		job: &Job,
		cpus: Option<&[usize]>,
		preload: Option<&Path>,
		dir: &Path,
		profile: bool,
	) -> Result<(std::process::Command, Launch), String> {
		let copied = Launch::native(&job.command, dir, Some(&job.owned))?;
		let mut command = copied.command(&job.command);

		if let Some(cpus) = cpus {
			perf::pin_command(&mut command, cpus);
			// Windows pins a process once it exists: it starts suspended, for [`Process::start`].
			#[cfg(windows)]
			crate::windows::suspended(&mut command);
		}
		command.env(protocol::HARNESS_TIME, "1");
		// Before the padding, which leaves no room for a variable after it.
		if profile {
			command.env(protocol::HARNESS_PROFILE, "1");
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

	/// Runs `command`, a target timing the benchmark `label`, as [`Process::spawn`] says: on
	/// Windows, pinned to `cpus` once it exists, which [`Process::command`] started suspended.
	pub(super) fn start(
		label: &str,
		mut command: std::process::Command,
		cpus: Option<&[usize]>,
		dir: &Work,
	) -> Result<Self, String> {
		let label = label.to_owned();
		std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
		let file = |name: &str| {
			std::fs::File::create(dir.join(name))
				.map_err(|e| format!("cannot create {}: {e}", dir.join(name).display()))
		};
		let log = file("stdout")?;
		let mut child = Child::spawn_grouped(
			command
				.stdin(Stdio::piped())
				.stdout(Stdio::piped())
				.stderr(file("stderr")?),
		)
		.map_err(|e| format!("cannot run {label}: {e}"))?;
		#[cfg(windows)]
		if let Some(cpus) = cpus {
			crate::windows::pin(&mut child.inner, cpus).map_err(|err| format!("{label}: {err}"))?;
		}
		#[cfg(not(windows))]
		let _ = cpus;
		let stdout = child.inner.stdout.take().expect("stdout is piped");
		let mut process = Self {
			label,
			dir: dir.to_owned(),
			child,
			stdout,
			buf: Vec::new(),
			buf_pos: 0,
			log,
			threaded: false,
			libc: None,
			throughput: None,
			window: None,
			copy: None,
		};
		process.sample(1)?;
		if process.window.is_none() {
			return Err(format!(
				"{} printed no swole window record; its output is in {}",
				process.label,
				dir.kept()
			));
		}
		Ok(process)
	}

	/// Why the process stopped answering: how it exited, and where its output is.
	fn failure(&mut self) -> String {
		// A broken pipe need not mean the benchmark has exited.
		let status = match self.child.stop() {
			Ok(status) if status.success() => "it exited without timing".to_owned(),
			Ok(status) => status.to_string(),
			Err(e) => format!("cannot wait for it: {e}"),
		};
		format!(
			"{} stopped timing ({status}){}; its output is in {}",
			self.label,
			crate::reason(&self.dir.join("stderr")),
			self.dir.kept()
		)
	}

	/// Ends the benchmark: closes its requests, keeps the rest of its output, and fails unless it
	/// exits cleanly.
	pub(super) fn finish(mut self) -> Result<(), String> {
		let label = &self.label;
		let dir = &self.dir;
		drop(self.child.inner.stdin.take());
		if self.buf_pos < self.buf.len() {
			self.log
				.write_all(&self.buf[self.buf_pos..])
				.map_err(|e| format!("cannot keep {label}'s output: {e}"))?;
			self.buf.clear();
			self.buf_pos = 0;
		}
		std::io::copy(&mut self.stdout, &mut self.log).map_err(|e| format!("cannot keep {label}'s output: {e}"))?;
		let status = self.child.wait().map_err(|e| format!("cannot wait for {label}: {e}"))?;
		if !status.success() {
			return Err(format!(
				"{label} failed ({status}){}; its output is in {}",
				crate::reason(&dir.join("stderr")),
				dir.kept()
			));
		}
		Ok(())
	}

	/// Runs one timed sample while invoking `wait` with `stdout`'s raw descriptor before each
	/// blocking read, so Linux perf ring buffers can be polled on the same thread alongside stdout.
	#[cfg(target_os = "linux")]
	pub(super) fn sample_while(
		&mut self,
		iterations: u64,
		mut wait: impl FnMut(i32) -> Result<(), String>,
	) -> Result<Sample, String> {
		use std::os::fd::AsRawFd as _;
		self.sample_inner(iterations, |stdout| wait(stdout.as_raw_fd()))
	}

	fn sample_inner(
		&mut self,
		iterations: u64,
		mut wait: impl FnMut(&ChildStdout) -> Result<(), String>,
	) -> Result<Sample, String> {
		let started = Instant::now();
		let stdin = self.child.inner.stdin.as_mut().expect("stdin is piped while timing");
		if writeln!(stdin, "{iterations}").and_then(|()| stdin.flush()).is_err() {
			return Err(self.failure());
		}
		let mut usage = None;
		let mut window = None;
		let mut threaded = false;
		let mut recorded: Vec<Measure> = Vec::new();
		let mut chunk = [0u8; 8192];
		let mut scanned = self.buf_pos;
		loop {
			let pending = &self.buf[scanned..];
			let nl = {
				#[cfg(unix)]
				{
					memchr::memchr(b'\n', pending)
				}
				#[cfg(not(unix))]
				{
					pending.iter().position(|&b| b == b'\n')
				}
			};
			if let Some(rel) = nl {
				let start = self.buf_pos;
				let end = scanned + rel + 1;
				self.buf_pos = end;
				scanned = end;
				// Parse before borrowing `self` mutably for failure/logging.
				let record =
					protocol::parse_line(&self.buf[start..end - 1]).map_err(|err| format!("{}: {err}", self.label))?;
				match record {
					Some(Record::Sample(nanos)) => {
						if self.buf_pos == self.buf.len() {
							self.buf.clear();
							self.buf_pos = 0;
						}
						self.threaded |= threaded;
						return Ok(Sample {
							nanos,
							wall: started.elapsed(),
							usage,
							window,
							recorded,
						});
					}
					Some(Record::Wall(nanos)) => window = Some(Duration::from_nanos(nanos)),
					Some(Record::Rusage(value)) => usage = Some(value),
					Some(Record::Recorded(name, reading)) => {
						let counter = reading.measure(name, Some(iterations))?;
						if name != self.label || recorded.iter().any(|other| other.name == counter.name) {
							return Err(format!(
								"{}: unexpected recorded counter {} for {name}",
								self.label, counter.name
							));
						}
						recorded.push(counter);
					}
					Some(Record::Libc(resolved)) => {
						if let Some(existing) = &self.libc
							&& existing != &resolved
						{
							return Err(format!(
								"{}: reported conflicting libc builds ({existing}, {resolved})",
								self.label
							));
						}
						self.libc = Some(resolved);
					}
					Some(Record::Throughput(name, declared)) => {
						if name != self.label || self.throughput.is_some_and(|before| before != declared) {
							return Err(format!("{}: declared throughput {declared:?} for {name}", self.label));
						}
						self.throughput = Some(declared);
					}
					Some(Record::Threaded(name)) => {
						if name != self.label {
							return Err(format!("{}: declared threaded {name}", self.label));
						}
						threaded = true;
					}
					Some(Record::Window(declared)) => {
						if let Some(existing) = self.window
							&& existing != declared
						{
							return Err(format!(
								"{}: declared conflicting timing windows ({existing}, {declared})",
								self.label
							));
						}
						self.window = Some(declared);
					}
					Some(Record::OwnTimer(name)) => {
						return Err(format!(
							"{}: printed untimed timer record for {name} during timing. For Git builds, use one revision for the runner and harness",
							self.label
						));
					}
					_ => self
						.log
						.write_all(&self.buf[start..end])
						.map_err(|e| format!("cannot keep {}'s output: {e}", self.label))?,
				}
				if self.buf_pos == self.buf.len() {
					self.buf.clear();
					self.buf_pos = 0;
					scanned = 0;
				}
				continue;
			}
			scanned = self.buf.len();
			if self.buf_pos > 0 {
				self.buf.drain(..self.buf_pos);
				scanned -= self.buf_pos;
				self.buf_pos = 0;
			}
			wait(&self.stdout)?;
			match self.stdout.read(&mut chunk) {
				Ok(0) => {
					// EOF can truncate the digits of the final sample. Keep any incomplete bytes
					// in the log and report failure.
					if !self.buf.is_empty() {
						self.log
							.write_all(&self.buf)
							.map_err(|e| format!("cannot keep {}'s output: {e}", self.label))?;
						self.buf.clear();
					}
					return Err(self.failure());
				}
				Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
				Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
				Err(e) => {
					let failure = self.failure();
					return Err(format!("cannot read {}'s output ({e}): {failure}", self.label));
				}
			}
		}
	}
}

impl Drop for Process {
	fn drop(&mut self) {
		let _ = self.child.stop();
	}
}

impl Side for Process {
	fn sample(&mut self, iterations: u64) -> Result<Sample, String> {
		self.sample_inner(iterations, |_| Ok(()))
	}
}

#[cfg(test)]
mod test;
