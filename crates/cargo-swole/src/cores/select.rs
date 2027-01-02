//! Pure Linux core-selection rules shared by `cores.rs` and the integration test harness's
//! `bench_lock.rs`, keeping test partitioning tied to the production rules without exposing a
//! public library module.

/// The CPUs a kernel list such as `0-7,16` names.
pub(super) fn cpus(list: &str) -> Result<Vec<usize>, String> {
	let mut cpus = Vec::new();
	for range in list.trim().split(',').filter(|range| !range.is_empty()) {
		let number = |n: &str| n.parse::<usize>().map_err(|_| format!("{list:?} is no CPU list"));
		match range.split_once('-') {
			Some((first, last)) => cpus.extend(number(first)?..=number(last)?),
			None => cpus.push(number(range)?),
		}
	}
	Ok(cpus)
}

/// The CPU `cores::reserve` times on: the last isolated CPU in `cpus`, else `cpus.last()`.
pub(super) fn preferred_cpu(cpus: &[usize], isolated: Option<&[usize]>) -> Option<(usize, bool)> {
	let cpu = isolated
		.and_then(|isolated| cpus.iter().rev().find(|cpu| isolated.contains(cpu)))
		.copied()
		.or_else(|| cpus.last().copied())?;
	Some((cpu, isolated.is_some_and(|isolated| isolated.contains(&cpu))))
}

/// The highest-capacity CPUs of `cpus`, when `capacity` reports every CPU's capacity.
pub(super) fn highest_capacity(cpus: &[usize], capacity: impl Fn(usize) -> Option<u32>) -> Option<Vec<usize>> {
	let ranked: Vec<_> = cpus
		.iter()
		.copied()
		.map(|cpu| Some((cpu, capacity(cpu)?)))
		.collect::<Option<Vec<_>>>()?;
	let max = ranked.iter().map(|(_, capacity)| *capacity).max()?;
	Some(
		ranked
			.into_iter()
			.filter_map(|(cpu, capacity)| (capacity == max).then_some(cpu))
			.collect(),
	)
}

/// The pure CPU-eligibility rule behind `cores::performance`: Intel's `cpu_core` list when present
/// and allowed, otherwise the highest-capacity CPUs when `capacity` reports every allowed CPU.
pub(super) fn performance_cpus(
	allowed: Vec<usize>,
	intel_cpus: Option<&str>,
	capacity: impl Fn(usize) -> Option<u32>,
) -> Result<Vec<usize>, String> {
	let Some(list) = intel_cpus else {
		if let Some(cpus) = highest_capacity(&allowed, capacity) {
			return Ok(cpus);
		}
		return Ok(allowed);
	};
	let cores: Vec<usize> = cpus(list)?.into_iter().filter(|cpu| allowed.contains(cpu)).collect();
	Ok(if cores.is_empty() { allowed } else { cores })
}
