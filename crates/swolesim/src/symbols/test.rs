//! Mutated symbol tables and line tables: a malformed image is named less, never wrongly, and
//! nothing it says reaches outside the mapping it came from.

use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

use super::*;
use crate::fuzzing::{End, Log, Rng, cases, isolated};
use crate::mem::PAGE;

/// Where the guest maps the image, and where its text lies in the file and is linked.
const AT: u64 = crate::state::FILES + 0x1000_0000;
const TEXT: u64 = PAGE;
const LINKED: u64 = 2 * PAGE;
const PLT: u64 = LINKED + 0xe00;
const FILE: &str = "fuzzed.rs";
const FUNCTIONS: [(&str, u64, u64); 6] = [
	("malloc", 0x10, 0x20),
	("free", 0x40, 0x10),
	("getenv", 0x50, 0x30),
	("setenv", 0x80, 0x40),
	("_ZN4core3ptr4read17h0123456789abcdefE", 0x100, 0x80),
	("gnu_get_libc_version", 0x200, 0x10),
];

struct Section {
	name: &'static str,
	kind: u32,
	vaddr: u64,
	bytes: Vec<u8>,
	link: u32,
	entry: u64,
	/// Where the bytes landed in the file.
	offset: usize,
}

fn uleb(out: &mut Vec<u8>, mut value: u64) {
	loop {
		let byte = (value & 0x7f) as u8;
		value >>= 7;
		out.push(if value == 0 { byte } else { byte | 0x80 });
		if value == 0 {
			return;
		}
	}
}

/// One compile unit over the text, as `.debug_abbrev` and `.debug_info` describe it.
fn unit() -> [Vec<u8>; 2] {
	let mut abbrev = Vec::new();
	// DW_TAG_compile_unit without children: name, stmt_list, low_pc, and high_pc.
	for value in [1, 0x11, 0, 0x03, 0x08, 0x10, 0x17, 0x11, 0x01, 0x12, 0x07, 0, 0, 0] {
		uleb(&mut abbrev, value);
	}
	let mut body = 4u16.to_le_bytes().to_vec();
	body.extend(0u32.to_le_bytes());
	body.push(8);
	uleb(&mut body, 1);
	body.extend(FILE.as_bytes());
	body.push(0);
	body.extend(0u32.to_le_bytes());
	body.extend(LINKED.to_le_bytes());
	body.extend(PAGE.to_le_bytes());
	[abbrev, [(body.len() as u32).to_le_bytes().to_vec(), body].concat()]
}

/// A line table that gives each sixteen bytes of text the next line.
fn lines() -> Vec<u8> {
	let mut header = vec![1, 1, 1, (-5i8) as u8, 14, 13];
	header.extend([0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1]);
	header.push(0);
	header.extend(FILE.as_bytes());
	header.extend([0, 0, 0, 0, 0]);
	// DW_LNE_set_address, then a row each DW_LNS_advance_pc, DW_LNS_advance_line, and DW_LNS_copy.
	let mut program = vec![0, 9, 2];
	program.extend(LINKED.to_le_bytes());
	for _ in 0..PAGE / 16 {
		program.extend([1, 2, 16, 3, 1]);
	}
	program.extend([0, 1, 1]);
	let mut out = 4u16.to_le_bytes().to_vec();
	out.extend((header.len() as u32).to_le_bytes());
	out.extend(header);
	out.extend(program);
	[(out.len() as u32).to_le_bytes().to_vec(), out].concat()
}

/// The image's bytes, and where each section's header and contents lie.
fn image() -> (Vec<u8>, Vec<Section>) {
	let mut names = vec![0u8];
	let mut symbols = vec![0u8; 24];
	for (name, at, size) in FUNCTIONS {
		symbols.extend((names.len() as u32).to_le_bytes());
		// A global function in section 1.
		symbols.extend([0x12, 0, 1, 0]);
		symbols.extend((LINKED + at).to_le_bytes());
		symbols.extend(size.to_le_bytes());
		names.extend(name.as_bytes());
		names.push(0);
	}
	let [abbrev, info] = unit();
	let section = |name, kind, vaddr, bytes, link, entry| Section {
		name,
		kind,
		vaddr,
		bytes,
		link,
		entry,
		offset: 0,
	};
	let mut sections = vec![
		section("", 0, 0, Vec::new(), 0, 0),
		section(".text", 1, LINKED, vec![0xc3; 0xe00], 0, 0),
		section(".plt", 1, PLT, vec![0xc3; 0x40], 0, 16),
		section(".dynsym", 11, 0, symbols.clone(), 4, 24),
		section(".dynstr", 3, 0, names.clone(), 0, 0),
		section(".symtab", 2, 0, symbols, 6, 24),
		section(".strtab", 3, 0, names, 0, 0),
		section(".debug_abbrev", 1, 0, abbrev, 0, 0),
		section(".debug_info", 1, 0, info, 0, 0),
		section(".debug_line", 1, 0, lines(), 0, 0),
		section(".shstrtab", 3, 0, Vec::new(), 0, 0),
	];
	let mut shstrtab = Vec::new();
	let name_offsets: Vec<u32> = sections
		.iter()
		.map(|section| {
			let at = shstrtab.len() as u32;
			shstrtab.extend(section.name.as_bytes());
			shstrtab.push(0);
			at
		})
		.collect();
	sections.last_mut().unwrap().bytes = shstrtab;

	let mut out = vec![0u8; TEXT as usize];
	for section in &mut sections[1..] {
		out.resize(out.len().next_multiple_of(8), 0);
		if section.name == ".plt" {
			out.resize((TEXT + PLT - LINKED) as usize, 0xc3);
		}
		section.offset = out.len();
		out.extend(&section.bytes);
	}
	out.resize(out.len().next_multiple_of(8).max(3 * PAGE as usize), 0);
	let table = out.len() as u64;
	for (section, name) in sections.iter().zip(name_offsets) {
		out.extend(name.to_le_bytes());
		out.extend(section.kind.to_le_bytes());
		let flags = if section.vaddr == 0 { 0u64 } else { 6 };
		for word in [flags, section.vaddr, section.offset as u64, section.bytes.len() as u64] {
			out.extend(word.to_le_bytes());
		}
		out.extend(section.link.to_le_bytes());
		out.extend(1u32.to_le_bytes());
		for word in [8, section.entry] {
			out.extend(word.to_le_bytes());
		}
	}
	let machine = if cfg!(target_arch = "aarch64") { libc::EM_AARCH64 } else { libc::EM_X86_64 };
	let mut put = |at: usize, bytes: &[u8]| out[at..at + bytes.len()].copy_from_slice(bytes);
	put(0, b"\x7fELF\x02\x01\x01");
	put(16, &[libc::ET_DYN.to_le_bytes(), machine.to_le_bytes()].concat());
	put(20, &1u32.to_le_bytes());
	for (at, word) in [(24, LINKED), (32, 64), (40, table)] {
		put(at, &word.to_le_bytes());
	}
	let count = sections.len() as u16;
	put(52, &[64u16, 56, 2, 64, count, count - 1].map(u16::to_le_bytes).concat());
	for (at, flags, offset, vaddr) in [(64, 4u32, 0, 0), (120, 5, TEXT, LINKED)] {
		put(at, &[1, flags].map(u32::to_le_bytes).concat());
		put(at + 8, &[offset, vaddr, vaddr, PAGE, PAGE, PAGE].map(u64::to_le_bytes).concat());
	}
	(out, sections)
}

/// Breaks one thing, returning what.
fn mutate(rng: &mut Rng, bytes: &mut Vec<u8>, sections: &[Section]) -> String {
	let table = bytes.len() - 64 * sections.len();
	let edges = [0, 1, 8, PAGE, LINKED, LINKED + 0x40, bytes.len() as u64, 1 << 31, 1 << 32, 1 << 63, u64::MAX];
	let index = 1 + rng.below(sections.len() as u64 - 1) as usize;
	let section = &sections[index];
	let header = table + 64 * index;
	match rng.below(12) {
		0..=2 => {
			// A section's address, offset, size, or entry size.
			let field = rng.pick(&[16, 24, 32, 56]);
			let value = rng.pick(&edges).wrapping_sub(rng.below(2));
			bytes[header + field..][..8].copy_from_slice(&value.to_le_bytes());
			format!("{} field {field} = {value:#x}", section.name)
		}
		3 => {
			let (field, value) = (rng.pick(&[0, 4, 40, 44]), rng.pick(&[0u32, 1, 2, 3, 6, 11, 99, u32::MAX]));
			bytes[header + field..][..4].copy_from_slice(&value.to_le_bytes());
			format!("{} field {field} = {value:#x}", section.name)
		}
		4..=6 => {
			// A symbol's address or size, in either table, so ranges overlap and wrap.
			let section = &sections[rng.pick(&[3, 5])];
			let symbol = 1 + rng.below(FUNCTIONS.len() as u64) as usize;
			let field = rng.pick(&[8, 16]);
			let value = rng.pick(&edges).wrapping_add(rng.below(3)).wrapping_sub(1);
			bytes[section.offset + 24 * symbol + field..][..8].copy_from_slice(&value.to_le_bytes());
			format!("{} symbol {symbol} field {field} = {value:#x}", section.name)
		}
		7..=9 => {
			// Any byte of a table or its strings, the debug sections' above all.
			let section = &sections[3 + rng.below(8) as usize];
			let at = rng.below(section.bytes.len() as u64) as usize;
			let any = rng.next() as u8;
			let value = rng.pick(&[0, 1, 0x7f, 0x80, 0xff, any]);
			bytes[section.offset + at] = value;
			format!("{} byte {at:#x} = {value:#x}", section.name)
		}
		10 => {
			let at = rng.below(64 + 2 * 56) as usize;
			bytes[at] ^= 1 << rng.below(8);
			format!("header byte {at:#x}")
		}
		_ => {
			let len = rng.below(bytes.len() as u64) as usize;
			bytes.truncate(len);
			format!("truncated to {len:#x}")
		}
	}
}

/// The names a symbol of `bytes` that covers `vaddr` has, by a plain scan of its tables.
fn covering(bytes: &[u8], vaddr: u64) -> Vec<String> {
	let Ok(file) = object::File::parse(bytes) else {
		return Vec::new();
	};
	file.symbols()
		.chain(file.dynamic_symbols())
		.filter(|symbol| symbol.address() <= vaddr && vaddr - symbol.address() < symbol.size())
		.filter_map(|symbol| Some(format!("{:#}", rustc_demangle::demangle(symbol.name().ok()?))))
		.collect()
}

fn case(path: &str, rng: &mut Rng, log: &mut Log) {
	log.take_stderr();
	let (mut bytes, sections) = image();
	let (whole, mutations) = (bytes.len(), rng.below(5));
	for _ in 0..mutations {
		if bytes.len() < whole {
			break;
		}
		let what = mutate(rng, &mut bytes, &sections);
		log.line(format_args!("{what}"));
	}
	std::fs::write(path, &bytes).unwrap();

	let (_code, mut d) = crate::dispatch::test_dbt();
	let pages = [
		AT..AT + PAGE,
		AT + LINKED..AT + LINKED + PAGE,
		// The same file, mapped once more with an offset no segment has.
		AT + 0x10_0000..AT + 0x10_0000 + PAGE,
	];
	let wild = rng.pick(&[PAGE, 2 * PAGE, 1 << 62, (i64::MAX as u64) & !(PAGE - 1)]);
	for (page, offset) in pages.iter().zip([0, TEXT, wild]) {
		let prot = libc::PROT_READ | libc::PROT_EXEC;
		d.mem.insert(page.start, page.end, prot, Some((path.to_owned(), offset)));
		d.note_map(page.start);
	}
	let hooks: Vec<u64> = d.heap.hooks.keys().chain(d.observe.hooks.keys()).copied().collect();
	for at in &hooks {
		assert!(pages.iter().any(|page| page.contains(at)), "a hook at {at:#x}, outside its image");
	}
	let text = pages[1].start;
	// Each function's first and last bytes, and anywhere else.
	let edges = FUNCTIONS.iter().flat_map(|&(_, at, size)| [text + at, text + at + size - 1]);
	let anywhere: Vec<u64> = (0..8).map(|_| text + rng.below(PAGE)).collect();
	let mut named = 0;
	for at in edges.chain(anywhere).chain(pages.iter().map(|page| page.end - 1)) {
		let place = d.syms.place(&d.mem, at);
		let name = d.syms.name(place.function).1.clone();
		assert!(!name.is_empty());
		if let Some(resolved) = d.syms.resolve(&d.mem, at) {
			assert_eq!(resolved, name, "one address has two names");
			let vaddr = d.syms.line(&d.mem, at).0;
			assert!(covering(&bytes, vaddr).contains(&name), "{name} does not cover {vaddr:#x}");
			named += 1;
		} else {
			assert!(name.starts_with("0x"), "{name} names an address no symbol covers");
			assert!(!place.entry);
		}
		d.syms.line(&d.mem, at);
	}
	if named < 2 * FUNCTIONS.len() {
		log.line(format_args!("degraded"));
	}
	if mutations == 0 {
		log.line(format_args!("whole"));
		assert_eq!(hooks.len(), 4 * (1 + usize::from(wild == PAGE)), "{hooks:x?}");
		for (name, at, size) in FUNCTIONS {
			let name = format!("{:#}", rustc_demangle::demangle(name));
			for (at, entry) in [(at, true), (at + size - 1, false)] {
				let place = d.syms.place(&d.mem, text + at);
				assert_eq!(d.syms.name(place.function).1, name);
				assert_eq!((place.entry, place.skip), (entry, false));
				let (vaddr, file, line) = d.syms.line(&d.mem, text + at);
				assert_eq!((vaddr, file.as_str(), line), (LINKED + at, FILE, 1 + at / 16));
			}
		}
		assert!(d.syms.place(&d.mem, text + PLT - LINKED + 8).skip, "the PLT is skipped");
	}
}

#[test]
fn mutated_symbol_tables_never_misname_or_escape() {
	isolated(|| {
		// In memory, since a disk may make each case wait for the last one's image to reach it.
		// SAFETY: a fresh descriptor this process owns.
		let file = unsafe { OwnedFd::from_raw_fd(libc::memfd_create(c"swolesim-symbols-fuzz".as_ptr(), libc::MFD_CLOEXEC)) };
		let name = &format!("/proc/self/fd/{}", file.as_raw_fd());
		let (mut whole_images, mut degraded) = (0, 0);
		let whole = cases(
			8,
			|rng, log| case(name, rng, log),
			|end, text| {
				assert!(matches!(end, End::Finished), "the parser ended its process: {end:?}\n{text}");
				whole_images += usize::from(text.contains("whole"));
				degraded += usize::from(text.contains("degraded"));
			},
		);
		assert!(
			!whole || whole_images > 50 && degraded > 50,
			"{whole_images} images were left whole, and {degraded} lost names"
		);
	});
}

/// A name of no bytes said nothing, where the address at least says where.
#[test]
fn a_symbol_without_a_name_names_nothing() {
	let (mut bytes, sections) = image();
	for table in [3, 5] {
		bytes[sections[table].offset + 24..][..4].fill(0);
	}
	let symbols = read(&bytes).unwrap();
	assert_eq!(symbols.function(LINKED + FUNCTIONS[0].1), None);
	assert!(symbols.function(LINKED + FUNCTIONS[1].1).is_some());
}
