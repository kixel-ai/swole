//! Decode one ELF function. The listing and the diff share symbol lookup, but only the listing
//! depends on how the assembler spells an instruction.

#[cfg(all(swole_sim, target_arch = "aarch64"))]
mod arm;
#[cfg(not(swole_sim))]
mod none;
#[cfg(all(swole_sim, target_arch = "x86_64"))]
mod x86;

#[cfg(all(swole_sim, target_arch = "aarch64"))]
use arm as arch;
#[cfg(not(swole_sim))]
use none as arch;
#[cfg(all(swole_sim, target_arch = "x86_64"))]
use x86 as arch;

#[cfg(all(swole_sim, test))]
pub(super) use arch::decode;
pub(super) use arch::{ARCHITECTURE, Code, decode_with_table, import_slot, plt_entries};
#[cfg(not(swole_sim))]
pub(super) use none::{Entry, NameKind, NameSpan, Table};
#[cfg(swole_sim)]
pub(super) use table::{Entry, NameKind, NameSpan, Table};

#[cfg(swole_sim)]
mod table;
