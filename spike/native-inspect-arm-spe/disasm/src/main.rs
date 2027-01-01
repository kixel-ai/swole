//! Throwaway check for /docs/native-inspect-arm.md: how much of a binary's AArch64 code
//! `inspect`'s listing can spell. It would print the rest as `.inst`, so a sample landing there
//! would name its source line but not its instruction.
//!
//!     objdump -d -C <binary> | cargo run --release -- '<symbol prefix>'
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;

use yaxpeax_arch::{Decoder as _, U8Reader};
use yaxpeax_arm::armv8::a64::InstDecoder;

fn main() {
    let prefix = std::env::args().nth(1).expect("usage: disasm-coverage <symbol prefix>");
    let (mut inside, mut symbol, mut total, mut missed) = (false, String::new(), 0u64, 0u64);
    let mut by: BTreeMap<String, u64> = BTreeMap::new();
    let (mut symbols, mut holed) = (BTreeSet::new(), BTreeSet::new());
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        if let Some((_, name)) = line.strip_suffix(">:").and_then(|l| l.split_once(" <")) {
            inside = name.trim_start_matches('<').starts_with(&prefix);
            symbol = name.to_owned();
            continue;
        }
        let mut fields = line.split('\t').skip(1);
        let (true, Some(word), Some(mnemonic)) = (inside, fields.next(), fields.next()) else { continue };
        // Data objdump cannot name either, such as constants between functions, is no instruction.
        if mnemonic.starts_with('.') || mnemonic == "udf" {
            continue;
        }
        let word = u32::from_str_radix(word.trim(), 16).expect("objdump prints each word in hex");
        total += 1;
        symbols.insert(symbol.clone());
        if InstDecoder::default().decode(&mut U8Reader::new(&word.to_le_bytes())).is_err() {
            missed += 1;
            holed.insert(symbol.clone());
            *by.entry(mnemonic.to_owned()).or_default() += 1;
        }
    }
    assert!(total > 0, "no instruction under {prefix:?}");
    println!("{total} instructions in {} functions; {missed} unspelled, in {} functions", symbols.len(), holed.len());
    let mut by: Vec<_> = by.into_iter().collect();
    by.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (mnemonic, n) in by {
        println!("  {n:>6} {mnemonic}");
    }
    for name in holed.iter().take(12) {
        println!("  in {name}");
    }
}
