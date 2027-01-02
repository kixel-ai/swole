//! PC-indexed translations. Only code and exit sites expire on invalidation.
//! Trace records, accumulated costs and call stacks retain their original IDs.
use std::collections::HashMap;

use crate::aarch64::{self, CodeCache, ExitSite, Point};
use crate::trace::{BlockInfo, Event, Flow, Kind};

pub struct Block {
	/// Base register and required alignment of a block-entry atomic access.
	pub atomic: Option<(usize, u8)>,
	pub entry: *const u8,
	pub bytes: usize,
	pub exits: Vec<ExitSite>,
	pub points: Vec<Point>,
}

pub struct Jit {
	cache: CodeCache,
	/// The guest CPU's `AT_HWCAP`, whose features alone its code may use.
	hwcap: u64,
	prefixes: HashMap<(u32, u64), u32>,
	pub blocks: HashMap<u64, Block>,
	pub infos: Vec<BlockInfo>,
	pub events: Vec<Event>,
	pub translated: u64,
}

impl Jit {
	pub fn new(hwcap: u64, capacity: usize) -> Result<Self, String> {
		Ok(Self {
			hwcap,
			cache: CodeCache::new(capacity)?,
			blocks: HashMap::new(),
			prefixes: HashMap::new(),
			infos: Vec::new(),
			events: Vec::new(),
			translated: 0,
		})
	}
	pub fn flush(&mut self) {
		self.blocks.clear();
		self.prefixes.clear();
		self.cache.clear();
	}
	/// Reuse the ordinary trace decoder and symbol attribution for every
	/// completed block, with a shorter final block at a synchronous fault.
	pub fn fault_prefix(&mut self, trace: &mut [u64], pc: u64, places: &mut Vec<crate::Place>) -> Option<usize> {
		let mut at = 0;
		while at < trace.len() {
			let marker = u32::try_from(trace[at]).ok()?;
			let id = self.events.get(marker as usize)?.block;
			let info = &self.infos[id as usize];
			let first = marker as usize + 1;
			let events = &self.events[first..first + info.events as usize];
			let Some(n) = info.pcs.iter().position(|&p| p == pc) else {
				at += 1 + events.iter().map(|e| e.kind.entries()).sum::<usize>();
				continue;
			};
			if n == 0 {
				return Some(at);
			}
			let keep = events.partition_point(|e| usize::from(e.instr) < n);
			let end = at + 1 + events[..keep].iter().map(|e| e.kind.entries()).sum::<usize>();
			if end > trace.len() {
				return None;
			}
			let prefix = if let Some(&marker) = self.prefixes.get(&(id, pc)) {
				marker
			} else {
				let mut prefix = info.clone();
				prefix.pcs.truncate(n);
				prefix.last = prefix.pcs[n - 1];
				prefix.lines.retain(|&(i, _)| usize::from(i) < n);
				prefix.instrs = n as u32;
				prefix.flow = Flow::Other;
				prefix.events = keep as u32;
				prefix.reads = events[..keep]
					.iter()
					.filter(|e| matches!(e.kind, Kind::Read(_)))
					.count() as u32;
				prefix.writes = events[..keep]
					.iter()
					.filter(|e| matches!(e.kind, Kind::Write(_)))
					.count() as u32;
				prefix.conds = 0;
				prefix.indirects = 0;
				prefix.first_event = self.events.len().try_into().expect("too many events");
				let block = self.infos.len().try_into().expect("too many blocks");
				for i in marker as usize..first + keep {
					self.events.push(Event {
						block,
						..self.events[i]
					});
				}
				let marker = prefix.first_event;
				self.infos.push(prefix);
				places.push(places[id as usize]);
				self.prefixes.insert((id, pc), marker);
				marker
			};
			trace[at] = u64::from(prefix);
			return Some(end);
		}
		None
	}

	/// Translates the block at `pc`, or returns false, leaving everything as it was, if the cache is
	/// too full for it. A translation is made for its address, so a flush needs another.
	pub fn translate(&mut self, pc: u64, bytes: &[u8], name: &str) -> Result<bool, String> {
		let t = aarch64::translate_block(bytes, pc, self.next_address(), name).map_err(|e| e.to_string())?;
		for i in &t.instructions {
			aarch64::linux::baseline::check(i, self.hwcap)
				.map_err(|refusal| format!("instruction {:#010x} at {:#x} {refusal}", i.word, i.pc))?;
		}
		if !self.cache.fits(t.code.len() * 4) {
			return Ok(false);
		}
		self.install(t)?;
		Ok(true)
	}

	pub fn next_address(&self) -> u64 {
		self.cache.base() + self.cache.cursor() as u64
	}

	pub fn install(&mut self, mut t: aarch64::Translation) -> Result<(), String> {
		let pc = t.guest_pc;
		t.rebase_metadata(
			self.infos.len().try_into().expect("too many blocks"),
			self.events.len().try_into().expect("too many events"),
		);
		let entry = t.emit(&mut self.cache)?;
		self.translated += t.blocks.len() as u64;
		self.infos.extend(t.blocks);
		self.events.extend(t.events);
		self.blocks.insert(
			pc,
			Block {
				atomic: {
					let first = &t.instructions[0];
					let base = ((first.word >> 5) & 31) as usize;
					match first.kind {
						aarch64::InstructionKind::Exclusive { load: true, .. } => Some((base, 1)),
						aarch64::InstructionKind::LseAtomic { .. } => Some((base, first.memory_size)),
						_ => None,
					}
				},
				entry,
				bytes: t.code.len() * 4,
				exits: t.exits,
				points: t.points,
			},
		);
		Ok(())
	}
}
