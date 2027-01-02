//! Same-ISA AArch64 block entry and typed dispatcher exits.
use super::*;
use crate::aarch64::{self, DispatcherExit as Exit, SystemRegister, linux};
use crate::state::Fault;

/// The blocks a guest thread runs before it lets a waiting one run: as many as x86-64's.
const BLOCKS: u64 = state::TRACE_ENTRIES / aarch64::MAX_ENTRIES as u64 - 1;

impl Dbt {
	pub fn reset_trace(s: &mut State) {
		s.trace.resize(state::TRACE_ENTRIES as usize, 0);
		s.cpu.trace_ptr = s.trace.as_mut_ptr();
		s.cpu.trace_end = s.trace.as_mut_ptr_range().end;
		s.blocks_left = BLOCKS;
	}

	pub fn go(&mut self, s: &mut State, pc: u64) -> Step {
		self.syscall = None;
		self.checking_waits = false;
		s.next = signal::deliver(self, s, pc);
		Step::Resume
	}

	pub(super) fn translate(&mut self, pc: u64) {
		if !self.try_translate(pc) {
			self.flush_code();
			assert!(self.try_translate(pc), "a single block fits in an empty cache");
		}
	}

	/// Translates the block at `pc`, unless the code cache is too full for it.
	fn try_translate(&mut self, pc: u64) -> bool {
		let (_, map) = self.mem.find(pc).expect("validated instruction fetch");
		// Never translate a store together with subsequent writable code
		// it could replace. Only the five register-only request words may
		// straddle that boundary, and they must be recognized atomically.
		let writable = map.prot & libc::PROT_WRITE != 0;
		let mut end = if writable {
			pc + 4
		} else {
			let end = map.end.min(pc + 4 * aarch64::MAX_INSTRS as u64);
			self.mem.reach(pc, end, libc::PROT_READ | libc::PROT_EXEC)
		};
		if end < pc + 20
			&& self.mem.covers_prot(pc, pc + 20, libc::PROT_READ | libc::PROT_EXEC)
			&& aarch64::starts_request(self.mem.read_guest(pc, 20).unwrap())
		{
			end = pc + 20;
		}
		let bytes = self.mem.read_guest(pc, end - pc).expect("checked code mapping");
		let start = self.jit.infos.len();
		let name = self.syms.resolve(&self.mem, pc).unwrap_or_else(|| self.exe.clone());
		if !self
			.jit
			.translate(pc, bytes, &name)
			.unwrap_or_else(|err| self.refuse_at(pc, &err, crate::ISA))
		{
			return false;
		}
		self.mem.protect_code(pc, end);
		for info in &self.jit.infos[start..] {
			self.sim.places.push(self.syms.place(&self.mem, info.addr));
		}
		true
	}

	/// Every block passes here, so only one not yet translated asks the host about its file.
	fn executable(&self, pc: u64) -> bool {
		self.jit.blocks.contains_key(&pc)
			|| self
				.mem
				.covers_prot(pc, pc.saturating_add(4), libc::PROT_EXEC | libc::PROT_READ)
	}

	pub(crate) fn execute(&mut self, s: &mut State) -> Step {
		let pc = s.next;
		if pc & 3 != 0 || !self.executable(pc) {
			let (signal, code) = if pc & 3 != 0 { (libc::SIGBUS, 1) } else { self.mem.fetch_fault(pc) };
			let fault = Fault {
				signal: signal as u64,
				addr: pc,
				rip: pc,
				code,
				trapno: 0,
				err: 0,
			};
			let handler = signal::fault(self, s, &fault);
			return self.go(s, handler);
		}
		// Before a hook, which neither a full trace nor another thread's turn may re-enter.
		// The block budget bounds a turn even where hooks keep draining the trace.
		if s.blocks_left == 0 || s.cpu.trace_end as usize - (s.cpu.trace_ptr as usize) < aarch64::MAX_ENTRIES * 8 {
			self.drain(s);
			Self::reset_trace(s);
			self.stats.flushes += 1;
			if thread::contended() {
				return Step::Unlocked(Blocked::Yield { key: pc });
			}
		}
		s.blocks_left -= 1;
		if let Some(&f) = self.heap.hooks.get(&pc) {
			heap_entry(self, s, pc, f);
		} else if let Some(&call) = self.observe.hooks.get(&pc)
			&& let Some(ret) = environment(self, s, pc, call)
		{
			transfer(self, s, ret);
			return self.go(s, ret);
		}
		if !self.jit.blocks.contains_key(&pc) {
			self.translate(pc);
		}
		let block = &self.jit.blocks[&pc];
		if let Some((base, alignment)) = block.atomic {
			let addr = s.cpu.guest.x.get(base).copied().unwrap_or_else(|| s.sp());
			// Hosts differ on unaligned atomics (FEAT_LSE2). Natural alignment
			// also keeps the entire access in the mapping we check below.
			if !addr.is_multiple_of(u64::from(alignment)) {
				self.refuse_at(pc, "unaligned LSE atomic", crate::NATIVE);
			}
			// Linux ignores the top byte on user data accesses. A tag must
			// not let an alias of shared memory evade the mapping check.
			if self
				.mem
				.find(addr & 0x00ff_ffff_ffff_ffff)
				.is_some_and(|(_, map)| map.flags.contains(crate::mem::VmaFlags::SHARED))
			{
				self.refuse_at(pc, "atomic access to shared memory", crate::NATIVE);
			}
		}
		let start = s.cpu.trace_ptr;
		let (fault, written) = signal::execute(block, &self.mem, &mut s.cpu);
		let site = block.exits.iter().find(|exit| exit.id == s.cpu.exit_id).cloned();
		if written {
			self.code_written(None);
			self.drop_translations();
		}
		if let Some(fault) = fault {
			// Replay completed instructions, excluding the speculative
			// address recorded immediately before the faulting access.
			let offset = (start as usize - s.trace.as_ptr() as usize) / 8;
			let end = (s.cpu.trace_ptr as usize - s.trace.as_ptr() as usize) / 8;
			let n = self
				.jit
				.fault_prefix(&mut s.trace[offset..end], fault.rip, &mut self.sim.places)
				.unwrap_or_else(|| self.refuse_at(fault.rip, "incomplete AArch64 fault trace", crate::NATIVE));
			s.cpu.trace_ptr = start.wrapping_add(n);
			let handler = signal::fault(self, s, &fault);
			return self.go(s, handler);
		}
		let exit = site.expect("translation returned without an exit site");
		self.stats.special += 1;
		let next = exit.next_pc;
		let target = match exit.kind {
			Exit::Svc { immediate: 0 } => return service(self, s, next),
			Exit::Svc { .. } => self.refuse_at(exit.guest_pc, "unsupported AArch64 SVC immediate", crate::NATIVE),
			Exit::System {
				write,
				register,
				operand,
			} => {
				self.system(s, exit.guest_pc, write, register, operand as usize);
				next
			}
			Exit::ClientRequest => {
				request(self, s, next, s.cpu.guest.x[4]);
				next
			}
			Exit::Break { .. } | Exit::Undefined => {
				let (signal, code) = if exit.kind == Exit::Undefined {
					(libc::SIGILL, 1)
				} else {
					(libc::SIGTRAP, libc::TRAP_BRKPT)
				};
				let fault = Fault {
					signal: signal as u64,
					code: code as u64,
					rip: exit.guest_pc,
					addr: exit.guest_pc,
					trapno: 0,
					err: 0,
				};
				signal::fault(self, s, &fault)
			}
			Exit::Branch { target, .. } => {
				transfer(self, s, target);
				target
			}
			Exit::Indirect {
				register,
				return_address,
				..
			} => {
				let target = s.cpu.guest.x.get(register as usize).copied().unwrap_or(0);
				if let Some(link) = return_address {
					s.cpu.guest.x[30] = link;
				}
				self.jump(s);
				transfer(self, s, target);
				target
			}
			Exit::Conditional {
				taken_target,
				fallthrough,
				..
			}
			| Exit::Compare {
				taken_target,
				fallthrough,
				..
			}
			| Exit::Test {
				taken_target,
				fallthrough,
				..
			} => {
				// The emitter evaluated the predicate against the guest flags
				// and registers. Its last trace entry is that exact decision.
				let n = (s.cpu.trace_ptr as usize - s.trace.as_ptr() as usize) / 8;
				if s.trace[n - 1] != 0 { taken_target } else { fallthrough }
			}
			Exit::Flush { resume } => {
				self.stats.flushes += 1;
				self.drain(s);
				resume
			}
			Exit::Fallthrough { target } => target,
		};
		self.go(s, target)
	}

	fn system(&mut self, s: &mut State, pc: u64, write: bool, reg: SystemRegister, operand: usize) {
		use SystemRegister::*;
		let guest = &mut s.cpu.guest;
		if write {
			let value = guest.x.get(operand).copied().unwrap_or(0);
			match reg {
				TpidrEl0 => guest.tpidr_el0 = value,
				Fpcr => guest.fpcr = value as u32,
				Fpsr => guest.fpsr = value as u32,
				Nzcv => guest.nzcv = value as u32 & 0xf000_0000,
				_ => self.refuse_at(pc, "unsupported AArch64 system register write", crate::NATIVE),
			}
		} else {
			let value = linux::read_system_register(guest, reg, self.clock, &mut self.rng)
				.unwrap_or_else(|message| self.refuse_at(pc, &message, crate::NATIVE));
			if reg == CntvctEl0 {
				self.clock = self.clock.saturating_add(1000);
			}
			if matches!(reg, Rndr | Rndrrs) {
				guest.nzcv = 0;
			}
			if operand != 31 {
				guest.x[operand] = value;
			}
		}
	}
}

/// Runs the calling host thread's guest thread from `at` until it ends. The state stays a pointer,
/// as x86-64's does: other threads signal it while this one waits without the lock.
pub(crate) fn run(at: *mut State) {
	loop {
		let step = {
			// SAFETY: the caller's state outlives this loop, and the lock is held.
			let s = unsafe { &mut *at };
			// SAFETY: only the thread holding the dispatcher lock can execute a block.
			unsafe { &mut *s.dbt }.execute(s)
		};
		if complete(at, step) {
			return;
		}
	}
}
