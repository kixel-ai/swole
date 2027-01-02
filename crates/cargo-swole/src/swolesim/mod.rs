//! Adapter between cargo-swole and the standalone SwoleSim worker.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) use ::swolesim::{BACKEND, EVENTS, POLICY, WORKER, launch_layout};
use ::swolesim::{Instr, Launch as SimLaunch, Name, Pin, Report, Request, ReturnKind, Scope};

/// Re-enter the runner after mbx grants the worker a CPU.
pub(crate) const GRANTED: &str = "__swolesim-granted";

/// The simulated CPU description, probed on the CPU class every worker runs on.
pub(crate) fn cpu() -> Result<String, String> {
	crate::perf::with_affinity(&crate::cores::performance()?, || Ok(::swolesim::cpu()))
}

/// Becomes the worker mbx granted a CPU, keeping to `cpus`, the list [`worker_command`] passed.
/// Returns only to say why it cannot.
pub(crate) fn granted(cpus: &str) -> String {
	use std::os::unix::process::CommandExt as _;
	let command = crate::perf::helper().and_then(|helper| Ok(worker_command(&helper, None, &crate::perf::cpus(cpus)?)));
	match command {
		Ok(mut worker) => format!("cannot exec SwoleSim worker: {}", worker.stdin(Stdio::inherit()).exec()),
		Err(err) => err,
	}
}

/// The command of a worker that keeps to `cpus`: the whole CPU class the fingerprint probed, never
/// one CPU of it. The guest sees none of the host's CPUs, so the kernel may move a worker between
/// them, and those that start together on one CPU spread instead of sharing it until they end.
fn worker_command(helper: &Path, mbx: Option<&Path>, cpus: &[usize]) -> Command {
	let mut worker = if let Some(mbx) = mbx {
		// mbx schedules by the CPUs it may use itself, so the worker narrows only once granted.
		let mut command = Command::new(mbx);
		command
			.args(["reserve", "--cpus", "1", "--"])
			.args([helper.as_os_str(), GRANTED.as_ref()])
			.arg(crate::perf::list(cpus));
		command
	} else {
		let mut command = Command::new(helper);
		command.arg(WORKER).env_clear();
		crate::perf::pin_command(&mut command, cpus);
		command
	};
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
	cpus: &[usize],
	cpu: &str,
	detail: bool,
) -> Result<(Command, Request), String> {
	let helper = crate::perf::helper()?;
	let mut worker = worker_command(&helper, crate::mbx::scheduler().as_deref(), cpus);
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
	cpus: &[usize],
	policy: &str,
	detail: bool,
) -> Result<std::process::Output, String> {
	let (mut worker, request) = launch(command, staged, cpus, policy, detail)?;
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
pub(crate) fn count(
	job: &crate::Job,
	dir: &crate::Work,
	cpus: &[usize],
	policy: &str,
	cache: &crate::LaunchCache,
) -> crate::Measured {
	Ok(measure(job, dir, cpus, policy, false, Some(cache))?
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
	cpus: &[usize],
	policy: &str,
	detail: bool,
	cache: Option<&crate::LaunchCache>,
) -> Result<Vec<Measurement>, String> {
	let label = &job.label;
	let results = dir.join("swolesim");
	std::fs::create_dir_all(&results).map_err(|e| format!("cannot create {}: {e}", results.display()))?;
	let mut command = job.command();
	let layout = guest_layout(&command);
	command.env(crate::protocol::ONE_CPU, "1");
	let launch = match cache {
		Some(cache) => crate::Launch::new_cached(&command, &job.owned, cache)?,
		None => crate::Launch::new(&command, &job.owned)?,
	};
	let command = launch.command(&command);
	let output = run(&command, Some((&results, &launch)), cpus, policy, detail).map_err(|e| format!("{label}: {e}"))?;
	std::fs::write(dir.join("stdout"), &output.stdout).map_err(|e| e.to_string())?;
	std::fs::write(dir.join("stderr"), &output.stderr).map_err(|e| e.to_string())?;
	if !output.status.success() {
		return Err(format!(
			"{label}: SwoleSim failed ({}), its output kept in {}\n{}",
			output.status,
			dir.kept(),
			String::from_utf8_lossy(&output.stderr).trim_end()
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
			if dump.costs.ir() == 0 {
				return Err(format!("{label}: SwoleSim measured nothing for {:?}", dump.name));
			}
			let costs = dump.costs;
			let mut details = crate::profile::measures(&costs);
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
				.map(|(name, costs)| (function(name), *costs))
				.collect();
			let mut callers = crate::profile::Callers::new();
			for (callee, caller, count, costs) in &dump.calls {
				callers.entry(function(callee)).or_default().insert(
					function(caller),
					crate::profile::Call {
						count: *count,
						costs: *costs,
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
			sum.add(costs);
			hot.lines.entry((file.clone(), *line)).or_default().add(costs);
			let instr = hot.instrs.entry(*address).or_insert_with(|| Instr {
				costs: Costs::default(),
				at: (file.clone(), *line),
			});
			instr.costs.add(costs);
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
	if discovered.listed.is_empty() {
		return Ok(std::collections::BTreeSet::new());
	}
	let cpus = crate::cores::performance()?;
	discovered.relist(|command, label| run(command, None, &cpus, policy, false).map_err(|e| format!("{label}: {e}")))
}

#[cfg(test)]
mod test;
