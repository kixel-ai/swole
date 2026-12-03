//! Normalizes the Linux metadata ABI for the preload and the runner's cache replay.

use core::ffi::c_void;
use core::ops::Range;

/// Copies only defined fields. Glibc can leave padding in the caller's buffer uninitialized.
unsafe fn copy(out: &mut [u8], raw: *const c_void, field: Range<usize>) {
	if let Some(bytes) = out.get_mut(field.clone()) {
		// SAFETY: the caller supplied the ABI buffer, and this range names initialized fields.
		unsafe { core::ptr::copy_nonoverlapping(raw.cast::<u8>().add(field.start), bytes.as_mut_ptr(), bytes.len()) };
	}
}

const TYPE_MASK: u16 = 0xf000;

fn stable_kind(mode: u16) -> bool {
	matches!(mode & TYPE_MASK, 0x2000 | 0x4000 | 0x6000) // character device, directory, block device
}

/// Selected non-atime fields in the x86-64 glibc `stat` and `stat64` layout.
///
/// SAFETY: `raw` names the output of a successful legacy stat call.
pub unsafe fn legacy(raw: *const c_void) -> [u8; 120] {
	let mut out = [0; 120];
	// SAFETY: device, inode, mode, uid, gid, and rdev are initialized on success.
	unsafe {
		copy(&mut out, raw, 0..16);
		copy(&mut out, raw, 24..36);
		copy(&mut out, raw, 40..48);
	}
	// SAFETY: mode is at offset 24 in glibc's x86-64 stat and stat64.
	let mode = unsafe { raw.cast::<u8>().add(24).cast::<u16>().read_unaligned() };
	if !stable_kind(mode) {
		// SAFETY: link count, size, block size/count, mtime and ctime are initialized.
		unsafe {
			copy(&mut out, raw, 16..24);
			copy(&mut out, raw, 48..72);
			copy(&mut out, raw, 88..120);
		}
	}
	out
}

/// Selected non-atime fields in Linux `statx`, with their availability in `stx_mask`.
///
/// SAFETY: `raw` names the output of a successful statx call.
pub unsafe fn extended(raw: *const c_void, requested: u32) -> Option<[u8; 188]> {
	const KNOWN: u32 = 0x3ffff; // through STATX_DIO_READ_ALIGN
	const ATIME: u32 = 0x20;
	const IDENTITY: u32 = 0x11b; // TYPE, MODE, UID, GID, INO
	// SAFETY: stx_mask and stx_mode are initialized on success, including for a partial result.
	let returned = unsafe { raw.cast::<u32>().read_unaligned() };
	let mode = unsafe { raw.cast::<u8>().add(28).cast::<u16>().read_unaligned() };
	if (returned | requested) & !KNOWN != 0 {
		return None;
	}
	let selected = if stable_kind(mode) { requested | IDENTITY } else { KNOWN } & !ATIME;
	let mut out = [0; 188];
	// SAFETY: block size, attributes and their mask, and device numbers are always returned.
	unsafe {
		copy(&mut out, raw, 4..16);
		copy(&mut out, raw, 56..64);
		copy(&mut out, raw, 128..144);
	}
	if let Some(mask) = out.first_chunk_mut::<4>() {
		*mask = (returned & selected).to_le_bytes();
	}
	for (mask, field) in [
		(0x4, 16..20),       // NLINK
		(0x8, 20..24),       // UID
		(0x10, 24..28),      // GID
		(0x3, 28..30),       // TYPE and MODE
		(0x100, 32..40),     // INO
		(0x200, 40..48),     // SIZE
		(0x400, 48..56),     // BLOCKS
		(0x800, 80..92),     // BTIME
		(0x80, 96..108),     // CTIME
		(0x40, 112..124),    // MTIME
		(0x5000, 144..152),  // MNT_ID or MNT_ID_UNIQUE
		(0x2000, 152..160),  // DIOALIGN
		(0x8000, 160..168),  // SUBVOL
		(0x10000, 168..180), // WRITE_ATOMIC
		(0x20000, 180..184), // DIO_READ_ALIGN
		(0x10000, 184..188), // WRITE_ATOMIC
	] {
		if selected & mask != 0 {
			// SAFETY: these fields are initialized even when statx returns fallback values.
			unsafe { copy(&mut out, raw, field) };
		}
	}
	Some(out)
}
