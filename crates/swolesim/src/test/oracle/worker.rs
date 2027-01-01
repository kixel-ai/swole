//! Private, same-binary protocol. Each request is seven native-endian words followed by
//! the generated block. Each reply starts with its exact byte count and ends at that
//! boundary, including the native signal handler's fixed-size frame.
use super::*;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const SNAPSHOT: u64 = 0;
const TRANSLATED_FAULT: u64 = 1;
const NATIVE_FAULT: u64 = 2;
const INSTRUCTIONS: u64 = 3;

const ENTRY: &str = "test::oracle::worker::entry";
const RESPONSE_FD: &str = "SWOLESIM_ORACLE_RESPONSE_FD";
// Reserve half of swole test's 60 s default for the parent to diagnose and reap.
const BUDGET: Duration = Duration::from_secs(30);
// The block lives between GUEST and the first snapshot page.
const MAX_CODE: usize = (SHARED - GUEST) as usize;

pub(in crate::test) struct Worker {
	child: Child,
	response: io::PipeReader,
	errors: io::PipeReader,
	deadline: Instant,
}

fn nonblocking(fd: &impl AsRawFd) -> io::Result<()> {
	// SAFETY: this end of the fresh pipe has no other file status flags to preserve.
	if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
		return Err(io::Error::last_os_error());
	}
	Ok(())
}

fn ready(fd: RawFd, events: i16, deadline: Instant) -> io::Result<()> {
	let mut item = libc::pollfd { fd, events, revents: 0 };
	loop {
		let remaining = deadline.saturating_duration_since(Instant::now());
		if remaining.is_zero() {
			return Err(io::ErrorKind::TimedOut.into());
		}
		// SAFETY: item holds one valid pollfd, with a timeout rounded up to milliseconds.
		let n = unsafe { libc::poll(&mut item, 1, remaining.as_millis() as i32 + 1) };
		if n > 0 {
			return Ok(());
		}
		if n < 0 {
			let err = io::Error::last_os_error();
			if err.kind() != io::ErrorKind::Interrupted {
				return Err(err);
			}
		}
	}
}

// Once the child is reaped, no more bytes can arrive. A concurrent spawn may
// still hold a CLOEXEC writer briefly between fork and exec, delaying EOF.
fn available(pipe: &mut io::PipeReader, buf: &mut [u8]) -> io::Result<usize> {
	loop {
		match pipe.read(buf) {
			Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(0),
			Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
			result => return result,
		}
	}
}

impl Worker {
	fn spawn(probe: &str) -> io::Result<Self> {
		let deadline = Instant::now() + BUDGET;
		let (response, writer) = io::pipe()?;
		let (errors, stderr) = io::pipe()?;
		nonblocking(&response)?;
		nonblocking(&errors)?;
		// A long panic message must never block the worker on a full diagnostics pipe.
		nonblocking(&stderr)?;
		let fd = writer.as_raw_fd();
		let parent = std::process::id() as libc::pid_t;
		let mut command = Command::new(std::env::current_exe()?);
		command
			.args(["--exact", ENTRY, "--nocapture"])
			.env(RESPONSE_FD, fd.to_string())
			.env("SWOLESIM_ORACLE_PROBE", probe)
			.stdin(Stdio::piped())
			.stdout(Stdio::null())
			.stderr(stderr);
		// SAFETY: only raw system calls in the pre-exec child. All pipes start CLOEXEC.
		// Preserve Command's exec-error pipe until exec, and inherit only our response
		// writer beyond stdio, even when another test has a non-CLOEXEC descriptor.
		unsafe {
			command.pre_exec(move || {
				if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0
					|| libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) < 0
					|| libc::fcntl(fd, libc::F_SETFD, 0) < 0
				{
					return Err(io::Error::last_os_error());
				}
				// Close the race if libtest died before PR_SET_PDEATHSIG.
				if libc::getppid() != parent {
					libc::_exit(1);
				}
				Ok(())
			});
		}
		let worker = Self {
			child: command.spawn()?,
			response,
			errors,
			deadline,
		};
		nonblocking(worker.child.stdin.as_ref().unwrap())?;
		Ok(worker)
	}

	pub(super) fn run<T>(f: impl FnOnce(&mut Self) -> T) -> T {
		let mut worker = Self::spawn("").expect("spawn oracle worker");
		let result = f(&mut worker);
		worker.finish(Ok(())).unwrap_or_else(|err| panic!("{err}"));
		result
	}

	pub(super) fn snapshot(&mut self, guest: &[u8], mode: u64, input: u64, flags: u64, protection: i32, rip: u64) -> Vec<u8> {
		self.request(guest, [SNAPSHOT, mode, input, flags, protection as u64, rip], RESPONSE_BYTES)
	}

	fn request(&mut self, guest: &[u8], params: [u64; 6], len: usize) -> Vec<u8> {
		assert!((1..=MAX_CODE).contains(&guest.len()));
		self.exchange(guest, params, len)
			.unwrap_or_else(|err| panic!("{}", self.finish(Err(err)).unwrap_err()))
	}

	fn exchange(&mut self, guest: &[u8], params: [u64; 6], len: usize) -> io::Result<Vec<u8>> {
		let mut request: Vec<_> = std::iter::once(guest.len() as u64)
			.chain(params)
			.flat_map(u64::to_ne_bytes)
			.collect();
		request.extend_from_slice(guest);
		let stdin = self.child.stdin.as_mut().unwrap();
		let mut rest = request.as_slice();
		while !rest.is_empty() {
			ready(stdin.as_raw_fd(), libc::POLLOUT, self.deadline)?;
			match stdin.write(rest) {
				Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
				Ok(n) => rest = &rest[n..],
				Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => (),
				Err(e) => return Err(e),
			}
		}
		let mut header = [0; 8];
		self.read_exact(&mut header)?;
		if u64::from_ne_bytes(header) != len as u64 {
			return Err(io::Error::other("wrong response length"));
		}
		let mut reply = vec![0; len];
		self.read_exact(&mut reply)?;
		Ok(reply)
	}

	fn read_exact(&mut self, mut rest: &mut [u8]) -> io::Result<()> {
		while !rest.is_empty() {
			ready(self.response.as_raw_fd(), libc::POLLIN, self.deadline)?;
			match self.response.read(rest) {
				Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated response")),
				Ok(n) => rest = &mut rest[n..],
				Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => (),
				Err(e) => return Err(e),
			}
		}
		Ok(())
	}

	fn wait(&mut self) -> io::Result<ExitStatus> {
		// Pipe EOF alone cannot prove exit: a worker could close its output then hang.
		// SAFETY: this unreaped child belongs to us, and pidfd_open takes no pointers.
		let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, self.child.id(), 0) };
		if fd < 0 {
			return Err(io::Error::last_os_error());
		}
		// SAFETY: pidfd_open returned a fresh descriptor, owned here until poll returns.
		let fd = unsafe { OwnedFd::from_raw_fd(fd as RawFd) };
		ready(fd.as_raw_fd(), libc::POLLIN, self.deadline)?;
		self.child.wait()
	}

	fn finish(&mut self, protocol: io::Result<()>) -> Result<(), String> {
		drop(self.child.stdin.take());
		let status = match self.wait() {
			Ok(status) => status,
			Err(err) => {
				let status = self.kill_and_reap();
				if err.kind() == io::ErrorKind::TimedOut {
					return Err(format!(
						"oracle timeout, killed and reaped {}: {status}",
						self.child.id()
					));
				}
				return Err(format!("oracle wait: {err}"));
			}
		};
		let mut errors = [0; libc::PIPE_BUF];
		let n = available(&mut self.errors, &mut errors).map_err(|err| format!("oracle stderr: {err}"))?;
		let stderr = String::from_utf8_lossy(&errors[..n]);
		if let Some(signal) = status.signal() {
			return Err(format!("oracle unexpected signal {signal}: {stderr}"));
		}
		if status.code() == Some(125) {
			return Err(format!("oracle child panic ({status}): {stderr}"));
		}
		if status.code() == Some(126) {
			return Err("oracle pipe/protocol: native fault write failed".into());
		}
		if !status.success() {
			return Err(format!("oracle child {status}: {stderr}"));
		}
		protocol.map_err(|err| format!("oracle pipe/protocol: {err}"))?;
		if available(&mut self.response, &mut [0]).map_err(|err| format!("oracle pipe: {err}"))? != 0 {
			return Err("oracle pipe/protocol: trailing bytes".into());
		}
		Ok(())
	}

	fn kill_and_reap(&mut self) -> ExitStatus {
		// On Unix Child::kill sends SIGKILL and Child::wait retries waitpid on EINTR.
		self.child.kill().expect("kill oracle child");
		self.child.wait().expect("reap oracle child")
	}
}

impl Drop for Worker {
	fn drop(&mut self) {
		// Also cover unwinding on an architectural mismatch halfway through a batch.
		// Both operations are no-ops for an already waited Child.
		self.kill_and_reap();
	}
}

pub(super) fn fault(guest: &[u8], signal: i32, handler: Option<u64>) -> FaultState {
	Worker::run(|worker| {
		let mut run = |params| {
			let frame = worker.request(guest, params, size_of::<FaultState>());
			std::array::from_fn(|i| word(&frame, i as u64 * 8))
		};
		let Some(handler) = handler else {
			return run([NATIVE_FAULT, 0, signal as u64, 0, 0, 0]);
		};
		let [setup, counted]: [FaultState; 2] =
			[0, 1].map(|mode| run([TRANSLATED_FAULT, mode, signal as u64, 0, 0, handler]));
		assert_eq!(setup, counted, "recovered state in setup versus counted mode");
		counted
	})
}

// 0 unavailable, 1 without a far-branch witness or 2 with one, then the CPU, the
// rejected pairs, and the instructions, times and far branches of both intervals.
type InstructionReply = [u64; 11];

fn encode_instructions(result: Option<pmu::Measurement>) -> InstructionReply {
	let Some(pmu::Measurement {
		cpu,
		rejected,
		measured: m,
		overhead: o,
	}) = result
	else {
		return [0; 11];
	};
	let (tag, [mf, of]) = match (m.far_branches, o.far_branches) {
		(None, None) => (1, [0; 2]),
		(Some(m), Some(o)) => (2, [m, o]),
		_ => panic!("only one interval has a far-branch witness"),
	};
	[
		tag,
		cpu as u64,
		rejected,
		m.instructions,
		m.enabled,
		m.running,
		mf,
		o.instructions,
		o.enabled,
		o.running,
		of,
	]
}

fn decode_instructions(reply: InstructionReply) -> Option<pmu::Measurement> {
	let [tag, cpu, rejected, m, me, mr, mf, o, oe, or, of] = reply;
	let witnessed = match (tag, mf, of) {
		(0, ..) if reply == [0; 11] => return None,
		(1, 0, 0) => false,
		(2, ..) => true,
		_ => panic!("oracle pipe/protocol: invalid PMU result"),
	};
	let reading = |instructions, enabled, running, far_branches: u64| pmu::Reading {
		instructions,
		enabled,
		running,
		far_branches: witnessed.then_some(far_branches),
	};
	Some(pmu::Measurement {
		cpu: cpu as usize,
		rejected,
		measured: reading(m, me, mr, mf),
		overhead: reading(o, oe, or, of),
	})
}

pub(super) fn instructions(guest: &[u8], flags: u64, protection: i32) -> Option<pmu::Measurement> {
	Worker::run(|worker| {
		let frame = worker.request(
			guest,
			[INSTRUCTIONS, 0, 0, flags, protection as u64, 0],
			size_of::<InstructionReply>(),
		);
		decode_instructions(std::array::from_fn(|i| word(&frame, i as u64 * 8)))
	})
}

#[test]
fn instruction_reply_preserves_both_intervals() {
	for reply in [
		[1, 17, 0, 60, 130, 130, 0, 24, 92, 92, 0],
		[2, 17, 3, 60, 130, 130, 1, 24, 92, 92, 1],
	] {
		assert_eq!(encode_instructions(decode_instructions(reply)), reply);
	}
	assert_eq!(decode_instructions(encode_instructions(None)), None);
}

#[test]
fn entry() {
	let Ok(fd) = std::env::var(RESPONSE_FD) else { return };
	crate::install_panic_hook();
	let fd: RawFd = fd.parse().unwrap();
	// SAFETY: libtest startup has finished. Replace /dev/null with the private pipe
	// so even the signal handler can write its frame without accessing Rust state.
	unsafe {
		assert_eq!(libc::dup2(fd, libc::STDOUT_FILENO), libc::STDOUT_FILENO);
		assert_eq!(libc::close(fd), 0);
	}
	serve();
	// SAFETY: every response is flushed. Keep libtest's summary off the pipe.
	unsafe { libc::_exit(0) }
}

fn serve() {
	let probe = std::env::var("SWOLESIM_ORACLE_PROBE").unwrap();
	let mut input_pipe = io::stdin().lock();
	let mut output = io::stdout().lock();
	loop {
		let mut header = [0; 56];
		if input_pipe.read(&mut header[..1]).unwrap() == 0 {
			return;
		}
		input_pipe.read_exact(&mut header[1..]).unwrap();
		let [len, op, mode, input, flags, protection, target] = std::array::from_fn(|i| word(&header, i as u64 * 8));
		assert!((1..=MAX_CODE as u64).contains(&len));
		let mut guest = vec![0; len as usize];
		input_pipe.read_exact(&mut guest).unwrap();
		if !probe.is_empty() {
			return serve_probe(&probe, &mut output);
		}
		let reply = match op {
			// Step::Stop parks the process leader, and signal::retire blocks signals
			// on the retiring thread. Each guest needs a fresh non-leader thread.
			SNAPSHOT | TRANSLATED_FAULT => std::thread::spawn(move || {
				if op == SNAPSHOT {
					run_translated(&guest, mode as usize, input, flags, protection as i32, target, None)
				} else {
					run_translated(&guest, mode as usize, 0, 0x202, RX, target, Some(input as i32))
				}
			})
			.join()
			.unwrap(),
			NATIVE_FAULT => {
				map_code(&guest, RX);
				map(STACK, state::STACK_SIZE);
				output
					.write_all(&(size_of::<FaultState>() as u64).to_ne_bytes())
					.unwrap();
				output.flush().unwrap();
				run_native_fault(input as i32, STACK);
			}
			INSTRUCTIONS => {
				let result = pmu::perf_instruction_delta_with_protection(&guest, flags, protection as i32)
					.expect("instructions:u measurement failed");
				encode_instructions(result)
					.into_iter()
					.flat_map(u64::to_ne_bytes)
					.collect()
			}
			_ => panic!("unknown oracle operation {op}"),
		};
		output.write_all(&(reply.len() as u64).to_ne_bytes()).unwrap();
		output.write_all(&reply).unwrap();
		output.flush().unwrap();
	}
}

fn serve_probe(probe: &str, output: &mut impl Write) {
	match probe {
		"panic" => panic!("panic probe"),
		"signal" => {
			// SAFETY: this probe kills only the isolated process executing it.
			unsafe { libc::raise(libc::SIGKILL) };
		}
		"fds" => {
			// Only stdio and read_dir's own handle remain in this worker.
			assert_eq!(std::fs::read_dir("/proc/self/fd").unwrap().count(), 4);
			output.write_all(&1u64.to_ne_bytes()).unwrap();
			output.write_all(b"!").unwrap();
		}
		"hang" => {
			output.write_all(&1u64.to_ne_bytes()).unwrap();
			output.write_all(b"!").unwrap();
			output.flush().unwrap();
			loop {
				std::thread::park();
			}
		}
		"truncated" => output.write_all(&1u64.to_ne_bytes()).unwrap(),
		"malformed" => output.write_all(&u64::MAX.to_ne_bytes()).unwrap(),
		"extra" => {
			output.write_all(&1u64.to_ne_bytes()).unwrap();
			output.write_all(b"xx").unwrap();
		}
		_ => unreachable!(),
	}
	output.flush().unwrap();
}

#[test]
fn child_failure_diagnostics() {
	for (probe, expected) in [
		("panic", "oracle child panic"),
		("signal", "oracle unexpected signal 9"),
		("truncated", "oracle pipe/protocol: truncated response"),
		("malformed", "oracle pipe/protocol: wrong response length"),
		("extra", "oracle pipe/protocol: trailing bytes"),
	] {
		let mut worker = Worker::spawn(probe).unwrap();
		let result = worker.exchange(&[0], [0; 6], 1);
		let err = worker.finish(result.map(drop)).unwrap_err();
		assert!(err.contains(expected), "{probe}: {err}");
		if probe == "panic" {
			assert!(err.contains("panic probe") && err.contains("125"), "{err}");
		}
	}
}

#[test]
fn worker_inherits_only_its_pipes() {
	let mut worker = Worker::spawn("fds").unwrap();
	assert_eq!(worker.request(&[0], [0; 6], 1), b"!");
	worker.finish(Ok(())).unwrap();
}

#[test]
fn deadline_kills_and_reaps_a_hung_child() {
	let mut worker = Worker::spawn("hang").unwrap();
	let pid = worker.child.id() as libc::pid_t;
	// Wait for the child to enter the hang before expiring its deadline. No timing race.
	assert_eq!(worker.request(&[0], [0; 6], 1), b"!");
	worker.deadline = Instant::now();
	let err = worker.finish(Ok(())).unwrap_err();
	assert!(err.contains("oracle timeout"), "{err}");
	assert_eq!(worker.child.try_wait().unwrap().unwrap().signal(), Some(libc::SIGKILL));
	// SAFETY: only query this child's status. Even a zombie would yield a PID, not ECHILD.
	assert_eq!(unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) }, -1);
	assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ECHILD));
}

#[test]
fn parallel_translations_faults_and_counters() {
	let start = std::sync::Barrier::new(4);
	std::thread::scope(|scope| {
		for offset in 0..4 {
			let start = &start;
			scope.spawn(move || {
				start.wait();
				for signal in [libc::SIGSEGV, libc::SIGFPE, libc::SIGILL] {
					for step in 0..4 {
						match (step + offset) % 4 {
							0 => {
								let input = signal as u64;
								let snapshot = translated_execution(&[0x48, 0xff, 0xc0, 0xc3], input, 0x202);
								assert_eq!(snapshot.state.gprs[0], input + 1);
								assert_eq!(snapshot.ir, 2);
							}
							1 => assert_eq!(translated_fault_execution(signal)[0], fault_block(signal).1),
							2 => assert_eq!(native_fault_execution(signal)[0], fault_block(signal).1),
							_ => assert_hardware_ir(&[0x48, 0xff, 0xc0, 0xc3], 0x202, 2, "parallel inc; ret"),
						}
					}
				}
			});
		}
	});
}

#[test]
fn batch_resets_guest_memory_registers_and_code() {
	Worker::run(|worker| {
		let baseline = worker.execution(&[0xc3], 0, 0x202).state;
		let mut dirty = seed_register(3, 0xfeed);
		dirty.extend(store_rip(3, TEST_MEMORY_BASE, GUEST + dirty.len() as u64));
		dirty.push(0xc3);
		let changed = worker.execution(&dirty, 0, 0x202).state;
		assert_eq!(changed.gprs[3], 0xfeed);
		assert_ne!(changed.memory, baseline.memory);
		assert_snapshot_eq(&worker.execution(&[0xc3], 0, 0x202).state, &baseline, "after a dirty block");

		// A previous guest's exit must not leave SIGSEGV blocked in the next guest.
		let (guest, rip, handler) = fault_block(libc::SIGSEGV);
		let frame = worker.request(
			&guest,
			[TRANSLATED_FAULT, 1, libc::SIGSEGV as u64, 0, 0, handler],
			size_of::<FaultState>(),
		);
		assert_eq!(word(&frame, 0), rip);
	});
}
