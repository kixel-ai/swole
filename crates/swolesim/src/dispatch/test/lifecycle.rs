//! A hook lives exactly as long as the mapping holding its code, whatever the ELF's type, and a
//! function is named by the image mapped where it runs.

use super::*;

const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const PAGE: u64 = mem::PAGE;
/// The file's text follows its header page, and links a page further on than it lies, as lld lays
/// one out, so an address and a file offset never pass for each other.
const TEXT: u64 = PAGE;
const LINKED: u64 = 2 * PAGE;
const R: i32 = libc::PROT_READ;
const RX: i32 = libc::PROT_READ | libc::PROT_EXEC;

/// A libc of two loaded pages linked at `base`, exporting each function at its offset in the text.
fn elf(kind: u16, base: u64, functions: &[(&str, u64)]) -> Vec<u8> {
	let mut names = b"\0.dynsym\0.dynstr\0.text\0".to_vec();
	let mut symbols = vec![0u8; 24];
	for (name, at) in functions.iter().chain(&[("gnu_get_libc_version", 0xff0)]) {
		symbols.extend((names.len() as u32).to_le_bytes());
		// A global function in section 3.
		symbols.extend([0x12, 0, 3, 0]);
		symbols.extend((base + LINKED + at).to_le_bytes());
		symbols.extend(16u64.to_le_bytes());
		names.extend(name.as_bytes());
		names.push(0);
	}
	let dynsym = 2 * PAGE;
	let dynstr = dynsym + symbols.len() as u64;
	let sections = (dynstr + names.len() as u64).next_multiple_of(8);
	let words = |out: &mut Vec<u8>, words: &[u64]| out.extend(words.iter().flat_map(|word| word.to_le_bytes()));
	let halves = |out: &mut Vec<u8>, halves: &[u16]| out.extend(halves.iter().flat_map(|half| half.to_le_bytes()));
	let mut out = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0".to_vec();
	halves(&mut out, &[kind, libc::EM_X86_64, 1, 0]);
	words(&mut out, &[base + LINKED, 64, sections]);
	halves(&mut out, &[0, 0, 64, 56, 2, 64, 4, 2]);
	for (flags, offset, vaddr) in [(4u64, 0, base), (5, TEXT, base + LINKED)] {
		words(&mut out, &[1 | flags << 32, offset, vaddr, vaddr, PAGE, PAGE, PAGE]);
	}
	out.resize(dynsym as usize, 0xc3);
	out.extend(&symbols);
	out.extend(&names);
	out.resize(sections as usize, 0);
	for [name, kind, flags, vaddr, offset, size, link, entry] in [
		[0; 8],
		[1, 11, 2, 0, dynsym, symbols.len() as u64, 2, 24],
		[9, 3, 2, 0, dynstr, names.len() as u64, 0, 0],
		[17, 1, 6, base + LINKED, TEXT, PAGE, 0, 0],
	] {
		words(
			&mut out,
			&[name | kind << 32, flags, vaddr, offset, size, link | 1 << 32, 8, entry],
		);
	}
	out
}

struct Files(std::path::PathBuf);

impl Files {
	fn new(name: &str) -> Self {
		let dir = std::env::temp_dir().join(format!("swolesim-lifecycle-{name}-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		Self(std::fs::canonicalize(dir).unwrap())
	}

	fn write(&self, name: &str, bytes: &[u8]) -> String {
		let path = self.0.join(name);
		std::fs::write(&path, bytes).unwrap();
		path.to_str().unwrap().to_owned()
	}
}

impl Drop for Files {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

/// Every hooked address, the allocator's and the environment's.
fn hooks(d: &Dbt) -> BTreeMap<u64, String> {
	let heap = d.heap.hooks.iter().map(|(&at, f)| (at, format!("{f:?}")));
	heap.chain(d.observe.hooks.iter().map(|(&at, f)| (at, format!("{f:?}"))))
		.collect()
}

fn expected(hooks: &[(u64, &str)]) -> BTreeMap<u64, String> {
	hooks.iter().map(|&(at, name)| (at, name.to_owned())).collect()
}

fn named(d: &mut Dbt, at: u64) -> String {
	let place = d.syms.place(&d.mem, at);
	d.syms.name(place.function).1.clone()
}

/// A guest's file mapping at `at`, through the real syscalls, settled as the dispatcher would.
fn guest(d: &mut Dbt, s: &mut State, nr: i64, args: [u64; 6]) -> i64 {
	let ret = call(d, s, nr, args);
	d.drop_translations();
	ret
}

fn map(d: &mut Dbt, s: &mut State, path: &str, at: u64, len: u64, prot: i32, offset: u64) {
	let fd = d.fds.vacant(0, 1024).unwrap();
	let object = fds::Object::File {
		read: true,
		write: false,
	};
	d.install(fd, std::fs::File::open(path).unwrap().into(), object, false);
	let flags = (libc::MAP_PRIVATE | libc::MAP_FIXED) as u64;
	// Executable mappings hash a library's identity, which the fixture has no build ID for.
	let args = [at, len, (prot & !libc::PROT_EXEC) as u64, flags, fd as u64, offset];
	assert_eq!(guest(d, s, libc::SYS_mmap, args), at as i64);
	if prot & libc::PROT_EXEC != 0 {
		d.mem.protect(at, at + len, prot);
		d.drop_translations();
	}
	d.close(fd);
}

#[test]
fn hooks_follow_an_image_through_mapping_reprotection_and_reuse() {
	let files = Files::new("reuse");
	let first = files.write("first.so", &elf(ET_DYN, 0, &[("malloc", 0x10), ("getenv", 0x20)]));
	let second = files.write("second.so", &elf(ET_DYN, 0, &[("free", 0x10), ("setenv", 0x30)]));
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns the thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let at = state::FILES + 0x1000_0000;
	let text = at + LINKED;

	// A reader maps the whole file, never executing it, then lets it go.
	map(&mut d, s, &first, at, 2 * PAGE, R, 0);
	assert_eq!(
		hooks(&d),
		expected(&[(at + TEXT + 0x10, "Malloc"), (at + TEXT + 0x20, "Getenv")])
	);
	assert_eq!(guest(&mut d, s, libc::SYS_munmap, [at, 2 * PAGE, 0, 0, 0, 0]), 0);
	assert_eq!(hooks(&d), expected(&[]));

	// The dynamic loader reserves the image's whole span, then maps its text over that.
	map(&mut d, s, &second, at, 3 * PAGE, R, 0);
	map(&mut d, s, &second, text, PAGE, RX, TEXT);
	let loaded = expected(&[(text + 0x10, "Free"), (text + 0x30, "Change")]);
	let mut live = hooks(&d);
	live.retain(|&address, _| address >= text);
	assert_eq!(live, loaded);
	assert_eq!(guest(&mut d, s, libc::SYS_munmap, [at + PAGE, PAGE, 0, 0, 0, 0]), 0);
	assert_eq!(hooks(&d), loaded, "only the unmapped page's hooks go");
	assert_eq!(named(&mut d, text + 0x10), "free");

	// A backtrace maps the running image again, which moves neither its names nor its hooks.
	let copy = at + 0x10_0000;
	map(&mut d, s, &second, copy, 2 * PAGE, R, 0);
	assert_eq!(named(&mut d, text + 0x30), "setenv");
	assert_eq!(guest(&mut d, s, libc::SYS_munmap, [copy, 2 * PAGE, 0, 0, 0, 0]), 0);
	assert_eq!(hooks(&d), loaded);

	// Relocating the text reprotects it, which keeps its hooks, unlike unmapping it.
	for prot in [R | libc::PROT_WRITE, RX] {
		d.mem.protect(text, text + PAGE, prot);
		d.drop_translations();
		assert_eq!(hooks(&d), loaded, "after protection {prot}");
	}
	d.code_for(s, text + 0x10);
	assert!(
		d.jit.exits.iter().any(|exit| matches!(
			exit,
			Exit::Special {
				kind: Special::Heap(super::super::super::heap::Fn::Free),
				..
			}
		)),
		"the reprotected entry point still exits to its hook"
	);

	// Another image takes the same addresses: its own hooks and names, and none of the last one's.
	assert_eq!(guest(&mut d, s, libc::SYS_munmap, [at, 3 * PAGE, 0, 0, 0, 0]), 0);
	assert_eq!(hooks(&d), expected(&[]));
	map(&mut d, s, &first, text, PAGE, RX, TEXT);
	assert_eq!(hooks(&d), expected(&[(text + 0x10, "Malloc"), (text + 0x20, "Getenv")]));
	assert_eq!(named(&mut d, text + 0x10), "malloc");
	// The same image reloads elsewhere, and is named there.
	assert_eq!(guest(&mut d, s, libc::SYS_munmap, [text, PAGE, 0, 0, 0, 0]), 0);
	map(&mut d, s, &first, copy, PAGE, RX, TEXT);
	assert_eq!(hooks(&d), expected(&[(copy + 0x10, "Malloc"), (copy + 0x20, "Getenv")]));
	assert_eq!(named(&mut d, copy + 0x20), "getenv");
	assert_eq!(guest(&mut d, s, libc::SYS_munmap, [copy, PAGE, 0, 0, 0, 0]), 0);

	// A moved mapping takes its hooks along, and anonymous memory over one evicts them.
	map(&mut d, s, &first, at, PAGE, R, TEXT);
	let moved = (libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED) as u64;
	assert_eq!(
		guest(&mut d, s, libc::SYS_mremap, [at, PAGE, PAGE, moved, copy, 0]),
		copy as i64
	);
	assert_eq!(hooks(&d), expected(&[(copy + 0x10, "Malloc"), (copy + 0x20, "Getenv")]));
	let anonymous = (libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED) as u64;
	let args = [copy, PAGE, R as u64, anonymous, u64::MAX, 0];
	assert_eq!(guest(&mut d, s, libc::SYS_mmap, args), copy as i64);
	assert_eq!(hooks(&d), expected(&[]));
	assert_eq!(guest(&mut d, s, libc::SYS_munmap, [copy, PAGE, 0, 0, 0, 0]), 0);
}

#[test]
fn a_fixed_address_executable_is_hooked_and_named_where_it_links() {
	let files = Files::new("exec");
	let base = 0x40_0000;
	let path = files.write("program", &elf(ET_EXEC, base, &[("malloc", 0x10), ("getenv", 0x20)]));
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	// As the loader records the segments it mapped.
	for (start, prot, offset) in [(base, R, 0), (base + LINKED, RX, TEXT)] {
		d.mem.insert(start, start + PAGE, prot, Some((path.clone(), offset)));
		d.note_map(start);
	}
	let text = base + LINKED;
	assert_eq!(hooks(&d), expected(&[(text + 0x10, "Malloc"), (text + 0x20, "Getenv")]));
	assert_eq!(named(&mut d, text + 0x18), "malloc");
	assert!(d.syms.place(&d.mem, text + 0x10).entry);
	assert_eq!(d.syms.resolve(&d.mem, text + 0x20).as_deref(), Some("getenv"));
	assert_eq!(d.syms.line(&d.mem, text + 0x20).0, text + 0x20);
}

/// A plugin read, then replaced on disk, is hooked and named by what it was replaced with.
#[test]
fn a_replaced_file_brings_its_own_hooks_and_names() {
	let files = Files::new("replaced");
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let (at, copy) = (0x7000_0000, 0x7100_0000);
	let load = |d: &mut Dbt, at: u64, name: &str| {
		let next = files.write("next", &elf(ET_DYN, 0, &[(name, 0x10)]));
		let path = files.0.join("plugin.so");
		std::fs::rename(next, &path).unwrap();
		let file = Some((path.to_str().unwrap().to_owned(), TEXT));
		d.mem.insert(at, at + PAGE, RX, file);
		d.drop_translations();
		d.note_map(at);
	};
	load(&mut d, at, "malloc");
	assert_eq!(named(&mut d, at + 0x10), "malloc");
	d.mem.remove(at, at + PAGE);
	d.drop_translations();
	load(&mut d, at, "free");
	assert_eq!(hooks(&d), expected(&[(at + 0x10, "Free")]));
	assert_eq!(named(&mut d, at + 0x10), "free");
	// The first image's code still runs, and its file no longer says what that is.
	let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load(&mut d, copy, "calloc")));
	let message = refused.unwrap_err();
	let message = message.downcast_ref::<String>().unwrap();
	assert!(
		message.contains("plugin.so changed while its code is mapped"),
		"{message}"
	);
}

/// After any sequence of mapping operations, the hooks are exactly those of the live mappings.
#[test]
fn hooks_always_equal_those_of_the_live_mappings() {
	let files = Files::new("random");
	let images = [
		files.write("a.so", &elf(ET_DYN, 0, &[("malloc", 0x10), ("getenv", 0x20)])),
		files.write(
			"b.so",
			&elf(ET_DYN, 0, &[("free", 0x10), ("calloc", 0x800), ("setenv", 0x30)]),
		),
		files.write("c", &elf(ET_EXEC, 0x40_0000, &[("realloc", 0x40), ("putenv", 0x20)])),
	];
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut seed = 0x5eed_u64;
	let mut random = |below: u64| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed % below
	};
	let base = 0x7000_0000;
	let mut seen = 0;
	for step in 0..5000 {
		let start = base + random(12) * PAGE;
		let end = start + (1 + random(4)) * PAGE;
		match random(5) {
			0 | 1 => {
				let image = images[random(3) as usize].clone();
				let prot = if random(2) == 0 { R } else { RX };
				d.mem.insert(start, end, prot, Some((image, random(2) * PAGE)));
				d.drop_translations();
				d.note_map(start);
			}
			2 => d.mem.insert(start, end, R, None),
			3 => d.mem.remove(start, end),
			_ => d.mem.protect(start, end, if random(2) == 0 { R } else { RX }),
		}
		d.drop_translations();
		let live = hooks(&d);
		seen = seen.max(live.len());
		// Hook the same address space afresh.
		d.heap.hooks.clear();
		d.observe.hooks.clear();
		for start in d.mem.maps.keys().copied().collect::<Vec<_>>() {
			d.note_map(start);
		}
		assert_eq!(live, hooks(&d), "step {step}");
	}
	assert!(seen > 4, "the walk never held several images at once");
}
