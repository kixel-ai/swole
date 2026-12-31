//! Reads a stock libtest binary's output, run with `--test-threads=1`: it prints `test NAME ... `
//! as each test starts and the result when it ends, so the test running at any moment is known.
//! A test's own writes to its file descriptors share the pipe, so a start line may end in other
//! output, with the result on a line of its own after it.

use std::collections::{BTreeMap, BTreeSet};

/// Most output kept for one test's failure, or for a process's tail: a test that prints without
/// bound cannot make the runner hold it all.
pub const MAX_KEPT: usize = 1024 * 1024;

/// The line [`super::GRANTED`] prints once mbx grants a batch its core.
pub const GRANTED: &str = "\u{1}swole: granted\u{1}";

/// How a test that ran ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
	Ok,
	Failed,
	Ignored,
}

/// What a line of output says happened.
#[derive(Debug, PartialEq)]
pub enum Event {
	/// mbx granted the batch its core, so the binary starts now.
	Granted,
	/// libtest started, after the binary's start-up.
	Running,
	/// libtest summed up its run, its last line.
	Summary,
	/// A test started.
	Started(String),
	/// A test ended.
	Finished(String, Status),
}

/// The state of one process's output.
#[derive(Default)]
pub struct Parser {
	line: Vec<u8>,
	/// The test whose start line is the partial line, already reported started.
	started: Option<String>,
	/// The test whose start line ended in other output, so its result comes on a line of its own.
	pending: Option<String>,
	/// Each enclosing libtest run's pending test, while a run a test started prints its own.
	enclosing: Vec<Option<String>>,
	/// Whether libtest is printing its failures' captured output.
	failures: bool,
	/// The failed test whose captured output is being read.
	section: Option<String>,
	/// A `failures:` line in captured output is ambiguous until the following line identifies the
	/// summary's indented failure list.
	marker: bool,
	/// A blank after a marker is held until the next line distinguishes captured output from the
	/// summary's separator.
	marker_blank: bool,
	/// Each failed test's captured output, as libtest printed it after the tests.
	pub captured: BTreeMap<String, String>,
	/// Failed tests, including ones whose stdout was not captured.
	failed: BTreeSet<String>,
	/// Whether libtest is listing its failed tests' names, after their captured output.
	listing: bool,
	/// The tests the last libtest run to list its failures listed.
	pub listed: BTreeSet<String>,
	/// The last of everything the process printed.
	pub tail: Vec<u8>,
}

impl Parser {
	/// Reads `bytes` the process printed, returning what they say happened, in order.
	pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
		self.tail.extend_from_slice(bytes);
		if self.tail.len() > MAX_KEPT {
			self.tail.drain(..self.tail.len() - MAX_KEPT);
		}
		let mut events = Vec::new();
		for &byte in bytes {
			if byte == b'\n' {
				let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
				self.complete(line.trim_end_matches('\r'), &mut events);
			} else if self.line.len() < MAX_KEPT {
				self.line.push(byte);
			}
		}
		// libtest ends a start line only when its test ends. Captured output is not its own.
		if self.started.is_none()
			&& !self.failures
			&& let Some(name) = String::from_utf8_lossy(&self.line)
				.strip_prefix("test ")
				.and_then(|rest| rest.split_once(" ... "))
				.map(|(name, _)| unmode(name))
		{
			self.started = Some(name.to_owned());
			events.push(Event::Started(name.to_owned()));
		}
		events
	}

	fn complete(&mut self, line: &str, events: &mut Vec<Event>) {
		let started = self.started.take();
		if line == GRANTED {
			events.push(Event::Granted);
			return;
		}
		if self.listing {
			match line.strip_prefix("    ") {
				Some(name) => {
					self.listed.insert(name.to_owned());
					return;
				}
				None => self.listing = false,
			}
		}
		if self.failures {
			if self.marker {
				if let Some(name) = line.strip_prefix("    ")
					&& (self.captured.contains_key(name) || self.failed.contains(name))
				{
					// The list of names that ends the captured output. libtest prints its own last,
					// just before its summary, so it replaces any a closed nested run printed.
					self.marker = false;
					self.failures = false;
					self.section = None;
					self.listing = true;
					self.listed.clear();
					self.listed.insert(name.to_owned());
					return;
				}
				if line.is_empty() {
					self.marker_blank = true;
					return;
				}
				if self.marker_blank {
					if let Some(name) = &self.section {
						let kept = self.captured.get_mut(name).expect("a section has its entry");
						if kept.len() < MAX_KEPT {
							kept.push_str("failures:\n\n");
						}
					}
					self.marker_blank = false;
				} else if let Some(name) = &self.section {
					let kept = self.captured.get_mut(name).expect("a section has its entry");
					if kept.len() < MAX_KEPT {
						kept.push_str("failures:\n");
					}
				}
				self.marker = false;
			}
			if line == "failures:" {
				self.marker = self.section.is_some();
				self.marker_blank = false;
				if self.section.is_none() {
					self.failures = false;
					self.listing = true;
					self.listed.clear();
				}
			} else if let Some(name) = line.strip_prefix("---- ").and_then(|l| l.strip_suffix(" stdout ----")) {
				self.section = Some(name.to_owned());
				self.captured.insert(name.to_owned(), String::new());
			} else if let Some(name) = &self.section {
				let kept = self.captured.get_mut(name).expect("a section has its entry");
				if kept.len() < MAX_KEPT {
					// What fits beside the newline, cut at a character.
					let room = MAX_KEPT - kept.len() - 1;
					kept.push_str(&line[..line.floor_char_boundary(room)]);
					kept.push('\n');
				}
			}
			return;
		}
		// libtest prints its failures once no test runs, so while one does, the line is its own.
		if line == "failures:" && self.pending.is_none() {
			self.failures = true;
		} else if header(&plain(line)) {
			self.enclosing.push(self.pending.take());
			events.push(Event::Running);
		} else if summary(&plain(line)) {
			self.pending = self.enclosing.pop().flatten();
			events.push(Event::Summary);
		} else if let Some(rest) = line.strip_prefix("test ")
			&& let Some((name, outcome)) = rest.split_once(" ... ")
		{
			let name = unmode(name);
			if started.as_deref() != Some(name) {
				events.push(Event::Started(name.to_owned()));
			}
			match status(outcome) {
				Some(status) => {
					if status == Status::Failed {
						self.failed.insert(name.to_owned());
					}
					events.push(Event::Finished(name.to_owned(), status));
				}
				None => self.pending = Some(name.to_owned()),
			}
		} else if let Some(status) = status(line)
			&& let Some(name) = self.pending.take()
		{
			if status == Status::Failed {
				self.failed.insert(name.clone());
			}
			events.push(Event::Finished(name, status));
		}
	}
}

/// `line` without the color a libtest run with `--color=always` adds, which only one a test runs
/// into the same stdout does: swole's own runs print to a pipe, so a colored result is never theirs.
fn plain(line: &str) -> String {
	let mut text = Vec::with_capacity(line.len());
	let mut bytes = line.as_bytes().iter();
	while let Some(&byte) = bytes.next() {
		if byte == 0x1b && bytes.as_slice().first() == Some(&b'[') {
			// A control sequence runs to its final byte.
			bytes.by_ref().skip(1).find(|byte| (0x40..=0x7e).contains(*byte));
		} else {
			text.push(byte);
		}
	}
	String::from_utf8_lossy(&text).into_owned()
}

/// Whether `line` is libtest's summary of its run.
fn summary(line: &str) -> bool {
	line.starts_with("test result: ok. ") || line.starts_with("test result: FAILED. ")
}

/// Whether `line` is libtest's `running N tests`, with the seed a shuffled run adds, which a
/// runner's own output may resemble.
fn header(line: &str) -> bool {
	let line = match line
		.strip_suffix(')')
		.and_then(|rest| rest.rsplit_once(" (shuffle seed: "))
	{
		Some((rest, seed)) if !seed.is_empty() && seed.bytes().all(|byte| byte.is_ascii_digit()) => rest,
		_ => line,
	};
	line.strip_prefix("running ")
		.and_then(|rest| rest.strip_suffix(" tests").or_else(|| rest.strip_suffix(" test")))
		.is_some_and(|count| !count.is_empty() && count.bytes().all(|byte| byte.is_ascii_digit()))
}

/// A test's name, without the mode libtest prints after a `#[should_panic]` test's.
fn unmode(name: &str) -> &str {
	name.strip_suffix(" - should panic").unwrap_or(name)
}

/// The status a libtest result names, if `text` is one.
fn status(text: &str) -> Option<Status> {
	match text {
		"ok" => Some(Status::Ok),
		"FAILED" => Some(Status::Failed),
		_ if text == "ignored" || text.starts_with("ignored, ") => Some(Status::Ignored),
		_ => None,
	}
}

/// The tests `binary --list --format terse` printed, in order.
pub fn listed(stdout: &str) -> Vec<String> {
	stdout
		.lines()
		.filter_map(|line| line.trim_end_matches('\r').strip_suffix(": test"))
		.map(str::to_owned)
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn started(name: &str) -> Event {
		Event::Started(name.to_owned())
	}

	fn finished(name: &str, status: Status) -> Event {
		Event::Finished(name.to_owned(), status)
	}

	#[test]
	fn tells_each_test_as_it_starts_and_ends() {
		let mut parser = Parser::default();
		assert_eq!(
			parser.feed(b"\nrunning 3 tests\ntest a::b ... "),
			[Event::Running, started("a::b")]
		);
		assert_eq!(parser.feed(b"ok\ntest c "), [finished("a::b", Status::Ok)]);
		assert_eq!(parser.feed(b"... "), [started("c")]);
		assert_eq!(
			parser.feed(b"ignored, slow\ntest d ... FAILED\n"),
			[
				finished("c", Status::Ignored),
				started("d"),
				finished("d", Status::Failed)
			]
		);
	}

	#[test]
	fn names_a_should_panic_test_as_it_was_listed() {
		let mut parser = Parser::default();
		assert_eq!(parser.feed(b"test a - should panic ... "), [started("a")]);
		assert_eq!(
			parser.feed(b"ok\ntest b - should panic ... FAILED\n"),
			[finished("a", Status::Ok), started("b"), finished("b", Status::Failed)]
		);
	}

	#[test]
	fn reads_a_result_after_a_tests_own_output() {
		let mut parser = Parser::default();
		assert_eq!(parser.feed(b"test a ... "), [started("a")]);
		// A child the test ran wrote straight to the pipe, ending the start line.
		assert_eq!(parser.feed(b"hello\nworld\n"), []);
		assert_eq!(parser.feed(b"FAILED\n"), [finished("a", Status::Failed)]);
		// The start line and the output in one read.
		assert_eq!(
			parser.feed(b"test b ... noise\nok\n"),
			[started("b"), finished("b", Status::Ok)]
		);
		// A lone `ok` with no test pending is output, not a result.
		assert_eq!(parser.feed(b"ok\n"), []);
		// The start line and unended output in one read, from a test that then hangs.
		assert_eq!(parser.feed(b"test c ... booting"), [started("c")]);
		assert_eq!(parser.feed(b"\nok\n"), [finished("c", Status::Ok)]);
	}

	#[test]
	fn keeps_each_failures_captured_output() {
		let mut parser = Parser::default();
		let out = "test a ... FAILED\ntest b ... FAILED\n\nfailures:\n\n---- a stdout ----\nthread 'a' panicked\nfailures:\nboom\n\n---- b stdout ----\nbad\n\n\nfailures:\n    a\n    b\n\ntest result: FAILED. 0 passed; 2 failed\n";
		parser.feed(out.as_bytes());
		assert_eq!(parser.captured["a"], "thread 'a' panicked\nfailures:\nboom\n\n");
		assert_eq!(parser.captured["b"], "bad\n\n\n");
		assert_eq!(parser.listed, BTreeSet::from(["a".to_owned(), "b".to_owned()]));
		// A later run's list, such as the outer harness's after a nested one's, replaces it.
		parser.feed(
			b"\nfailures:\n\n---- c stdout ----\nbad\n\nfailures:\n    c\n\ntest result: FAILED. 1 passed; 1 failed\n",
		);
		assert_eq!(parser.listed, BTreeSet::from(["c".to_owned()]));
		// A test's own `failures:`, while it runs, opens no captured output.
		let mut running = Parser::default();
		assert_eq!(running.feed(b"test a ... "), [started("a")]);
		assert_eq!(running.feed(b"progress\nfailures:\nok\n"), [finished("a", Status::Ok)]);
		assert_eq!(
			running.feed(b"test b ... ok\n"),
			[started("b"), finished("b", Status::Ok)]
		);
		// A test output line that merely reads `failures:` before the summary changes nothing.
		assert_eq!(
			parser.feed(b"test c ... ok\n"),
			[started("c"), finished("c", Status::Ok)]
		);
		// A captured line read in part, as a test's own start line would be, starts nothing.
		let mut parser = Parser::default();
		parser.feed(b"test b ... ok\ntest a ... FAILED\n\nfailures:\n\n---- a stdout ----\n");
		assert_eq!(parser.feed(b"test b ... booting"), []);
		assert_eq!(parser.feed(b"\n"), []);
		// Output past the bound is cut to it, at a character.
		let mut parser = Parser::default();
		let long = "é".repeat(MAX_KEPT);
		parser.feed(format!("test a ... FAILED\n\nfailures:\n\n---- a stdout ----\nx\n{long}\n{long}\n").as_bytes());
		let kept = &parser.captured["a"];
		assert!(kept.len() <= MAX_KEPT && kept.len() > MAX_KEPT - 4, "{}", kept.len());
	}

	#[test]
	fn lists_a_failed_test_without_captured_stdout_and_keeps_literal_markers() {
		let mut parser = Parser::default();
		parser.feed(
			b"test silent ... FAILED\ntest noisy ... FAILED\n\nfailures:\n\n---- noisy stdout ----\nfailures:\nnoise\n\nfailures:\n    silent\n    noisy\n\ntest result: FAILED. 0 passed; 2 failed\n",
		);
		assert_eq!(parser.captured["noisy"], "failures:\nnoise\n\n");
		assert_eq!(parser.listed, BTreeSet::from(["silent".to_owned(), "noisy".to_owned()]));
	}

	#[test]
	fn knows_libtests_header_from_a_runners_output() {
		let mut parser = Parser::default();
		assert_eq!(
			parser.feed(
				b"running integration tests
running  tests
running 12 tests
running 1 test
running 2 tests (shuffle seed: 7)
running 2 tests (shuffle seed: )
"
			),
			[Event::Running, Event::Running, Event::Running]
		);
	}

	#[test]
	fn tells_a_colored_run_opens_and_closes_but_never_credits_its_result() {
		let mut parser = Parser::default();
		assert_eq!(parser.feed(b"test a ... "), [started("a")]);
		// A child's colored `ok` closes the start line, then the child's colored run.
		assert_eq!(
			parser.feed(b"\x1b[32mok\x1b[0m\nrunning 1 test\ntest a ... \x1b[32mok\x1b[0m\n\ntest result: \x1b[32mok\x1b[0m. 1 passed\n"),
			[Event::Running, started("a"), Event::Summary]
		);
		// The test's own result, uncolored, as swole's runs print.
		assert_eq!(parser.feed(b"ok\n"), [finished("a", Status::Ok)]);
	}

	#[test]
	fn keeps_a_pending_test_through_a_run_it_started() {
		let mut parser = Parser::default();
		parser.feed(b"running 1 test\n");
		assert_eq!(parser.feed(b"test a ... "), [started("a")]);
		// The test's child, another test of the binary, colored, leaving its own result unread.
		assert_eq!(
			parser
				.feed(b"\nrunning 1 test\ntest b ... \x1b[32mok\x1b[0m\n\ntest result: \x1b[32mok\x1b[0m. 1 passed\n"),
			[Event::Running, started("b"), Event::Summary]
		);
		assert_eq!(parser.feed(b"ok\n"), [finished("a", Status::Ok)]);
	}

	#[test]
	fn knows_when_mbx_granted_the_core() {
		let mut parser = Parser::default();
		assert_eq!(
			parser.feed(format!("{GRANTED}\nrunning 1 test\n").as_bytes()),
			[Event::Granted, Event::Running]
		);
	}

	#[test]
	fn lists_only_tests() {
		let out = "a::b: test\nc: bench\nnoise\nd: test\r\n";
		assert_eq!(listed(out), ["a::b", "d"]);
	}
}
