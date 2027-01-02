//! Mutated executables and interpreters: each loads exactly as its headers say, or is refused with
//! nothing of it left mapped.

use super::*;
use crate::fuzzing::{End, Host, Log, Rng, cases, isolated, ledger};

const EHDR: usize = size_of::<libc::Elf64_Ehdr>();
const R: u32 = libc::PF_R;
const RW: u32 = libc::PF_R | libc::PF_W;
const RX: u32 = libc::PF_R | libc::PF_X;

/// One program header's fields, as the loader must read them: type and flags, offset, address,
/// file size, memory size, and alignment.
#[derive(Clone, Copy, Debug)]
struct Header {
	kind: u32,
	flags: u32,
	/// Each field these index, and the alignment.
	words: [u64; 5],
}

const OFFSET: usize = 0;
const VADDR: usize = 1;
const FILESZ: usize = 2;
const MEMSZ: usize = 3;

#[derive(Clone)]
struct Image {
	kind: u16,
	entry: u64,
	headers: Vec<Header>,
	interp: Vec<u8>,
}

/// Where the template's pieces lie in its file, and its length.
const INTERP: u64 = 0x800;
const TEXT: u64 = PAGE;
const DATA: u64 = 2 * PAGE;
const LEN: u64 = DATA + PAGE;

impl Image {
	/// A valid image at `base`: read-only headers, text, and data with a `.bss` past its file page.
	fn new(kind: u16, base: u64, interp: Option<&str>) -> Self {
		let header = |kind, flags, offset, vaddr, filesz, memsz, align| Header {
			kind,
			flags,
			words: [offset, base + vaddr, filesz, memsz, align],
		};
		let interp: Vec<u8> = interp.map_or(Vec::new(), |path| [path.as_bytes(), b"\0"].concat());
		let mut headers = vec![
			header(libc::PT_PHDR, R, EHDR as u64, EHDR as u64, 0, 0, 8),
			header(libc::PT_LOAD, R, 0, 0, TEXT, TEXT, PAGE),
			header(libc::PT_LOAD, RX, TEXT, TEXT, 0x400, 0x400, PAGE),
			header(libc::PT_LOAD, RW, DATA, DATA + PAGE, 0x700, 3 * PAGE, PAGE),
			header(libc::PT_TLS, R, DATA, DATA + PAGE, 0x10, 0x40, 16),
			header(libc::PT_GNU_STACK, RW, 0, 0, 0, 0, 16),
		];
		if !interp.is_empty() {
			let len = interp.len() as u64;
			headers.insert(1, header(libc::PT_INTERP, R, INTERP, INTERP, len, len, 1));
		}
		let table = (headers.len() * PHENT) as u64;
		headers[0].words[FILESZ] = table;
		headers[0].words[MEMSZ] = table;
		Self {
			kind,
			entry: base + TEXT + 0x10,
			headers,
			interp,
		}
	}

	fn bytes(&self) -> Vec<u8> {
		// Every byte says where it is from, so a page mapped from elsewhere shows.
		let mut out: Vec<u8> = (0..LEN).map(|at| (at as u8).wrapping_mul(7) ^ (at >> 8) as u8 | 1).collect();
		out[..EHDR].fill(0);
		out[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
		let mut put = |at: usize, bytes: &[u8]| out[at..at + bytes.len()].copy_from_slice(bytes);
		put(16, &self.kind.to_le_bytes());
		put(18, &MACHINE.to_le_bytes());
		put(20, &1u32.to_le_bytes());
		put(24, &self.entry.to_le_bytes());
		put(32, &(EHDR as u64).to_le_bytes());
		put(52, &(EHDR as u16).to_le_bytes());
		put(54, &(PHENT as u16).to_le_bytes());
		put(56, &(self.headers.len() as u16).to_le_bytes());
		put(INTERP as usize, &self.interp);
		for (index, header) in self.headers.iter().enumerate() {
			let at = EHDR + index * PHENT;
			put(at, &header.kind.to_le_bytes());
			put(at + 4, &header.flags.to_le_bytes());
			let [offset, vaddr, filesz, memsz, align] = header.words;
			for (k, word) in [offset, vaddr, vaddr, filesz, memsz, align].into_iter().enumerate() {
				put(at + 8 + 8 * k, &word.to_le_bytes());
			}
		}
		out
	}
}

/// A number at an edge of something the loader computes with.
fn edge(rng: &mut Rng, near: u64) -> u64 {
	let at = rng.pick(&[
		0,
		1,
		PAGE,
		near,
		LEN,
		1 << 31,
		1 << 32,
		FILES,
		FILES_END,
		STACK_TOP - STACK_SIZE,
		STACK_TOP,
		1 << 47,
		1 << 63,
		u64::MAX,
	]);
	match rng.below(4) {
		0 | 1 => at,
		2 => at.wrapping_add(rng.pick(&[1, 7, PAGE - 1, PAGE, 16 * PAGE])),
		_ => at.wrapping_sub(rng.pick(&[1, 7, PAGE - 1, PAGE, 16 * PAGE])),
	}
}

fn mutate_headers(rng: &mut Rng, image: &mut Image) {
	let at = rng.below(image.headers.len() as u64) as usize;
	match rng.below(8) {
		0..=3 => {
			let field = rng.below(5) as usize;
			let word = &mut image.headers[at].words[field];
			*word = edge(rng, *word);
		}
		4 => image.headers[at].flags = rng.below(8) as u32,
		5 => {
			let header = image.headers[at];
			if header.kind != libc::PT_LOAD || rng.one_in(2) {
				image.headers.push(header);
			} else {
				image.headers.remove(at);
			}
		}
		6 => {
			image.headers[at].kind = rng.pick(&[
				libc::PT_NULL,
				libc::PT_LOAD,
				libc::PT_DYNAMIC,
				libc::PT_INTERP,
				libc::PT_TLS,
				u32::MAX,
			]);
		}
		_ => image.entry = edge(rng, image.entry),
	}
}

fn mutate_bytes(rng: &mut Rng, bytes: &mut Vec<u8>) {
	if bytes.len() < EHDR + 7 * PHENT {
		return;
	}
	match rng.below(8) {
		// Any bit of the headers.
		0..=3 => {
			let at = rng.below((EHDR + 7 * PHENT) as u64) as usize;
			bytes[at] ^= 1 << rng.below(8);
		}
		// The table's offset, or its entry size or count.
		4 => bytes[32..40].copy_from_slice(&edge(rng, EHDR as u64).to_le_bytes()),
		5 => {
			let at = rng.pick(&[52, 54, 56]);
			bytes[at..at + 2].copy_from_slice(&rng.pick(&[0u16, 1, 55, 57, 64, u16::MAX]).to_le_bytes());
		}
		_ => bytes.truncate(rng.below(LEN) as usize),
	}
}

struct Files(std::path::PathBuf);

impl Files {
	fn path(&self, name: &str) -> String {
		self.0.join(name).to_str().unwrap().to_owned()
	}
}

impl Drop for Files {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

/// What `bytes` holds at program header `index`, read independently of the loader.
fn header(bytes: &[u8], index: usize) -> Header {
	let word = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
	let at = word(32) as usize + index * PHENT;
	let kind = word(at);
	Header {
		kind: kind as u32,
		flags: (kind >> 32) as u32,
		words: [8, 16, 32, 40, 48].map(|field| word(at + field)),
	}
}

/// Checks that `mem` holds each segment of `bytes` at `base`.
fn assert_loaded(bytes: &[u8], base: u64, mem: &Mem) {
	let count = u16::from_le_bytes(bytes[56..58].try_into().unwrap());
	for index in 0..usize::from(count) {
		let Header { kind, flags, words } = header(bytes, index);
		if kind != libc::PT_LOAD || flags & libc::PF_R == 0 || words[MEMSZ] == 0 {
			continue;
		}
		let start = base + words[VADDR];
		let file = &bytes[words[OFFSET] as usize..][..words[FILESZ] as usize];
		assert_eq!(mem.read_guest(start, file.len() as u64).unwrap(), file, "segment {index}");
		let zeroed = words[MEMSZ] - words[FILESZ];
		// The whole tail of the last file page, and both ends of the anonymous rest.
		let first = mem.read_guest(start + words[FILESZ], zeroed.min(2 * PAGE)).unwrap();
		assert!(first.iter().all(|&byte| byte == 0), "segment {index} starts its .bss with file bytes");
		if zeroed != 0 {
			assert_eq!(mem.read_guest(start + words[MEMSZ] - 1, 1).unwrap(), [0], "segment {index}");
		}
	}
}

fn launch(program: &str, mem: &mut Mem) -> Result<Loaded, String> {
	let argv = [CString::new("fixture").unwrap()];
	let envp = [CString::new("NAME=value").unwrap()];
	let aux = Auxv {
		hwcap: 0,
		#[cfg(target_arch = "aarch64")]
		hwcap2: 0,
		minsigstksz: 0,
	};
	load(program, &argv, &envp, aux, None, mem)
}

fn case(files: &Files, rng: &mut Rng, log: &mut Log) {
	log.take_stderr();
	// What the log names is replayed from the seed, so each child rewrites the same two paths.
	let (program, interpreter) = (files.path("program"), files.path("interpreter"));
	let kind = rng.pick(&[libc::ET_EXEC, libc::ET_DYN]);
	let base = if kind == libc::ET_EXEC { 0x40_0000 } else { 0 };
	let mut named = Some(interpreter.clone());
	if rng.one_in(4) {
		named = rng.pick(&[
			None,
			Some("relative"),
			Some("/"),
			Some("/dev/null"),
			Some("/nonexistent"),
			Some(program.as_str()),
		]).map(str::to_owned);
	}
	let mut image = Image::new(kind, base, named.as_deref());
	let mut linker = Image::new(libc::ET_DYN, 0, None);
	let mutations = rng.below(4);
	let in_linker = rng.one_in(3);
	let target = if in_linker { &mut linker } else { &mut image };
	let (headers, flips) = (rng.below(mutations + 1), mutations);
	for _ in 0..headers {
		mutate_headers(rng, target);
	}
	if mutations != 0 && !target.interp.is_empty() && rng.one_in(8) {
		// An interior or missing NUL.
		let at = rng.below(target.interp.len() as u64) as usize;
		target.interp[at] ^= rng.pick(&[0xff, b'/', target.interp[at]]);
	}
	let (mut bytes, mut linked) = (image.bytes(), linker.bytes());
	for _ in headers..flips {
		mutate_bytes(rng, if in_linker { &mut linked } else { &mut bytes });
	}
	log.line(format_args!(
		"{mutations} mutations, {} in {image:x?}, interpreter {linker:x?}",
		if in_linker { "interpreter" } else { "program" },
		image = image.headers,
		linker = linker.headers,
	));
	for (path, bytes) in [(&program, &bytes), (&interpreter, &linked)] {
		// A new file each time: ext4 writes one truncated and filled again out to its disk at once.
		let _ = std::fs::remove_file(path);
		std::fs::write(path, bytes).unwrap();
	}

	let before = Host::now();
	let mut mem = Mem::default();
	match launch(&program, &mut mem) {
		Err(err) => {
			log.line(format_args!("refused: {err}"));
			assert!(mutations != 0 || named.as_ref() != Some(&interpreter), "a valid image was refused");
			assert!(mem.maps.is_empty() && mem.brk == 0, "a refused image reached the ledger");
		}
		Ok(loaded) => {
			log.line(format_args!("loaded: {loaded:x?}"));
			assert_eq!(crate::fuzzing::host_maps(), ledger(&mem), "the ledger and the host disagree");
			let kind = u16::from_le_bytes(bytes[16..18].try_into().unwrap());
			assert_loaded(&bytes, if kind == libc::ET_EXEC { 0 } else { FILES }, &mem);
			assert_eq!(loaded.interpreter_path.is_some(), !loaded.interpreter.is_empty());
			if loaded.interpreter_path.as_ref() == Some(&interpreter) {
				assert_loaded(&linked, loaded.interpreter.start, &mem);
			}
			assert!(mem.covers_prot(loaded.entry, loaded.entry + INSTRUCTION, libc::PROT_EXEC));
			for (start, map) in std::mem::take(&mut mem.maps) {
				// SAFETY: the ledger's own ranges, which the host agreed are mapped.
				assert_eq!(unsafe { libc::munmap(start as *mut _, (map.end - start) as usize) }, 0);
			}
		}
	}
	assert_eq!(Host::now(), before, "the loader left something of the image behind");
	let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
	assert!(!maps.contains(files.0.to_str().unwrap()), "{maps}");
}

/// An image linked above the guest's addresses mapped among the host's own on x86-64.
#[test]
fn an_image_outside_the_guest_is_refused() {
	let path = std::env::temp_dir().join(format!("swolesim-loader-high-{}", std::process::id()));
	std::fs::write(&path, Image::new(libc::ET_EXEC, STACK_TOP, None).bytes()).unwrap();
	let mut mem = Mem::default();
	let refusal = launch(path.to_str().unwrap(), &mut mem).unwrap_err();
	std::fs::remove_file(&path).unwrap();
	assert_eq!(refusal, "ELF segment exceeds guest image space");
	assert!(mem.maps.is_empty());
}

#[test]
fn mutated_images_load_faithfully_or_leave_nothing_mapped() {
	isolated(|| {
		let dir = std::env::temp_dir().join(format!("swolesim-loader-fuzz-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let files = Files(std::fs::canonicalize(dir).unwrap());
		let mut refusals = std::collections::BTreeSet::new();
		let mut loaded = 0;
		let whole = cases(
			16,
			|rng, log| case(&files, rng, log),
			|end, text| {
				assert!(matches!(end, End::Finished), "the loader ended its process: {end:?}\n{text}");
				match text.split_once("refused: ") {
					Some((_, why)) => {
						let why = why.trim_end().replace(files.0.to_str().unwrap(), "");
						refusals.insert(why);
					}
					None => loaded += 1,
				}
			},
		);
		if whole {
			assert!(loaded > 100, "only {loaded} images loaded");
			for why in ["not a valid 64-bit ELF", "invalid PT_INTERP", "ET_DYN interpreter", "exceeds guest image space"] {
				assert!(refusals.iter().any(|refusal| refusal.contains(why)), "nothing hit {why:?}: {refusals:#?}");
			}
		}
	});
}
