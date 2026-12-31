#[path = "tests/sample.rs"]
mod sample;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use super::__private::{
	Bench, BuildArgument, Meter, Sampler, argument, each, fresh, fresh_timed, kept_timed, plain, relative, single,
};
use super::*;

#[test]
fn runs_only_for_a_runner_of_its_own_protocol() {
	assert_eq!(PROTOCOL, 3);
	assert!(same_protocol(Some("3".into())).is_ok());
	let older = same_protocol(Some("2".into())).unwrap_err();
	assert!(older.contains("speaks protocol 2"), "{older}");
	assert!(
		older.contains(&format!("--version {}", env!("CARGO_PKG_VERSION"))),
		"{older}"
	);
	let newer = same_protocol(Some("4".into())).unwrap_err();
	assert!(newer.contains("speaks protocol 4"), "{newer}");
	assert!(newer.contains("cargo update -p swole"), "{newer}");
	let garbled = same_protocol(Some("two".into())).unwrap_err();
	assert!(garbled.contains("speaks protocol two"), "{garbled}");
	let old = same_protocol(None).unwrap_err();
	assert!(old.contains("predates"), "{old}");
}

#[test]
fn declares_each_samplers_timing_window_and_call_reasons() {
	assert_eq!(plain(|| 1u64).window().to_string(), "sample");
	assert_eq!(argument(1u64, |n| n).sampler().window().to_string(), "sample");
	assert_eq!(kept(0u64, |n: &mut u64| *n, None, None).window().to_string(), "sample");
	assert_eq!(plain(String::new).window().to_string(), "call output_drop");
	assert_eq!(
		argument(1u64, |_| String::new()).sampler().window().to_string(),
		"call output_drop"
	);
	assert_eq!(
		argument([0u8; 256], |input| input[0]).sampler().window().to_string(),
		"sample"
	);
	assert_eq!(
		argument(String::new(), |s| s.len()).sampler().window().to_string(),
		"call input_drop"
	);
	assert_eq!(
		argument(String::new(), |s| s).sampler().window().to_string(),
		"call input_drop,output_drop"
	);
	#[derive(Clone)]
	struct CloneOnly(u64);
	assert_eq!(
		argument(CloneOnly(0), |input| input.0).sampler().window().to_string(),
		"call input_clone"
	);
	assert_eq!(fresh(|| Ok(0u64), |n: u64| n).window().to_string(), "call setup");
	assert_eq!(
		fresh(|| Ok(String::new()), |s: String| s).window().to_string(),
		"call setup,input_drop,output_drop"
	);
	assert_eq!(
		kept(0u64, |_: &mut u64| String::new(), None, None).window().to_string(),
		"call output_drop"
	);
	assert_eq!(
		kept(0u64, |n: &mut u64| *n, step(|_: &mut u64| {}), None)
			.window()
			.to_string(),
		"call before"
	);
	assert_eq!(
		kept(0u64, |n: &mut u64| *n, None, step(|_: &mut u64| {}))
			.window()
			.to_string(),
		"call after"
	);
	assert_eq!(
		kept(
			0u64,
			|_: &mut u64| String::new(),
			step(|_: &mut u64| {}),
			step(|_: &mut u64| {}),
		)
		.window()
		.to_string(),
		"call before,after,output_drop"
	);
	assert_eq!(
		fresh_timed(|| Ok(()), |(), _: Iterations| Duration::ZERO)
			.window()
			.to_string(),
		"own"
	);
	assert_eq!(
		kept_timed((), |_: &mut (), _: Iterations| Duration::ZERO)
			.window()
			.to_string(),
		"own"
	);
}

/// A step between calls, boxed.
type Step<I> = Box<dyn FnMut(&mut I)>;

/// [`__private::kept`] as `#[bench]` calls it, from the one closure both of its own run.
fn kept<I: 'static, O: 'static>(
	input: I,
	call: impl FnMut(&mut I) -> O + 'static,
	before: Option<Step<I>>,
	after: Option<Step<I>>,
) -> Box<dyn Sampler> {
	let call = Rc::new(RefCell::new(call));
	let measured = call.clone();
	__private::kept(
		input,
		std::mem::needs_drop::<O>(),
		move |input| __private::discard(call.borrow_mut()(input)),
		move |input, measure| measure.run(|| measured.borrow_mut()(input)),
		before,
		after,
	)
}

/// A step whose closure names its input's type.
fn step<I>(step: impl FnMut(&mut I) + 'static) -> Option<Step<I>> {
	Some(Box::new(step))
}

fn nothing() -> Box<dyn Sampler> {
	fresh(|| Ok(()), |()| ())
}

fn empty_case() -> __private::Prepared {
	__private::prepared(None, || __private::Built {
		derived: None,
		sampler: nothing(),
	})
}

/// Holds every test that measures a call, since whether one is measured, and the counters
/// registered, are the process's.
fn serial() -> std::sync::MutexGuard<'static, ()> {
	static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
	SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn bench(module: &'static str, name: &'static str) -> Bench {
	Bench {
		file: "benches/a.rs",
		module,
		name,
		cases: || single(0, empty_case),
	}
}

#[test]
fn names_each_case_by_file_module_function_and_argument() {
	let benches = [
		bench("a", "top"),
		bench("a::inner::deeper", "nested"),
		Bench {
			file: "benches/a.rs",
			module: "a",
			name: "sized",
			cases: || each(0, ["16", "1024"], |_| empty_case()),
		},
	];
	let cases = cases(&benches, None).unwrap();
	let names: Vec<&str> = cases.keys().map(String::as_str).collect();
	assert_eq!(
		names,
		[
			"benches/a.rs::inner::deeper::nested",
			"benches/a.rs::sized[1024]",
			"benches/a.rs::sized[16]",
			"benches/a.rs::top",
		]
	);
}

#[cfg(windows)]
#[test]
fn names_a_windows_file_with_forward_slashes() {
	let bench = Bench {
		file: "benches\\a.rs",
		..bench("a", "f")
	};
	assert_eq!(bench.base(), "benches/a.rs::f");
}

#[test]
fn refuses_two_cases_of_one_name_and_args_of_none() {
	let twice = [Bench {
		file: "benches/a.rs",
		module: "a",
		name: "f",
		cases: || each(0, [1, 1], |_| empty_case()),
	}];
	assert_eq!(
		cases(&twice, None).err().unwrap(),
		"two benchmarks are named benches/a.rs::f[1]"
	);
	// Two registrations of the same function both match a selected case.
	let registrations = [bench("a", "f"), bench("a", "f")];
	assert_eq!(
		cases(&registrations, Some("benches/a.rs::f")).err().unwrap(),
		"two benchmarks are named benches/a.rs::f"
	);
	let lines = [Bench {
		file: "benches/a.rs",
		module: "a",
		name: "f",
		cases: || each(0, ["a\nb"], |_| empty_case()),
	}];
	assert!(cases(&lines, None).err().unwrap().contains("control character"));
	let empty = [Bench {
		file: "benches/a.rs",
		module: "a",
		name: "f",
		cases: || each(0, Vec::<u8>::new(), |_| empty_case()),
	}];
	assert!(cases(&empty, None).unwrap().is_empty());
	// A target whose benchmarks are all compiled out, such as on another OS, lists none.
	assert!(cases(&[], None).unwrap().is_empty());
}

#[test]
fn a_name_with_a_nul_is_refused() {
	assert!(Meter::new("a\0b", false).is_err());
}

#[test]
fn a_file_must_be_relative() {
	assert!(relative("benches/a.rs"));
	assert!(relative("rs/net/benches/a.rs"));
	assert!(!relative("/home/me/ws/benches/a.rs"));
	assert!(!relative("C:\\ws\\benches\\a.rs"));
	assert!(!relative("\\\\server\\ws\\a.rs"));
}

/// What a sampler did, in order.
type Log = Rc<RefCell<Vec<&'static str>>>;

/// An output that logs its drop.
struct Dropped(Log);

impl Drop for Dropped {
	fn drop(&mut self) {
		self.0.borrow_mut().push("drop");
	}
}

#[test]
fn a_fresh_input_is_built_just_before_each_call() {
	let _serial = serial();
	let log = Log::default();
	let (made, called) = (log.clone(), log.clone());
	let mut sampler = fresh(
		move || {
			made.borrow_mut().push("make");
			Ok(())
		},
		move |()| {
			called.borrow_mut().push("call");
			Dropped(called.clone())
		},
	);
	// An output to drop, so each call's input is built before it, and its output dropped after.
	sampler.time(2).unwrap();
	assert_eq!(*log.borrow(), ["make", "call", "drop", "make", "call", "drop"]);
	log.borrow_mut().clear();
	sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
	assert_eq!(*log.borrow(), ["make", "call", "drop"]);

	// Setup still runs just before each call, since it may reset what the call reads.
	let log = Log::default();
	let made = log.clone();
	let called = log.clone();
	let mut sampler = fresh(
		move || {
			made.borrow_mut().push("make");
			Ok(1u64)
		},
		move |n: u64| {
			called.borrow_mut().push("call");
			n
		},
	);
	sampler.time(2).unwrap();
	assert_eq!(*log.borrow(), ["make", "call", "make", "call"]);
}

#[test]
fn a_kept_input_takes_its_steps_around_each_call() {
	let _serial = serial();
	let log = Log::default();
	let (before, after, called) = (log.clone(), log.clone(), log.clone());
	let mut sampler = kept(
		0u64,
		move |n: &mut u64| {
			*n += 1;
			called.borrow_mut().push("call");
			Dropped(called.clone())
		},
		step(move |_: &mut u64| before.borrow_mut().push("before")),
		step(move |_: &mut u64| after.borrow_mut().push("after")),
	);
	sampler.time(2).unwrap();
	let each = ["before", "call", "drop", "after"];
	assert_eq!(*log.borrow(), [each, each].concat());
	log.borrow_mut().clear();
	sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
	assert_eq!(*log.borrow(), each);

	// Without steps, every output still drops before the next call, so a guard it holds never
	// blocks the next.
	let log = Log::default();
	let called = log.clone();
	let mut sampler = kept(
		(),
		move |_: &mut ()| {
			called.borrow_mut().push("call");
			Dropped(called.clone())
		},
		None,
		None,
	);
	sampler.time(2).unwrap();
	assert_eq!(*log.borrow(), ["call", "drop", "call", "drop"]);
}

#[test]
fn a_benchmark_that_times_itself_reports_its_own_time() {
	let _serial = serial();
	let mut sampler = kept_timed(0u64, |runs: &mut u64, iterations: Iterations| {
		*runs += 1;
		Duration::from_nanos(iterations.map(|i| i + 1).sum())
	});
	assert_eq!(sampler.time(3).unwrap(), 6);
	let mut sampler = fresh_timed(
		|| Ok(7u64),
		|seven: u64, iterations: Iterations| Duration::from_nanos(seven * iterations.count() as u64),
	);
	assert_eq!(sampler.time(2).unwrap(), 14);
}

#[test]
fn only_a_benchmark_that_times_itself_says_so() {
	assert!(!nothing().self_timed());
	assert!(kept_timed((), |_: &mut (), _: Iterations| Duration::ZERO).self_timed());
}

#[test]
fn serves_a_sample_for_each_line() {
	let _serial = serial();
	let mut out = Vec::new();
	let sampler = kept_timed((), |_: &mut (), iterations: Iterations| {
		Duration::from_nanos(10 * iterations.count() as u64)
	});
	let throughput = format!("\n{THROUGHPUT}bytes 8 a");
	serve("a", sampler, throughput, "1\n4\n".as_bytes(), &mut out, false).unwrap();
	let out = String::from_utf8(out).unwrap();
	// What each call processes comes once, before the first sample.
	let rest = out.strip_prefix("\nswole throughput bytes 8 a\n").unwrap();
	assert!(!rest.contains(THROUGHPUT), "{out}");
	let lines: Vec<&str> = rest
		.lines()
		.filter(|line| !line.is_empty() && !line.starts_with(RECORDED))
		.collect();
	#[cfg(all(any(unix, windows), target_pointer_width = "64"))]
	{
		// What the process used over each sample comes before its line; a benchmark's own timer
		// covers less than the sample, so no wall clock comes with it.
		assert_eq!(lines.len(), 4, "{out}");
		assert_eq!([lines[1], lines[3]], ["swole sample 10", "swole sample 40"]);
		for usage in [lines[0], lines[2]] {
			let fields = usage.strip_prefix(RUSAGE).unwrap();
			#[cfg(windows)]
			let fields = fields.strip_prefix("windows ").unwrap();
			// Minor faults, the fourth of Unix's seven, are `-` where macOS's count fell.
			let fields: Vec<&str> = fields.split(' ').collect();
			for (i, field) in fields.iter().enumerate() {
				assert!(
					field.parse::<u64>().is_ok() || (cfg!(unix) && i == 3 && *field == "-"),
					"{usage}"
				);
			}
			assert_eq!(fields.len(), if cfg!(windows) { 5 } else { 7 }, "{usage}");
		}
		// One clock around the whole sample says over how long.
		let mut out = Vec::new();
		serve(
			"a",
			kept((), |_| (), None, None),
			String::new(),
			"1\n".as_bytes(),
			&mut out,
			false,
		)
		.unwrap();
		let out = String::from_utf8(out).unwrap();
		let lines: Vec<&str> = out
			.lines()
			.filter(|line| !line.is_empty() && !line.starts_with(RECORDED))
			.collect();
		assert_eq!(lines.len(), 3, "{out}");
		assert!(lines[0].starts_with(RUSAGE), "{out}");
		let wall: u64 = lines[1].strip_prefix(WALL).unwrap().parse().unwrap();
		assert!(wall > 0, "{out}");
	}
	#[cfg(not(all(any(unix, windows), target_pointer_width = "64")))]
	assert_eq!(lines, ["swole sample 10", "swole sample 40"]);
	for bad in ["0\n", "x\n", " 1\n"] {
		let err = serve("a", nothing(), String::new(), bad.as_bytes(), Vec::new(), false).unwrap_err();
		assert!(err.contains("cannot sample"), "{bad:?}: {err}");
	}
}

static TURNS: Counter = Counter::new("test_turns");
static STRESS: Counter = Counter::new("test_recorded_stress");

#[test]
fn recorded_counter_registration_is_safe_when_threads_race() {
	let _serial = serial();
	recorded::forgive();
	recorded::reset();
	recorded::open();
	std::thread::scope(|scope| {
		for _ in 0..16 {
			scope.spawn(|| {
				for _ in 0..1_000 {
					STRESS.add(1);
				}
			});
		}
	});
	recorded::close();
	let value = recorded::values()
		.into_iter()
		.find(|reading| reading.to_string().contains("test_recorded_stress"))
		.expect("the raced counter is reported");
	assert_eq!(value.to_string(), "sum count 16000 test_recorded_stress");
	recorded::check().unwrap();
}

#[test]
fn records_what_each_measured_call_or_sample_added() {
	let _serial = serial();
	recorded::forgive();
	let mut sampler = kept(0u64, |_: &mut u64| TURNS.add(3), step(|_: &mut u64| {}), None);
	recorded::reset();
	sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
	assert!(
		recorded::values()
			.iter()
			.any(|r| r.to_string() == "sum count 3 test_turns")
	);
	// A counter registered before, but added to by no call since, is no later benchmark's.
	recorded::reset();
	nothing().count(&Meter::new("b", false).unwrap(), 0).unwrap();
	assert!(recorded::values().is_empty());
	recorded::check().unwrap();

	// A sample's line holds its calls' total, before the sample's own.
	let mut out = Vec::new();
	serve("a", sampler, String::new(), "2\n4\n".as_bytes(), &mut out, false).unwrap();
	let out = String::from_utf8(out).unwrap();
	let recorded: Vec<&str> = out.lines().filter(|line| line.starts_with(RECORDED)).collect();
	assert!(recorded.contains(&"swole recorded sum count 6 test_turns a"), "{out}");
	assert!(recorded.contains(&"swole recorded sum count 12 test_turns a"), "{out}");
	let at = |needle: &str| out.find(needle).unwrap();
	assert!(at("swole recorded sum count 6 ") < at("swole sample "), "{out}");
	// Decreasing readings put the peak in the first call. The second sample starts fresh.
	static PEAK: Peak = Peak::new("test_peak").in_bytes();
	let sampler = kept(
		u64::MAX,
		|n: &mut u64| {
			PEAK.record(*n);
			*n -= 1;
		},
		None,
		None,
	);
	let mut out = Vec::new();
	serve("a", sampler, String::new(), "3\n2\n".as_bytes(), &mut out, false).unwrap();
	let out = String::from_utf8(out).unwrap();
	let peaks: Vec<_> = out.lines().filter(|line| line.starts_with(RECORDED)).collect();
	assert_eq!(
		peaks,
		[
			format!("swole recorded max bytes {} test_peak a", u64::MAX),
			format!("swole recorded max bytes {} test_peak a", u64::MAX - 3),
		]
	);
	// A benchmark that times itself records over its own iterations.
	let sampler = kept_timed((), |_: &mut (), iterations: Iterations| {
		TURNS.add(iterations.count() as u64);
		Duration::from_nanos(1)
	});
	let mut out = Vec::new();
	serve("a", sampler, String::new(), "5\n".as_bytes(), &mut out, false).unwrap();
	assert!(
		String::from_utf8(out)
			.unwrap()
			.contains("swole recorded sum count 5 test_turns a")
	);
}

#[test]
fn a_counter_can_overflow_across_calls_in_one_sample() {
	static TOTAL: Counter = Counter::new("test_sample_total");
	let _serial = serial();
	let mut sampler = kept((), |_: &mut ()| TOTAL.add(1 << 63), None, None);
	// Keeping the sampler through calibration must still give each sample its own total.
	for _ in 0..2 {
		time_sample("a", sampler.as_mut(), 1).unwrap();
		recorded::check().unwrap();
	}
	let mut out = Vec::new();
	let err = serve("a", sampler, String::new(), "2\n".as_bytes(), &mut out, false);
	recorded::forgive();
	assert_eq!(err.unwrap_err(), "a: the swole::Counter test_sample_total overflowed");
	assert!(out.is_empty(), "a failed sample must emit no count");
}

#[test]
fn an_add_outside_a_measured_call_fails_naming_its_counter() {
	static SETUP: Counter = Counter::new("test_setup");
	static PEAK_SETUP: Peak = Peak::new("test_peak_setup");
	static STEP: Counter = Counter::new("test_step");
	static BETWEEN: Counter = Counter::new("test_between");
	static LATE: Counter = Counter::new("test_late");
	let _serial = serial();
	let outside = |name: &str, err: String| {
		assert!(
			err.contains(&format!(
				"swole::Counter {name} was added to while no call was measured"
			)),
			"{err}"
		);
		recorded::forgive();
	};
	recorded::forgive();

	// In setup, which runs just before each call.
	let sampler = fresh(
		|| {
			SETUP.add(1);
			Ok(())
		},
		|()| (),
	);
	let err = serve("a", sampler, String::new(), "1\n".as_bytes(), Vec::new(), false).unwrap_err();
	outside("test_setup", err);

	let sampler = fresh(
		|| {
			PEAK_SETUP.record(1);
			Ok(())
		},
		|()| (),
	);
	let err = serve("a", sampler, String::new(), "1\n".as_bytes(), Vec::new(), false).unwrap_err();
	assert!(
		err.contains("swole::Peak test_peak_setup was recorded while no call was measured"),
		"{err}"
	);
	recorded::forgive();

	// In a step between calls.
	let sampler = kept((), |_: &mut ()| (), step(|_: &mut ()| STEP.add(1)), None);
	let err = serve("a", sampler, String::new(), "1\n".as_bytes(), Vec::new(), false).unwrap_err();
	outside("test_step", err);

	// In the drop of the input a sampler kept, after the last sample.
	static DROPPED: Counter = Counter::new("test_dropped");
	struct Adds;
	impl Drop for Adds {
		fn drop(&mut self) {
			DROPPED.add(1);
		}
	}
	let sampler = kept(Adds, |_: &mut Adds| (), None, None);
	let err = serve("a", sampler, String::new(), "1\n".as_bytes(), Vec::new(), false).unwrap_err();
	outside("test_dropped", err);

	// Between samples, which no call covers.
	let mut sampler = nothing();
	sampler.time(1).unwrap();
	BETWEEN.add(1);
	sampler.time(1).unwrap();
	outside("test_between", recorded::check().unwrap_err());

	// From a thread its call started, which adds once the call has returned.
	let (go, wait) = std::sync::mpsc::channel::<()>();
	let worker = Rc::new(RefCell::new(None));
	let spawned = worker.clone();
	let mut sampler = kept(
		Some(wait),
		move |wait: &mut Option<std::sync::mpsc::Receiver<()>>| {
			let wait = wait.take().unwrap();
			*spawned.borrow_mut() = Some(std::thread::spawn(move || {
				wait.recv().unwrap();
				LATE.add(1);
			}));
		},
		None,
		None,
	);
	sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
	recorded::check().unwrap();
	go.send(()).unwrap();
	worker.borrow_mut().take().unwrap().join().unwrap();
	outside("test_late", recorded::check().unwrap_err());
}

#[test]
fn a_counter_takes_only_a_short_lowercase_name() {
	for bad in ["", "Turns", "worker-turns", "worker turns", "é", &"a".repeat(29)] {
		let name: &'static str = Box::leak(bad.to_owned().into_boxed_str());
		assert!(std::panic::catch_unwind(|| Counter::new(name)).is_err(), "{bad:?}");
	}
	let _ = Counter::new("worker_turns_2");
	let _ = Counter::new("a".repeat(28).leak());
}

#[test]
fn two_counters_of_one_name_fail() {
	static FIRST: Counter = Counter::new("test_twice");
	static SECOND: Counter = Counter::new("test_twice");
	let _serial = serial();
	recorded::forgive();
	let mut sampler = fresh(
		|| Ok(()),
		|()| {
			FIRST.add(1);
			SECOND.add(1);
		},
	);
	sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
	assert_eq!(
		recorded::check().unwrap_err(),
		"two swole counters are named test_twice: share one module-level static across benchmarks, or rename one"
	);
	recorded::forgive();

	static COUNTER: Counter = Counter::new("test_counter_peak");
	static PEAK: Peak = Peak::new("test_counter_peak");
	let mut sampler = fresh(
		|| Ok(()),
		|()| {
			COUNTER.add(1);
			PEAK.record(1);
		},
	);
	sampler.count(&Meter::new("a", false).unwrap(), 0).unwrap();
	assert!(recorded::check().unwrap_err().contains("test_counter_peak"));
	recorded::forgive();
}
