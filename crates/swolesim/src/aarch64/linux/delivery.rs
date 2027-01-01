use crate::aarch64::{self, linux, trampoline};
use std::sync::atomic::AtomicPtr;

// Only the guest holding the dispatcher lock can enter the cache. The signal
// handler recognizes a guest fault by the active code range, never by trusting
// the interrupted register contents as a pointer.
struct Active<'a> {
	block: &'a crate::jit::Block,
	mem: &'a crate::mem::Mem,
	cpu: *mut aarch64::ThreadState,
	fault: Option<Fault>,
	written: bool,
}
static ACTIVE: AtomicPtr<Active<'static>> = AtomicPtr::new(std::ptr::null_mut());

pub(crate) fn execute(
	block: &crate::jit::Block,
	mem: &crate::mem::Mem,
	cpu: &mut aarch64::ThreadState,
) -> (Option<Fault>, bool) {
	let mut active = Active {
		block,
		mem,
		cpu,
		fault: None,
		written: false,
	};
	ACTIVE.store((&raw mut active).cast(), Ordering::Release);
	// SAFETY: this is the entry emitted for this block, with a live aligned
	// guest state and trace. The dispatcher lock excludes cache mutation.
	unsafe { trampoline::run(active.cpu, block.entry) };
	ACTIVE.store(std::ptr::null_mut(), Ordering::Release);
	(active.fault, active.written)
}

extern "C" fn faulted(signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
	// SAFETY: SA_SIGINFO supplies a writable native ucontext and siginfo.
	let (mc, info) = unsafe { (&mut (*context.cast::<libc::ucontext_t>()).uc_mcontext, &*info) };
	let active = ACTIVE.load(Ordering::Acquire);
	// SAFETY: the dispatcher publishes this record only for the synchronous
	// trampoline call. The host handler runs on this thread's alternate stack.
	let Some(active) = (unsafe { active.as_mut() }) else {
		// SAFETY: outside translated code this is a host fault.
		unsafe { reset_host_signal(signal) };
		return;
	};
	let entry = active.block.entry as u64;
	let offset = mc.pc.wrapping_sub(entry);
	if offset >= active.block.bytes as u64 {
		// SAFETY: a fault outside the active translation belongs to the host.
		unsafe { reset_host_signal(signal) };
		return;
	}
	// SAFETY: all synchronous fault signals carry si_addr.
	let addr = unsafe { info.si_addr() } as u64;
	let page = crate::mem::down(addr);
	if signal == libc::SIGSEGV && info.si_code == SEGV_ACCERR && active.mem.code_pages.contains(&page) {
		// SAFETY: the guest may write this page. The dispatcher drops all
		// translations before resuming from the block's next exit.
		if unsafe {
			libc::mprotect(
				page as *mut _,
				crate::mem::PAGE as usize,
				libc::PROT_READ | libc::PROT_WRITE,
			)
		} == 0
		{
			active.written = true;
			return;
		}
	}
	let i = active
		.block
		.points
		.partition_point(|point| point.cache_offset <= offset as usize / 4);
	if i == 0 {
		// SAFETY: no guest instruction has started. Fail as a host fault.
		unsafe { reset_host_signal(signal) };
		return;
	}
	let point = active.block.points[i - 1];
	// SAFETY: the lock owner is suspended inside the trampoline. Stores to
	// these scratch slots precede the displaced instruction.
	let cpu = unsafe { &mut *active.cpu };
	for (slot, reg) in point.undo.regs.iter().enumerate() {
		if let Some(reg) = reg {
			mc.regs[*reg as usize] = cpu.scratch[slot];
		}
	}
	if let Some(reg) = point.undo.swap {
		cpu.guest.x[28] = mc.regs[28];
		mc.regs[reg as usize] = cpu.scratch[2];
	}
	if let Some((a, b)) = point.undo.deferred {
		mc.regs[a as usize] = cpu.deferred[0];
		mc.regs[b as usize] = cpu.deferred[1];
	}
	active.fault = Some(Fault {
		signal: signal as u64,
		code: info.si_code as u64,
		addr,
		rip: point.guest_pc,
		trapno: 0,
		err: 0,
	});
	// Linux restores the complete FPSIMD and flags from this context before
	// the normal trampoline exit saves them. No host signal frame is copied.
	mc.regs[28] = active.cpu as u64;
	mc.pc = trampoline::exit_address() as u64;
}

fn frame(
	d: &mut Dbt,
	s: &mut State,
	signal: i32,
	info: Info,
	pc: u64,
	fault: Option<&Fault>,
	[handler, flags, restorer, mask]: [u64; 4],
) -> u64 {
	let on = on_altstack(s, s.sp());
	let switch = flags & libc::SA_ONSTACK as u64 != 0 && s.altstack[1] & libc::SS_DISABLE as u64 == 0 && !on;
	let top = if switch {
		s.altstack[0].checked_add(s.altstack[2])
	} else {
		Some(s.sp())
	};
	let Some(frame) = top
		.and_then(|v| v.checked_sub(linux::SIGFRAME_SIZE as u64))
		.map(|v| v & !15)
	else {
		die(d, s, libc::SIGSEGV, pc, None)
	};
	let bottom = if switch || on { s.altstack[0] } else { 0 };
	if frame < bottom || d.prepare_output(frame, linux::SIGFRAME_SIZE as u64).is_err() {
		die(d, s, libc::SIGSEGV, pc, Some(frame))
	}
	d.park(s, Some(bottom..=frame));
	linux::write_signal_frame(&mut d.mem, frame, &s.cpu.guest, pc, info.addr).expect("validated signal frame");
	let uc = frame + 128;
	write(frame, signal);
	write(frame + 8, info.code);
	if fault.is_none() {
		write(frame + 16, info.pid as u32);
		write(frame + 20, 1000u32);
	}
	let mut stack = s.altstack;
	if on {
		stack[1] |= libc::SS_ONSTACK as u64;
	}
	write(uc + 16, stack);
	write(uc + 40, info.restore);
	let guest = &mut s.cpu.guest;
	guest.sp = frame;
	guest.x[..3].copy_from_slice(&[signal as u64, frame, uc]);
	guest.x[30] = if flags & SA_RESTORER != 0 {
		restorer
	} else {
		crate::loader::SIGRETURN
	};
	s.sigmask |= mask & !UNBLOCKABLE;
	if flags & libc::SA_NODEFER as u64 == 0 {
		s.sigmask |= bit(signal);
	}
	if flags & libc::SA_RESETHAND as u64 != 0 {
		set(d, signal, [0; 4]);
	}
	if switch && s.altstack[1] & SS_AUTODISARM != 0 {
		s.altstack = [0, libc::SS_DISABLE as u64, 0];
	}
	handler
}

pub fn sigreturn(d: &mut Dbt, s: &mut State) -> u64 {
	d.drain(s);
	let frame = s.sp();
	let Ok(bytes) = d.mem.read_guest(frame, linux::SIGFRAME_SIZE as u64) else {
		die(d, s, libc::SIGSEGV, frame, Some(frame))
	};
	let mut pc = 0;
	if !frame.is_multiple_of(16) || linux::recover_signal_frame(bytes, &mut s.cpu.guest, &mut pc).is_err() {
		die(d, s, libc::SIGSEGV, frame, Some(frame))
	}
	let uc = frame + 128;
	s.sigmask = read::<u64>(uc + 40) & !UNBLOCKABLE;
	s.altstack = read(uc + 16);
	s.altstack[1] &= !(libc::SS_ONSTACK as u64);
	d.unpark(s);
	pc
}
