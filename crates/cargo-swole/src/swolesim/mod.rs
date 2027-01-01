//! Adapter between cargo-swole and the standalone SwoleSim worker.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

pub(crate) use ::swolesim::{BACKEND, EVENTS, POLICY, WORKER, launch_layout};
use ::swolesim::{Instr, Launch as SimLaunch, Name, Pin, Report, Request, ReturnKind, Scope};

/// Re-enter the runner after mbx grants the worker a CPU.
pub(crate) const GRANTED: &str = "__swolesim-granted";

/// The simulated CPU description, probed on the same preferred CPU class as each worker.
pub(crate) fn cpu() -> Result<String, String> {
	let cpu = crate::sim_cpu()?;
	crate::perf::with_affinity(&[cpu], || Ok(::swolesim::cpu()))
}

pub(crate) fn worker() -> Result<(), String> {
	if crate::perf::allowed()?.len() != 1 {
		let cpu = crate::sim_cpu()?;
		crate::perf::pin(&[cpu]).map_err(|e| format!("cannot pin SwoleSim worker: {e}"))?;
	}
	::swolesim::worker()
}

fn worker_command(helper: &Path, mbx: Option<&Path>) -> Command {
	let mut worker = if let Some(mbx) = mbx {
		let mut command = Command::new(mbx);
		command
			.args(["reserve", "--cpus", "1", "--"])
			.args([helper.as_os_str(), GRANTED.as_ref()]);
		command
	} else {
		Command::new(helper)
	};
	if mbx.is_none() {
		worker.arg(WORKER);
	}
	if mbx.is_none() {
		worker.env_clear();
	}
	worker.stdin(Stdio::piped());
	worker
}

fn guest_environment_map(command: &Command) -> BTreeMap<OsString, OsString> {
	let mut environment = crate::launched(command);
	// SwoleSim refuses unvirtualized XSAVE state. Bind every dynamic symbol before the guest
	// starts so glibc cannot enter its XSAVEC PLT resolver during the measured call.
	environment.insert("LD_BIND_NOW".into(), "1".into());
	environment
}

fn guest_environment(command: &Command) -> Vec<Vec<u8>> {
	guest_environment_map(command)
		.iter()
		.map(|(key, value)| [key.as_bytes(), b"=", value.as_bytes()].concat())
		.collect()
}

fn guest_layout(command: &Command) -> String {
	let environment = guest_environment_map(command);
	launch_layout(environment.keys().map(|name| name.as_os_str()))
}

/// The worker's command and the launch it reads: the runner's own `staged` launch with the
/// directory its images report to, or none when only listing.
fn launch(
	command: &Command,
	staged: Option<(&Path, &crate::Launch)>,
	cpu: &str,
	detail: bool,
) -> Result<(Command, Request), String> {
	let helper = crate::perf::helper()?;
	let mut worker = worker_command(&helper, crate::mbx::scheduler().as_deref());
	if let Some(cwd) = command.get_current_dir() {
		worker.current_dir(cwd);
	}
	let program = command.get_program();
	let mut args: Vec<Vec<u8>> = std::iter::once(program)
		.chain(command.get_args())
		.map(|arg| arg.as_bytes().to_vec())
		.collect();
	let env = guest_environment(command);
	// The guest may change directory before reporting or starting another image.
	let reports = staged
		.map(|(dir, _)| {
			dir.canonicalize()
				.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))
		})
		.transpose()?;
	let aliases = staged.map(|(_, staged)| {
		let aliases = staged.aliases();
		assert!(aliases.is_absolute());
		aliases
	});
	let mut launch = SimLaunch::new(reports, aliases, cpu.to_owned(), detail);
	if let Some((_, staged)) = staged {
		let real = staged
			.path()
			.canonicalize()
			.map_err(|e| format!("cannot resolve {}: {e}", staged.path().display()))?;
		let utf8 = |path: PathBuf| {
			path.into_os_string().into_string().map_err(|path| {
				format!(
					"SwoleSim requires a UTF-8 guest executable path, not {}",
					path.display()
				)
			})
		};
		let shown = utf8(staged.shown())?;
		args[0] = shown.clone().into_bytes();
		launch.pin = Some(Pin {
			shown,
			real: utf8(real)?,
		});
	}
	Ok((
		worker,
		Request {
			program: program.as_bytes().to_vec(),
			args,
			env,
			launch,
		},
	))
}

fn run(
	command: &Command,
	staged: Option<(&Path, &crate::Launch)>,
	cpu: usize,
	policy: &str,
	detail: bool,
) -> Result<std::process::Output, String> {
	let (mut worker, request) = launch(command, staged, policy, detail)?;
	if crate::mbx::scheduler().is_none() {
		crate::perf::pin_command(&mut worker, &[cpu]);
	}
	send(worker, request)
}

fn send(mut worker: Command, request: Request) -> Result<std::process::Output, String> {
	let mut child = crate::lifecycle::Child::spawn_grouped(worker.stdout(Stdio::piped()).stderr(Stdio::piped()))
		.map_err(|e| format!("cannot start SwoleSim: {e}"))?;
	let mut input = child.inner.stdin.take().expect("worker's launch pipe");
	let sent = serde_json::to_writer(&mut input, &request);
	drop(input);
	let output = child.output().map_err(|e| format!("cannot wait for SwoleSim: {e}"))?;
	if output.status.success() {
		sent.map_err(|e| format!("cannot send the SwoleSim launch: {e}"))?;
	}
	Ok(output)
}

/// Run one launch target through a pre-case zygote. The parent is kept at the selector barrier,
/// while children write the same per-job files the ordinary worker path produces.
pub(crate) fn batch(
	jobs: &[(usize, &crate::Job)],
	work: &crate::Work,
	cpus: &[usize],
	policy: &str,
) -> Result<BatchResult, String> {
	debug_assert!(jobs.len() >= 2 && jobs.iter().all(|(_, job)| job.watched()));
	let first = jobs[0].1;
	if jobs
		.iter()
		.any(|(_, job)| job.command.get_program() != first.command.get_program())
	{
		return Err("zygote requires one launch target".to_owned());
	}
	let mut command = first.command();
	let layout = guest_layout(&command);
	let mut cases = Vec::with_capacity(jobs.len());
	for &(index, job) in jobs {
		let name = job.expect.clone().ok_or("zygote requires watched jobs")?;
		cases.push((index, name));
		std::fs::create_dir_all(work.join(index.to_string()).join("swolesim"))
			.map_err(|e| format!("cannot create zygote job directory: {e}"))?;
	}
	command.env(crate::protocol::ONE_CPU, "1");
	let stage = crate::Launch::new(&command, &first.owned)?;
	let staged = stage.command(&command);
	let (mut worker, mut request) = launch(&staged, Some((work, &stage)), policy, false)?;
	if cpus.is_empty() {
		return Err("zygote has no CPUs available".to_owned());
	}
	let spec = BatchSpec {
		root: work.canonicalize().map_err(|e| e.to_string())?,
		cutoff: work.join(format!("zygote-cutoff-{}", jobs[0].0)),
		ready: work.join(format!("zygote-ready-{}", jobs[0].0)),
		cases,
		cpus: cpus.to_vec(),
	};
	let spec_path = work.join(format!("zygote-spec-{}", jobs[0].0));
	let _ = std::fs::remove_file(&spec.ready);
	std::fs::write(&spec_path, serde_json::to_vec(&spec).expect("zygote batch serializes"))
		.map_err(|e| format!("cannot write SwoleSim zygote batch: {e}"))?;
	worker.env("SWOLE_ZYGOTE_FILE", &spec_path);
	crate::perf::pin_command(&mut worker, &[spec.cpus[0]]);
	request.launch.reports = None;
	let output = send(worker, request)?;
	let _ = std::fs::remove_file(&spec_path);
	// The reason goes to the guest's stderr, which it may have closed, so the status alone decides
	// while nothing has forked. A guest that exits so by itself does it again in a fresh worker.
	if output.status.code() == Some(124) && !spec.ready.exists() {
		let reason = String::from_utf8_lossy(&output.stderr);
		let reason = match reason.trim() {
			// The worker writes nothing to a stream the guest put there.
			"" => "the guest changed its standard streams",
			reason => reason,
		};
		eprintln!("swole: zygote fallback: {reason}");
		return Err("zygote fallback".to_owned());
	}
	if !output.status.success() {
		eprintln!("swole: zygote work kept at {}", work.kept());
		return failed_batch(jobs, work, output, &layout, &stage);
	}
	if !spec.ready.exists() {
		eprintln!("swole: zygote fallback: worker exited without reaching the SWOLE_BENCH barrier");
		return Err("zygote fallback".to_owned());
	}
	let remaining = std::fs::read_to_string(&spec.cutoff)
		.ok()
		.map(|text| {
			text.lines()
				.filter_map(|line| line.parse::<usize>().ok())
				.collect::<std::collections::BTreeSet<_>>()
		})
		.unwrap_or_default();
	// Why the parent stopped early, when a fork failed.
	let reason = String::from_utf8_lossy(&output.stderr);
	if !remaining.is_empty() && !reason.trim().is_empty() {
		eprintln!("swole: zygote fallback: {}", reason.trim());
	}
	let found: Vec<(usize, Vec<crate::Found>)> = jobs
		.iter()
		.filter(|&&(index, _)| !remaining.contains(&index))
		.map(|&(index, job)| -> Result<(usize, Vec<crate::Found>), String> {
			let dir = work.job(index.to_string());
			let read = |name: &str| std::fs::read(dir.join(name)).map_err(|e| format!("{}: {e}", dir.kept()));
			let status = child_status(&dir, output.status)?;
			let child_output = std::process::Output {
				status,
				stdout: read("stdout")?,
				stderr: read("stderr")?,
			};
			Ok((
				index,
				collect(job, &dir, dir.join("swolesim"), layout.clone(), child_output, &stage)?
					.into_iter()
					.map(|(found, ..)| found)
					.collect(),
			))
		})
		.collect::<Result<Vec<_>, _>>()?;
	Ok(BatchResult {
		found,
		remaining: remaining.into_iter().collect(),
	})
}

pub(crate) struct BatchResult {
	pub found: Vec<(usize, Vec<crate::Found>)>,
	pub remaining: Vec<usize>,
}

fn child_status(dir: &Path, fallback: std::process::ExitStatus) -> Result<std::process::ExitStatus, String> {
	use std::os::unix::process::ExitStatusExt as _;
	let path = dir.join("zygote-status");
	match std::fs::read_to_string(&path) {
		Ok(status) => status
			.trim()
			.parse::<i32>()
			.map(std::process::ExitStatus::from_raw)
			.map_err(|e| format!("cannot parse {}: {e}", path.display())),
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(fallback),
		Err(error) => Err(format!("cannot read {}: {error}", path.display())),
	}
}

fn failed_batch(
	jobs: &[(usize, &crate::Job)],
	work: &crate::Work,
	output: std::process::Output,
	layout: &str,
	stage: &crate::Launch,
) -> Result<BatchResult, String> {
	let mut errors = Vec::new();
	for &(index, job) in jobs {
		let dir = work.job(index.to_string());
		if !dir.join("zygote-status").exists() {
			continue;
		}
		let read = |name: &str| std::fs::read(dir.join(name)).unwrap_or_default();
		let status = match child_status(&dir, output.status) {
			Ok(status) => status,
			Err(error) => {
				errors.push(error);
				continue;
			}
		};
		let child_output = std::process::Output {
			status,
			stdout: read("stdout"),
			stderr: read("stderr"),
		};
		if let Err(error) = collect(job, &dir, dir.join("swolesim"), layout.to_owned(), child_output, stage) {
			errors.push(error);
		}
	}
	let parent_output = String::from_utf8_lossy(&output.stderr);
	let parent = parent_output.trim();
	let detail = [parent, &errors.join("\n")]
		.into_iter()
		.filter(|text| !text.is_empty())
		.collect::<Vec<_>>()
		.join("\n");
	Err(format!("zygote failed ({}): {detail}", output.status))
}

#[derive(Serialize, Deserialize)]
struct BatchSpec {
	root: PathBuf,
	cutoff: PathBuf,
	ready: PathBuf,
	cases: Vec<(usize, String)>,
	cpus: Vec<usize>,
}

/// Each report the images of a job's processes wrote to `dir`, in file name order.
fn reports(dir: &Path) -> Result<Vec<Report>, String> {
	let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
		.map_err(|e| format!("cannot read {}: {e}", dir.display()))?
		.map(|entry| entry.map(|entry| entry.path()))
		.collect::<Result<_, _>>()
		.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
	paths.sort();
	// A failed image's own error comes first: what the others measured is incomplete without it.
	if let Some(failed) = paths
		.iter()
		.find(|path| path.extension().is_some_and(|ext| ext == "failed"))
	{
		return Err(std::fs::read_to_string(failed).map_err(|e| format!("cannot read {}: {e}", failed.display()))?);
	}
	paths
		.iter()
		.map(|path| {
			let file = std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
			serde_json::from_reader(std::io::BufReader::new(file))
				.map_err(|e| format!("cannot read {}: {e}", path.display()))
		})
		.collect()
}

/// Only measuring images share the job's fingerprint. A wrapper can use another libc.
fn measured_libc(images: &[Report]) -> Result<Option<String>, String> {
	let measured = images
		.iter()
		.filter_map(|image| Some((image.dumps.first()?.name.as_str(), Some(image.libc.as_str()))));
	crate::fingerprint::require_single_libc(measured, true)?
		.as_deref()
		.map(crate::fingerprint::validate_libc_record)
		.transpose()
}

/// Run the guest for one job, following every process it starts, and parse the single-pass
/// result each image wrote.
pub(crate) fn count(job: &crate::Job, dir: &crate::Work, cpu: usize, policy: &str) -> crate::Measured {
	Ok(measure(job, dir, cpu, policy, false)?
		.into_iter()
		.map(|(found, ..)| found)
		.collect())
}

type Measurement = (crate::Found, crate::profile::Costs, crate::profile::Detail);

/// Run the guest for one job, costing each instruction when `detail`, and parse its result: what
/// it found, its costs, and that detail.
pub(crate) fn measure(
	job: &crate::Job,
	dir: &crate::Work,
	cpu: usize,
	policy: &str,
	detail: bool,
) -> Result<Vec<Measurement>, String> {
	let results = dir.join("swolesim");
	std::fs::create_dir_all(&results).map_err(|e| format!("cannot create {}: {e}", results.display()))?;
	let mut command = job.command();
	let layout = guest_layout(&command);
	command.env(crate::protocol::ONE_CPU, "1");
	let launch = crate::Launch::new(&command, &job.owned)?;
	let command = launch.command(&command);
	let output =
		run(&command, Some((&results, &launch)), cpu, policy, detail).map_err(|e| format!("{}: {e}", job.label))?;
	collect(job, dir, results, layout, output, &launch)
}

fn collect(
	job: &crate::Job,
	dir: &crate::Work,
	results: PathBuf,
	layout: String,
	output: std::process::Output,
	launch: &crate::Launch,
) -> Result<Vec<Measurement>, String> {
	let label = &job.label;
	std::fs::write(dir.join("stdout"), &output.stdout).map_err(|e| e.to_string())?;
	std::fs::write(dir.join("stderr"), &output.stderr).map_err(|e| e.to_string())?;
	if !output.status.success() {
		let stderr = String::from_utf8_lossy(&output.stderr);
		let failure = reports(&results).err().map(|error| format!("\n{error}"));
		let failure = failure.filter(|failure| !stderr.contains(failure.trim()));
		return Err(format!(
			"{label}: SwoleSim failed ({}), its output kept in {}\n{}{}",
			output.status,
			dir.kept(),
			stderr.trim_end(),
			failure.unwrap_or_default()
		));
	}
	let images = reports(&results).map_err(|e| format!("{label}: {e}; its output is in {}", dir.kept()))?;
	let mut harness = crate::protocol::Simulated::parse(&output.stdout).map_err(|e| format!("{label}: {e}"))?;
	let mut inputs = crate::inputs::Trace::default();
	let libc = measured_libc(&images).map_err(|e| format!("{label}: {e}"))?;
	// A job that measured another benchmark fails as such, before anything it measured is read.
	let names: Vec<&str> = images
		.iter()
		.flat_map(|image| image.dumps.iter().map(|dump| dump.name.as_str()))
		.collect();
	match (&job.expect, names.as_slice()) {
		(Some(name), [only]) if only == name => {}
		(Some(name), _) => {
			return Err(format!(
				"{label}: SwoleSim should measure {name} alone, but measured [{}], its output is in {}",
				names.join(", "),
				dir.kept()
			));
		}
		(None, []) => {
			return Err(format!(
				"{label} measured no benchmark, its output is in {}",
				dir.kept()
			));
		}
		(None, _) => {}
	}
	let mut measured = Vec::new();
	for image in images {
		let Report {
			dumps,
			inputs: raw,
			enumerated,
			allocator_reaches,
			libc: _,
		} = image;
		let mut one = crate::inputs::Trace::from(raw);
		if enumerated {
			// The ordered set of names and values can affect an array scan even when it
			// only tests pointers. Use the command before its temporary path aliases.
			let mut hash = blake3::Hasher::new();
			for (name, value) in crate::launched(&job.command) {
				hash.update(name.as_encoded_bytes());
				hash.update(b"\0");
				hash.update(value.as_encoded_bytes());
				hash.update(b"\0");
			}
			one.environment_arrays.insert(hash.finalize().to_hex().to_string());
		}
		// Helpers contribute their reads, but only a measuring image supplies first values.
		if dumps.is_empty() {
			one.first.clear();
		}
		inputs.extend(&one);
		for dump in dumps {
			match dump.scope {
				// A harness run via --program skips listing and the protocol handshake,
				// but SWOLE_SETUP still identifies its windows, even on protocol 2.
				Scope::Callgrind if job.watched() || dump.heap.setup.is_some() => {
					return Err(format!(
						"{label}: harness did not request SWOLE_BENCH_FN for {:?}, rebuild with an updated swole",
						dump.name
					));
				}
				Scope::Function(ReturnKind::Empty) => {
					return Err(format!(
						"{label}: SwoleSim measured no work for {:?}: body is empty or optimized away",
						dump.name
					));
				}
				Scope::Function(ReturnKind::Constant) => {
					return Err(format!(
						"{label}: SwoleSim measured no work for {:?}: body folded to returning a constant (pass constant inputs through swole::black_box)",
						dump.name
					));
				}
				_ => {}
			}
			if dump.costs[0] == 0 {
				return Err(format!("{label}: SwoleSim measured nothing for {:?}", dump.name));
			}
			let costs = crate::profile::Costs(dump.costs);
			let mut details = costs.measures();
			details.extend(harness.recorded.remove(dump.name.as_str()).unwrap_or_default());
			crate::recorded::distinct(&dump.name, &details)?;
			let allocs = if !job.watched() {
				None
			} else if !allocator_reaches
				.ok_or_else(|| format!("{label}: harness did not probe its global allocator"))?
			{
				eprintln!("swole: {label}'s global allocator never reaches SwoleSim's libc hooks");
				Some(crate::heap::Allocs::Bypassed)
			} else {
				let setup = dump
					.heap
					.setup
					.ok_or_else(|| format!("{label}: harness did not bracket its setup for SwoleSim"))?;
				let measures = crate::heap::MEASURES
					.iter()
					.zip([
						dump.heap.allocs as f64,
						dump.heap.bytes as f64,
						dump.heap.peak as f64,
						dump.heap.retained as f64,
						setup as f64,
					])
					.map(|(&(name, unit), value)| crate::Measure::new(name, value, unit))
					.collect();
				Some(crate::heap::Allocs::Counted { measures })
			};
			let function = |(object, name): &Name| crate::profile::Function {
				name: name.clone(),
				object: object.clone(),
			};
			let functions = dump
				.functions
				.iter()
				.map(|(name, costs)| (function(name), crate::profile::Costs(*costs)))
				.collect();
			let mut callers = crate::profile::Callers::new();
			for (callee, caller, count, costs) in &dump.calls {
				callers.entry(function(callee)).or_default().insert(
					function(caller),
					crate::profile::Call {
						count: *count,
						costs: crate::profile::Costs(*costs),
					},
				);
			}
			let stacks = dump
				.stacks
				.iter()
				.map(|(stack, count)| {
					let frames = stack
						.iter()
						.map(|(object, name)| crate::sites::Frame::new(name, object))
						.collect();
					(frames, *count)
				})
				.collect();
			let detail = instructions(&dump.detail, &costs).map_err(|e| format!("{}: {e}", job.label))?;
			measured.push((
				crate::Found {
					self_timed: harness.self_timed.contains(dump.name.as_str()),
					throughput: harness.declared.get(&dump.name).copied(),
					name: dump.name,
					count: costs.ir(),
					threaded: dump.threaded,
					libc: libc.clone(),
					details,
					allocs,
					functions,
					callers,
					stacks,
					inputs: Default::default(),
				},
				costs,
				detail,
			));
		}
	}
	if let Some(name) = harness.recorded.keys().next() {
		return Err(format!("{label} recorded counts for unmeasured {name}"));
	}
	inputs.layout.insert(layout);
	inputs.linked_library_path(launch.library_path_read().as_ref());
	for (found, ..) in &mut measured {
		found.inputs = inputs.clone();
	}
	Ok(measured)
}

/// The [`crate::profile::Detail`] of a dump's instructions, which must add up to its `total`.
fn instructions(
	dumped: &[(Name, Vec<Instr>)],
	total: &crate::profile::Costs,
) -> Result<crate::profile::Detail, String> {
	use crate::profile::{Costs, Function, Hot, Instr};
	let mut detail = crate::profile::Detail::new();
	if dumped.is_empty() {
		return Ok(detail);
	}
	let mut sum = Costs::default();
	for ((object, name), instrs) in dumped {
		let hot: &mut Hot = detail
			.entry(Function {
				name: name.clone(),
				object: object.clone(),
			})
			.or_default();
		for (address, file, line, costs) in instrs {
			let costs = Costs(*costs);
			sum.add(&costs);
			hot.lines.entry((file.clone(), *line)).or_default().add(&costs);
			let instr = hot.instrs.entry(*address).or_insert_with(|| Instr {
				costs: Costs::default(),
				at: (file.clone(), *line),
			});
			instr.costs.add(&costs);
		}
	}
	if sum != *total {
		return Err("SwoleSim's instruction costs do not add up to its totals".to_owned());
	}
	Ok(detail)
}

pub(crate) fn relist(
	discovered: &mut crate::cargo::Discovered,
	policy: &str,
) -> Result<std::collections::BTreeSet<String>, String> {
	discovered.relist(|command, label| {
		run(command, None, crate::sim_cpu()?, policy, false).map_err(|e| format!("{label}: {e}"))
	})
}

#[cfg(test)]
mod test;
