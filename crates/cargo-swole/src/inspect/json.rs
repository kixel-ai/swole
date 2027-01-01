//! The simulated inspect profile. Keep counts numeric and unmatched copies distinct from zero cost.

use serde_json::{Value, json};

use super::{Assembly, Costs, Insn, LISTED, Row, Side, Source, Spot, Step, UNKNOWN, edits, executed};

pub(super) fn document(
	name: &str,
	base: Option<&Side>,
	head: &Side,
	rows: &[Row],
	lines: &[Source],
	assembly: &[Assembly],
	base_dir: Option<&str>,
) -> Value {
	let totals = |side: &Side| {
		let mut value = cost(side.benchmark.costs);
		value["threaded"] = side.threaded.into();
		value["text_bytes"] = side.elf.text_size.into();
		value["unlocated"] = cost(side.unlocated());
		value
	};
	let functions: Vec<_> = rows
		.iter()
		.map(|row| {
			let function = row
				.is
				.or(row.was)
				.expect("a function ran on at least one side")
				.function;
			let delta = row.was.zip(row.is).map(|(was, now)| {
				let mut change = difference(was.costs, now.costs);
				change["code_bytes"] = json!(was.symbol.zip(now.symbol).map(|((_, a), (_, b))| signed(a, b)));
				change
			});
			json!({
				"function": function.name, "object": function.object,
				"status": if base.is_none() { "standalone" } else if row.missing.is_empty() { "paired" } else { row.missing },
				"base": row.was.map(symbol), "head": row.is.map(symbol), "delta": delta,
			})
		})
		.collect();
	let lines: Vec<_> = lines
		.iter()
		.map(|line| {
			json!({
				"file": line.file, "line": line.line, "source": line.text,
				"base": line.base.map(cost), "head": cost(line.head),
				"delta": line.base.map(|was| difference(was, line.head)),
			})
		})
		.collect();
	let disassembly: Vec<_> = assembly.iter().map(|code| disassemble(code, base, head)).collect();
	let mut document = json!({
		"schema_version": 3, "mode": "sim", "benchmark": name,
		"base": base.map(totals), "head": totals(head),
		"functions": functions, "lines": lines, "disassembly": disassembly,
	});
	if let Some(folder) = base_dir {
		document["base_dir"] = folder.into();
	}
	document
}

fn cost(costs: Costs) -> Value {
	json!({ "cycles": costs.cycles(), "instructions": costs.ir() })
}

fn signed(base: u64, head: u64) -> i128 {
	i128::from(head) - i128::from(base)
}

fn difference(base: Costs, head: Costs) -> Value {
	json!({
		"cycles": signed(base.cycles(), head.cycles()),
		"instructions": signed(base.ir(), head.ir()),
	})
}

fn symbol(spot: &Spot) -> Value {
	let mut value = cost(spot.costs);
	value["copy"] = (spot.copy + 1).into();
	value["code_bytes"] = json!(spot.symbol.map(|(_, bytes)| bytes));
	value
}

fn instruction(side: &Side, spot: &Spot, insn: &Insn) -> Value {
	let ran = spot.instrs.get(&insn.address);
	let at = ran.map(|instr| &instr.at).filter(|(file, _)| file != UNKNOWN);
	let mut value = cost(ran.map_or_else(Costs::default, |instr| instr.costs));
	value["address"] = format!("{:#x}", insn.address).into();
	value["text"] = insn.text.as_str().into();
	value["file"] = json!(at.map(|(file, _)| side.tree.shown(file)));
	value["line"] = json!(at.map(|(_, line)| line));
	value
}

fn disassemble(code: &Assembly, base: Option<&Side>, head: &Side) -> Value {
	let side = |spot: &Spot, insns: &[Insn]| {
		let mut value = symbol(spot);
		value["instruction_count"] = insns.len().into();
		value
	};
	let mut result = json!({
		"function": code.spot.function.name, "object": code.spot.function.object,
		"base": code.before.as_ref().map(|(spot, insns)| side(spot, insns)),
		"head": side(code.spot, &code.insns),
	});
	let now = |i: usize| instruction(head, code.spot, &code.insns[i]);
	let mut entries = Vec::new();
	let (kind, truncated) = if let (Some(base), Some((spot, insns))) = (base, &code.before) {
		let was = |i: usize| instruction(base, spot, &insns[i]);
		match edits(insns, &code.insns) {
			None => ("too_large", true),
			Some(steps) => {
				let mut changes = steps.into_iter().filter(|step| !matches!(step, Step::Same(..)));
				for step in changes.by_ref().take(LISTED) {
					entries.push(match step {
						Step::Del(i) => json!({"base": was(i), "head": null}),
						Step::Add(j) => json!({"base": null, "head": now(j)}),
						Step::Retargeted(i, j) => json!({"base": was(i), "head": now(j)}),
						Step::Same(..) => unreachable!("only changes"),
					});
				}
				("diff", changes.next().is_some())
			}
		}
	} else {
		for i in executed(code.spot, &code.insns) {
			entries.push(json!({"base": null, "head": now(i)}));
		}
		let kind = if base.is_none() {
			"listing"
		} else if code.unpaired {
			"unpaired"
		} else {
			"new"
		};
		(kind, code.spot.instrs.len() > LISTED)
	};
	result["kind"] = kind.into();
	result["truncated"] = truncated.into();
	result["entries"] = entries.into();
	result
}
