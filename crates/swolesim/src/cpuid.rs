// These leaves describe the core, so they can vary within one host. The cache leaves among them
// describe the simulated caches instead, see [`cache_leaves`].
const CORE_LEAVES: &[u32] = &[
	0x2,
	0x4,
	0x6,
	0xb,
	0x10,
	0x14,
	0x16,
	0x18,
	0x1a,
	0x1c,
	0x1f,
	0x23,
	0x8000_0005,
	0x8000_0006,
	0x8000_001d,
	0x8000_001e,
	0x8000_0026,
];

/// AMX-BF16, AMX-TILE and AMX-INT8.
const AMX_7_0_EDX: u32 = 1 << 22 | 1 << 24 | 1 << 25;
/// AVX-512 features in CPUID leaf 7, subleaf 0.
const AVX512_7_0_EBX: u32 = 1 << 16 | 1 << 17 | 1 << 21 | 1 << 26 | 1 << 27 | 1 << 28 | 1 << 30 | 1 << 31;
const AVX512_7_0_ECX: u32 = 1 << 1 | 1 << 6 | 1 << 11 | 1 << 12 | 1 << 14;
const AVX512_7_0_EDX: u32 = 1 << 2 | 1 << 3 | 1 << 8 | 1 << 23;
/// AMX-FP16.
const HIDDEN_7_1_EAX: u32 = 1 << 21;
/// AMX-COMPLEX, AVX10 and APX_F.
const HIDDEN_7_1_EDX: u32 = 1 << 8 | 1 << 19 | 1 << 21;

/// A CPUID leaf as the guest reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub enum Leaf {
	/// The same registers for every subleaf.
	Flat([u32; 4]),
	/// Registers per subleaf, zero past the last, as an enumeration's terminator.
	Indexed(Vec<[u32; 4]>),
}

/// The guest's CPUID, every leaf it does not list reading zero.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[doc(hidden)]
pub struct Cpuid(pub(crate) std::collections::BTreeMap<u32, Leaf>);

impl Cpuid {
	pub fn get(&self, leaf: u32, sub: u32) -> [u32; 4] {
		match self.0.get(&leaf) {
			Some(Leaf::Flat(regs)) => *regs,
			Some(Leaf::Indexed(subs)) => subs.get(sub as usize).copied().unwrap_or_default(),
			None => [0; 4],
		}
	}

	fn flat(&mut self, leaf: u32) -> &mut [u32; 4] {
		match self.0.get_mut(&leaf) {
			Some(Leaf::Flat(regs)) => regs,
			_ => panic!("CPUID leaf {leaf:#x} is not flat"),
		}
	}
}

/// The simulated caches as `0x4`/`0x8000_001d` describe one: type and level, then the ways, line
/// and sets, unshared and non-inclusive, so a guest's thresholds follow [`sim::Sim`] alone.
fn cache_descriptor(kind: u32, level: u32, size: u32, ways: u32) -> [u32; 4] {
	let sets = size / 64 / ways;
	[kind | level << 5 | 1 << 8, (ways - 1) << 22 | 63, sets - 1, 0]
}

/// CPUID's cache leaves synthesized from the simulated I1 and D1 (32 KiB 8-way) and LL (8 MiB
/// 16-way, presented as an L2 with no L3), with 64-byte lines, the same on every host: leaf `0x2`
/// defers to `0x4`, which Intel's enumeration reads, AMD's `0x8000_001d` repeats it, and the
/// legacy AMD `0x8000_0005` and `0x8000_0006` encode the same sizes.
fn cache_leaves() -> [(u32, Leaf); 5] {
	let ((l1, l1_ways), (ll, ll_ways)) = (sim::L1, sim::LL);
	let enumeration = vec![
		cache_descriptor(1, 1, l1, l1_ways),
		cache_descriptor(2, 1, l1, l1_ways),
		cache_descriptor(3, 2, ll, ll_ways),
	];
	// KiB, ways, lines per tag and line size, for the L1 data (ecx) and instruction (edx) caches.
	let l1_legacy = (l1 >> 10) << 24 | l1_ways << 16 | 1 << 8 | 64;
	// The legacy L2 associativity field encodes 16 ways as 8; an absent L3 (edx) reads zero.
	assert_eq!(ll_ways, 16, "no legacy encoding for the LL's ways");
	let ll_legacy = (ll >> 10) << 16 | 8 << 12 | 1 << 8 | 64;
	[
		// One round of descriptors, whose 0xff says to read leaf 0x4.
		(0x2, Leaf::Flat([0xff01, 0, 0, 0])),
		(0x4, Leaf::Indexed(enumeration.clone())),
		(0x8000_0005, Leaf::Flat([0, 0, l1_legacy, l1_legacy])),
		(0x8000_0006, Leaf::Flat([0, 0, ll_legacy, 0])),
		(0x8000_001d, Leaf::Indexed(enumeration)),
	]
}

/// The host's registers `regs` of CPUID `leaf` and `sub` as the guest reads them, with topology
/// and features pinned according to [`POLICY`].
///
/// This is public so cargo-swole can verify that every hidden bit has a user-facing name.
#[doc(hidden)]
pub fn pin_cpuid(leaf: u32, sub: u32, [mut eax, mut ebx, mut ecx, mut edx]: [u32; 4]) -> [u32; 4] {
	match leaf {
		1 => {
			ebx &= 0x0000_ffff; // APIC ID and maximum addressable logical IDs
			ecx &= !(1 << 30); // RDRAND
		}
		7 if sub == 0 => {
			ebx &= !(1 << 18); // RDSEED
			// SwoleSim's mask trace uses KMOVQ, which requires AVX-512BW on the
			// host. Hide AVX-512F with it when BW is absent so guest code cannot
			// enter a translation path the host cannot execute.
			if ebx & (1 << 16) != 0 && ebx & (1 << 30) == 0 {
				ebx &= !AVX512_7_0_EBX;
				ecx &= !AVX512_7_0_ECX;
				edx &= !AVX512_7_0_EDX;
			}
			edx &= !AMX_7_0_EDX;
		}
		7 if sub == 1 => {
			eax &= !HIDDEN_7_1_EAX;
			edx &= !HIDDEN_7_1_EDX;
		}
		// AMX tile and TMUL parameters, and AVX10's version and vector lengths.
		0x1d | 0x1e | 0x24 => return [0; 4],
		0x8000_0008 => ecx &= !0xf0ff, // core count and APIC ID size
		_ => {}
	}
	[eax, ebx, ecx, edx]
}

fn cpuid() -> Cpuid {
	let read = std::arch::x86_64::__cpuid_count;
	let mut table = Cpuid::default();
	for base in [0, 0x8000_0000u32] {
		let max = read(base, 0).eax.clamp(base, base + 0xff);
		for leaf in (base..=max).filter(|leaf| !CORE_LEAVES.contains(leaf)) {
			let mut subs = Vec::new();
			for sub in 0..64 {
				let r = read(leaf, sub);
				subs.push(pin_cpuid(leaf, sub, [r.eax, r.ebx, r.ecx, r.edx]));
			}
			table.0.insert(leaf, leaf_from(subs));
		}
	}
	for (leaf, regs) in cache_leaves() {
		table.0.insert(leaf, regs);
	}
	// AMD's glibc reads `0x8000_001d` when the topology extensions say it exists.
	let [_, b, c, d] = table.get(0, 0);
	if [b, d, c] == vendor(b"AuthenticAMD") || [b, d, c] == vendor(b"HygonGenuine") {
		let max = &mut table.flat(0x8000_0000)[0];
		*max = (*max).max(0x8000_001d);
		table.flat(0x8000_0001)[2] |= 1 << 22; // TOPOEXT
	}
	table
}

/// A vendor string as leaf 0's ebx, edx and ecx hold it.
fn vendor(vendor: &[u8; 12]) -> [u32; 3] {
	std::array::from_fn(|i| u32::from_le_bytes(vendor[i * 4..i * 4 + 4].try_into().unwrap()))
}

/// A leaf every subleaf reads the same is flat; an enumeration drops its trailing zeros.
fn leaf_from(mut subs: Vec<[u32; 4]>) -> Leaf {
	if subs.iter().all(|r| *r == subs[0]) {
		return Leaf::Flat(subs[0]);
	}
	while subs.last() == Some(&[0; 4]) {
		subs.pop();
	}
	Leaf::Indexed(subs)
}

#[doc(hidden)]
pub fn cpu() -> String {
	cpu_description(&cpuid())
}

fn cpu_description(cpu: &Cpuid) -> String {
	let line =
		|leaf: u32, sub: usize, [a, b, c, d]: [u32; 4]| format!("{leaf:08x}.{sub:x} {a:08x} {b:08x} {c:08x} {d:08x}\n");
	let leaves: String = cpu
		.0
		.iter()
		.flat_map(|(&leaf, regs)| match regs {
			Leaf::Flat(regs) => vec![line(leaf, 0, *regs)],
			Leaf::Indexed(subs) => subs
				.iter()
				.enumerate()
				.map(|(sub, regs)| line(leaf, sub, *regs))
				.collect(),
		})
		.collect();
	format!("{leaves}xcr0: {:016x}\n", xcr0())
}

fn xcr0() -> u64 {
	if std::arch::is_x86_feature_detected!("xsave") {
		// SAFETY: OSXSAVE is set, so user mode can read XCR0.
		unsafe { std::arch::x86_64::_xgetbv(0) }
	} else {
		0
	}
}
