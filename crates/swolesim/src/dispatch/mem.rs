use super::*;
use super::super::mem as guest_mem;

pub(super) fn mmap(d: &mut Dbt, a: [u64; 6]) -> i64 {
	let [addr, len, prot, flags, fd, off] = a;
	let (prot, flags, fd) = (prot as i32, flags as i32, fd as i32);
	if len == 0 {
		return -(libc::EINVAL as i64);
	}
	if !off.is_multiple_of(guest_mem::PAGE) {
		return -(libc::EINVAL as i64);
	}
	let Some(len) = guest_mem::try_up(len) else {
		return -(libc::ENOMEM as i64);
	};
	if flags & (libc::MAP_FIXED | libc::MAP_FIXED_NOREPLACE) != 0 && !addr.is_multiple_of(guest_mem::PAGE) {
		return -(libc::EINVAL as i64);
	}
	// An io_uring's rings map like anonymous memory: the reactor's memfd, at an address that
	// depends only on the guest's other mappings.
	let ring = (flags & libc::MAP_ANONYMOUS == 0)
		.then(|| reactor::Reactor::region(d, fd, off, len))
		.flatten();
	let off = match ring {
		None => off,
		Some(Ok(offset)) => offset,
		Some(Err(e)) => return e,
	};
	require!(
		d,
		ring.is_none() || flags & libc::MAP_TYPE == libc::MAP_SHARED,
		"unsupported private io_uring mapping"
	);
	let anon = flags & libc::MAP_ANONYMOUS != 0 || ring.is_some();
	// A writable descriptor would let mprotect upgrade a shared mapping later.
	let readonly_shared =
		flags & libc::MAP_TYPE == libc::MAP_SHARED && prot == libc::PROT_READ && !d.written_fds.contains(&fd);
	require!(
		d,
		anon || flags & libc::MAP_TYPE == libc::MAP_PRIVATE || readonly_shared,
		"unsupported shared file mapping"
	);
	if !anon {
		setup_only!(d, "its measured call mapped {}", observe::launch_fd_path(d, fd).display());
	};
	if !anon {
		let path = observe::launch_fd_path(d, fd);
		require!(
			d,
			d.file_fds.contains(&fd),
			"mmap of an unobserved guest descriptor {fd}"
		);
		require!(d, !observe::pseudo(&path), "unpinned guest mmap of {}", path.display());
	}
	if !anon && off.checked_add(len).is_none() {
		return -(libc::EOVERFLOW as i64);
	}
	let fixed = flags & (libc::MAP_FIXED | libc::MAP_FIXED_NOREPLACE) != 0;
	let at = if fixed {
		addr
	} else {
		let (lo, hi) = if flags & libc::MAP_32BIT != 0 {
			(state::MAP32, state::MAP32_END)
		} else if anon {
			(state::ANON, state::ANON_END)
		} else {
			(state::FILES, state::FILES_END)
		};
		match d.mem.gap(lo, hi, len) {
			Some(at) => at,
			None => return -(libc::ENOMEM as i64),
		}
	};
	let mut f = flags & !(libc::MAP_FIXED | libc::MAP_32BIT | libc::MAP_GROWSDOWN);
	let Some(end) = at.checked_add(len) else {
		return -(libc::ENOMEM as i64);
	};
	// Never let a guest MAP_FIXED overwrite simulator mappings. A replacement is safe only when
	// the whole requested range already belongs to the guest.
	let replace = fixed && flags & libc::MAP_FIXED_NOREPLACE == 0 && d.mem.covers(at, end);
	f |= if replace {
		libc::MAP_FIXED
	} else {
		libc::MAP_FIXED_NOREPLACE
	};
	// SAFETY: [at, at + len) is the guest's, free unless the guest asked for MAP_FIXED.
	let got = unsafe { libc::mmap(at as *mut _, len as usize, prot & !libc::PROT_EXEC, f, fd, off as i64) };
	if got == libc::MAP_FAILED {
		return errno();
	}
	assert_eq!(got as u64, at, "mmap landed elsewhere");
	let file = (!anon).then(|| (observe::launch_fd_path(d, fd).to_string_lossy().into_owned(), off));
	d.mem.insert(at, end, prot, file.clone());
	d.drop_translations();
	if let Some((path, off)) = &file {
		if prot & libc::PROT_EXEC != 0 {
			d.observe.library(
				std::path::Path::new(path),
				std::path::Path::new(&format!("/proc/self/fd/{fd}")),
			);
		}
		if let Some(file) = d.syms.note_map(path, at, *off) {
			d.heap.note_map(&file, at);
			d.observe.note_map(&file, at);
		}
	}
	at as i64
}

pub(super) fn mremap(d: &mut Dbt, a: [u64; 6]) -> i64 {
	let [old, old_len, new_len, flags, ..] = a;
	let (Some(old_len), Some(new_len)) = (guest_mem::try_up(old_len), guest_mem::try_up(new_len)) else {
		return -(libc::EINVAL as i64);
	};
	if !old.is_multiple_of(guest_mem::PAGE) || old_len == 0 || new_len == 0 {
		return -(libc::EINVAL as i64);
	}
	let Some(old_end) = old.checked_add(old_len) else {
		return -(libc::EFAULT as i64);
	};
	let Some((start, map)) = d.mem.find(old).map(|(start, map)| (start, map.clone())) else {
		return -(libc::EFAULT as i64);
	};
	if start != old || map.end != old_end {
		if d.mem.covers(old, old_end) {
			d.unsupported(format_args!("mremap of part of or across guest mappings"));
		}
		return -(libc::EFAULT as i64);
	}
	require!(
		d,
		map.prot & libc::PROT_EXEC == 0,
		"mremap of guest code is unsupported"
	);
	require!(
		d,
		flags & !(libc::MREMAP_MAYMOVE as u64) == 0,
		"unsupported mremap flags"
	);
	let grow_in_place = new_len <= old_len
		|| old_end
			.checked_add(new_len - old_len)
			.is_some_and(|new_end| d.mem.gap(old_end, new_end, new_len - old_len).is_some());
	let to = if grow_in_place {
		old
	} else if flags & libc::MREMAP_MAYMOVE as u64 != 0 {
		let (lo, hi) = if map.file.is_none() {
			(state::ANON, state::ANON_END)
		} else {
			(state::FILES, state::FILES_END)
		};
		match d.mem.gap(lo, hi, new_len) {
			Some(at) => at,
			None => return -(libc::ENOMEM as i64),
		}
	} else {
		return -(libc::ENOMEM as i64);
	};
	let r = if to == old {
		raw(libc::SYS_mremap as u64, [old, old_len, new_len, 0, 0, 0])
	} else {
		raw(
			libc::SYS_mremap as u64,
			[
				old,
				old_len,
				new_len,
				(libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED) as u64,
				to,
				0,
			],
		)
	};
	if r < 0 {
		return r;
	}
	d.mem.remove(old, old_end);
	d.mem.insert(to, to + new_len, map.prot, map.file);
	to as i64
}

/// Holes in the guest address space can contain translator mappings. Never
/// pass those to the host, and keep the ledger current even on partial failure.
pub(super) fn unmap_guest(mem: &mut Mem, start: u64, end: u64) -> Result<(), i64> {
	for range in mem.ranges(start, end) {
		let ret = raw(
			libc::SYS_munmap as u64,
			[range.start, range.end - range.start, 0, 0, 0, 0],
		);
		if ret != 0 {
			return Err(ret);
		}
		mem.remove(range.start, range.end);
	}
	Ok(())
}

pub(super) fn brk(d: &mut Dbt, want: u64) -> i64 {
	let m = &mut d.mem;
	if want < m.brk_start {
		return m.brk as i64;
	}
	let old = guest_mem::try_up(m.brk).expect("previously accepted brk");
	let Some(new) = guest_mem::try_up(want) else {
		return m.brk as i64;
	};
	let rw = libc::PROT_READ | libc::PROT_WRITE;
	if new > old {
		if guest_mem::map_new(old, new - old, rw, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).is_err() {
			return m.brk as i64;
		}
		// Coalesce with the heap so far, unless the guest reprotected its top, which keeps its own
		// protection.
		let start = m
			.find(old.saturating_sub(1))
			.filter(|(s, map)| *s >= m.brk_start && map.prot == rw)
			.map_or(old, |(s, _)| s);
		m.insert(start, new, rw, None);
	} else if new < old && unmap_guest(m, new, old).is_err() {
		return m.brk as i64;
	}
	m.brk = want;
	want as i64
}
