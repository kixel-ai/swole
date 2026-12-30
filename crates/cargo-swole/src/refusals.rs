//! Non-PMU measurement refusals. A test can exercise several paths, so require each
//! diagnostic in that particular test body. Never search the implementation for evidence.
use quote::ToTokens as _;

struct UntrustedRefusal {
	test: &'static str,
	diagnostic: &'static str,
}

fn check(source: &str, cases: &[UntrustedRefusal]) {
	let file = syn::parse_file(source).unwrap();
	for case in cases {
		let test = file.items.iter().find_map(|item| {
			let syn::Item::Fn(function) = item else { return None };
			let has = |attr| function.attrs.iter().any(|a| a.path().is_ident(attr));
			(function.sig.ident == case.test && has("test") && !has("ignore") && !has("cfg") && !has("cfg_attr"))
				.then_some(function)
		});
		let Some(test) = test else {
			panic!("missing live refusal test {} for {:?}", case.test, case.diagnostic)
		};
		let body = test.block.to_token_stream().to_string();
		assert!(
			body.contains(case.diagnostic),
			"{} no longer checks {:?}",
			case.test,
			case.diagnostic
		);
	}
}

#[test]
fn every_non_pmu_refusal_has_a_triggering_test() {
	let case = |test, diagnostic| UntrustedRefusal { test, diagnostic };
	let measured = "swolesim_repeats_and_measures_heap_in_one_pass";
	let timed = "self_timed_checks_every_call_and_compares_exactly";
	check(
		include_str!("../tests/integration/run.rs"),
		&[
			case(measured, "body is empty or optimized away"),
			case(
				"swolesim_rejects_constant_returns_but_keeps_tiny_work",
				"body folded to returning a constant",
			),
			case(
				"refuses_missing_incomplete_or_overlapping_function_counts",
				"SwoleSim measured nothing for",
			),
			case(measured, "fixture.bin [syscall 0 (read)]"),
			case(measured, "its measured call read the environment variable SIM_UNPINNED"),
			case(measured, "its measured call read the environment array"),
			case(
				"refuses_a_kernel_read_in_the_measured_call",
				"its measured call read /proc/cpuinfo",
			),
			case(
				"hashes_the_variables_each_benchmark_reads_and_refuses_reads_inside_a_count",
				"unpinned guest read from /proc/cpuinfo",
			),
			case(
				"builds_one_binary_for_every_mode_whatever_the_checkout_path",
				"protocol 3",
			),
			case("counts_a_target_that_lists_no_benchmark_as_none", "has harness = true"),
			case("fails_on_two_benchmarks_of_one_name", "two benchmarks are named a"),
			case(
				"sim_rejects_counts_for_another_benchmark",
				"SwoleSim should measure other alone",
			),
			case(timed, "expected 1 iterations, ran 0"),
			case(timed, "returned Duration::ZERO"),
			case(timed, "iterations took no time"),
			case(
				"rejects_recorded_counter_overflow",
				"the swole::Counter audit_total overflowed",
			),
			case(
				"bench_refuses_a_static_executable_in_the_heap_pass",
				"SWOLE_HEAP counts allocations only under swole's allocation interposer",
			),
		],
	);
	let declarations = "checks_counter_declarations_before_output";
	check(
		include_str!("../tests/integration/bench.rs"),
		&[
			case(declarations, "high (max count) and benches/spin.rs::total (sum count)"),
			case(declarations, "data (sum bytes) and benches/spin.rs::total (sum count)"),
		],
	);
	let libc = "validates_mapped_libc_and_rejects_missing_or_mixed_builds";
	check(
		include_str!("fingerprint/test.rs"),
		&[
			case(libc, "malformed libc identity"),
			case(libc, "did not report its mapped libc identity"),
			case(libc, "different libc builds"),
		],
	);
}
