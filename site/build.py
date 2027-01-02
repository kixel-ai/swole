"""Build swole.kixel.me into .tmp/site, filling the page from the runs in site/evidence.

Every measured number and quoted line of output on the page comes from there, so a claim
cannot outlive its evidence. A pattern that finds nothing fails the build.
"""

import html
import json
import math
import re
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parent
EVIDENCE = ROOT / "evidence"
OUT = ROOT.parent / ".tmp/site"

BENCH = "benches/log.rs::errors"


def read(name):
	return (EVIDENCE / name).read_text(encoding="utf-8")


def find(pattern, text, count=None):
	found = re.findall(pattern, text, re.MULTILINE)
	if not found or (count and len(found) != count):
		raise SystemExit(f"site/build.py: {len(found)} matches of {pattern!r}, expected {count or 'some'}")
	return found


def number(text):
	return float(text.replace(",", "").replace("−", "-"))


def signed(value, digits=1):
	return f"{value:+.{digits}f}%".replace("-", "−")


def rounded(percent):
	return f"{round(number(percent.rstrip('%'))):+d}%".replace("-", "−")


def noise():
	"""The unchanged-code runs: each tool's (change, call) between one run and the next."""
	criterion = []
	for run in read("criterion.txt").split("# run ")[2:]:
		change = number(find(r"change: \[\S+ (\S+)% \S+\]", run, 1)[0])
		verdict = find(r"Performance has (improved|regressed)|(No change|Change within)", run, 1)[0][0]
		criterion.append((change, {"improved": "faster", "regressed": "slower"}.get(verdict, "")))
	bench = []
	for change, label in find(rf"^\| {re.escape(BENCH)} \|[^|]+\|[^|]+\| (\S+)%( \(\w+\))? \|", read("bench-unchanged.md")):
		change = number(change)
		# swole leaves a change it calls real unlabeled.
		bench.append((change, "" if label else "faster" if change < 0 else "slower"))
	sims = [json.loads(line) for line in read("sim-unchanged.jsonl").splitlines()]
	if len({json.dumps(sim) for sim in sims}) != 1:
		raise SystemExit("site/build.py: swole sim's unchanged runs differ")
	sim = [(0.0, "")] * (len(sims) - 1)
	if not len(criterion) == len(bench) == len(sim):
		raise SystemExit(f"site/build.py: {len(criterion)}, {len(bench)}, and {len(sim)} comparisons")
	return criterion, bench, sim, sims[0]


def strip(points, limit):
	"""One tool's changes, run by run, as an SVG of fixed scale."""
	width, height, left, right, top, bottom = 360, 250, 44, 14, 16, 30

	def x(run):
		return left + 14 + run * (width - left - right - 28) / (len(points) - 1)

	def y(change):
		return top + (limit - change) * (height - top - bottom) / (2 * limit)

	svg = [f'<svg viewBox="0 0 {width} {height}" role="img" aria-label="Change reported by each run, in the table below">']
	for tick in (-limit, -limit // 2, 0, limit // 2, limit):
		svg.append(f'<path class="{"zero" if tick == 0 else "grid"}" d="M{left} {y(tick):.1f}H{width - right}"/>')
		svg.append(f'<text x="{left - 8}" y="{y(tick) + 4:.1f}" text-anchor="end">{signed(tick, 0) if tick else "0"}</text>')
	svg.append(f'<text x="{x(0):.1f}" y="{height - 6}">run 2</text><text x="{x(len(points) - 1):.1f}" y="{height - 6}" text-anchor="end">run {len(points) + 1}</text>')
	svg.append('<path class="line" d="M' + "L".join(f"{x(i):.1f} {y(change):.1f}" for i, (change, _) in enumerate(points)) + '"/>')
	marks = {"slower": "M0-8 8 6H-8Z", "faster": "M0 8 8-6H-8Z", "": "M-5 0a5 5 0 1 0 10 0a5 5 0 1 0-10 0"}
	for i, (change, call) in enumerate(points):
		title = f"Run {i + 2}: {signed(change)}, {'called ' + call if call else 'no change called'}"
		svg.append(
			f'<g transform="translate({x(i):.1f} {y(change):.1f})"><title>{html.escape(title)}</title><circle class="hit" r="14"/>'
			f'<path class="mark {call or "none"}" d="{marks[call]}"/></g>'
		)
	return "".join(svg) + "</svg>"


def noise_figure(criterion, bench, sim, counts):
	limit = 10 * max(1, math.ceil(max(abs(change) for change, _ in criterion + bench) / 10))
	wrong = [sum(1 for _, call in points if call) for points in (criterion, bench)]
	total = len(criterion)

	def false_calls(n):
		return f"{n} false call{'' if n == 1 else 's'} in {total}"

	panels = (
		("Criterion", false_calls(wrong[0]), "Compares each run with the one before it.", criterion),
		("swole bench", false_calls(wrong[1]), "Times two builds of the same code in alternation.", bench),
		("swole sim", f"{counts['instructions']:,} instructions, every time", f"All {total + 1} runs gave the same count.", sim),
	)
	out = ['<div class="panels">']
	for name, headline, detail, points in panels:
		out.append(
			f"<figure><figcaption><h3>{html.escape(name)}</h3><strong>{html.escape(headline)}</strong>"
			f"<span>{html.escape(detail)}</span></figcaption>{strip(points, limit)}</figure>"
		)
	out.append(
		'</div><div class="legend"><span><svg viewBox="-9 -9 18 18" aria-hidden="true"><path class="mark slower" d="M0-8 8 6H-8Z"/></svg>called slower</span>'
		'<span><svg viewBox="-9 -9 18 18" aria-hidden="true"><path class="mark faster" d="M0 8 8-6H-8Z"/></svg>called faster</span>'
		'<span><svg viewBox="-9 -9 18 18" aria-hidden="true"><path class="mark none" d="M-5 0a5 5 0 1 0 10 0a5 5 0 1 0-10 0"/></svg>no change called</span></div>'
		'<details><summary>Show the numbers</summary><div class="scroll"><table><thead><tr><th scope="col">Run</th><th scope="col">Criterion</th>'
		'<th scope="col">swole bench</th><th scope="col">swole sim</th></tr></thead><tbody>'
	)
	for i, row in enumerate(zip(criterion, bench, sim)):
		cells = "".join(
			f"<td>{html.escape((signed(change, 2) if change else '0') + (', ' + call if call else ''))}</td>"
			for change, call in row
		)
		out.append(f'<tr><th scope="row">{i + 2}</th>{cells}</tr>')
	out.append("</tbody></table></div></details>")
	return "".join(out), wrong[0]


def plates():
	"""Each hot function's base and head cycles, heaviest first, and a last entry for the rest."""
	inspect = read("inspect-edit.md")
	base, head = (int(number(n)) for n in find(rf"^{re.escape(BENCH)}: ([\d,]+) → ([\d,]+) \(", inspect, 1)[0])
	rows = []
	table = inspect.split("Hottest functions")[1].split("Whole executable")[0]
	for name, was, now, side in find(r"^\| ([^|`]+) \| ([\d,]+)(?: → ([\d,]+))? \(([^)|]*)\) \| [^|]+ \| [^|]+ \|$", table):
		was = int(number(was))
		if now:
			rows.append((name, was, int(number(now))))
		elif side in ("head, new", "base, gone"):
			rows.append((name, 0, was) if side == "head, new" else (name, was, 0))
		else:
			raise SystemExit(f"site/build.py: {name} is only on one side: {side}")
	rest = base - sum(row[1] for row in rows), head - sum(row[2] for row in rows)
	if min(rest) < 0:
		raise SystemExit("site/build.py: the functions cost more than the benchmark")
	return base, head, [*rows, ("everything else", *rest)]


def barbell(rows):
	"""A lifter holding the base's functions on the left and the head's on the right, 1,000 cycles a unit."""
	colors = ("red", "blue", "green", "white", "steel", "black")
	if len(rows) > len(colors):
		raise SystemExit(f"site/build.py: {len(rows)} barbell rows exceed {len(colors)} colors")
	y, tall, center, reach = 292, 204, 640, 300

	def short(name):
		"""glibc's `__memcpy_avx512_unaligned_erms` is memcpy, and a long Rust path is its last segment."""
		if name.startswith("__") and "::" not in name:
			return name.strip("_").split("_")[0]
		return name.split("::")[-1] if len(name) > 16 else name

	def plate(color, x, width, name, extra=""):
		text = ""
		if width >= 24:
			size = 21 if width > 40 else 17
			text = f'<text class="{color}" transform="translate({x + width / 2:.1f} {y}) rotate(-90)" font-size="{size}" text-anchor="middle" dy=".35em">{html.escape(short(name))}</text>'
		shape = f'x="{x:.1f}" y="{y - tall / 2}" width="{width:.1f}" height="{tall}" rx="{min(7, width / 3):.1f}"'
		return (
			f'<g class="plate {extra}"><title>{html.escape(name)}</title><rect class="{color}" {shape}/><rect fill="url(#round)" {shape}/>'
			f'<path class="rim" d="M{x + 1.5:.1f} {y - tall / 2 + 8}V{y + tall / 2 - 8}"/>{text}</g>'
		)

	left, before, right, position = [], [], [], center - reach
	for color, (name, base, _) in zip(colors, rows):
		if base:
			position -= base / 1000
			left.append(plate(color, position, base / 1000 - 1.5, name))
	# The right end carries the base's plates too, for the scene without the edit.
	position = center + reach
	for color, (name, base, _) in zip(colors, rows):
		if base:
			before.append(plate(color, position, base / 1000 - 1.5, name))
			position += base / 1000
	position = center + reach
	for color, (name, base, head) in zip(colors, rows):
		if head:
			right.append(plate(color, position, head / 1000 - 1.5, name, "kept" if base else "added"))
			position += head / 1000
	legend = "".join(
		f'<li><i class="{color}"></i>{name if name == "everything else" else f"<code>{html.escape(short(name))}</code>"}{"" if base and head else ", gone" if base else ", new"}</li>'
		for color, (name, base, head) in zip(colors, rows)
	)
	art = (ROOT / "lifter.svg").read_text(encoding="utf-8")
	art = re.sub(r"<!--.*?-->\n?", "", art, flags=re.DOTALL)
	for side, drawn in (("left", left), ("before", before), ("right", right)):
		art = art.replace(f"{{{{{side}}}}}", "".join(drawn))
	return art, legend


def main():
	page = (ROOT / "public/index.html").read_text(encoding="utf-8")
	criterion, bench, sim, counts = noise()
	figure, wrong = noise_figure(criterion, bench, sim, counts)
	base, head, rows = plates()
	edit = read("sim-edit.md")
	timed = read("bench-edit.md")
	refusals = read("refusals.txt")
	meta = json.loads(read("run.json"))
	manifest = read("Cargo.toml")
	pinned_swole = find(r'^swole\s*=\s*"=([^"]+)"', manifest, 1)[0]
	pinned_criterion = find(r'^criterion\s*=\s*\{[^}]*version\s*=\s*"=([^"]+)"', manifest, 1)[0]
	if meta["version"] != pinned_swole or meta["criterion"] != pinned_criterion:
		raise SystemExit(
			f"site/build.py: run.json ({meta['version']}, Criterion {meta['criterion']}) "
			f"does not match site/evidence/Cargo.toml ({pinned_swole}, Criterion {pinned_criterion})"
		)
	if counts["estimated cycles"] != base:
		raise SystemExit("site/build.py: the unchanged runs and the edit's base differ")

	total = find(rf"^\| {re.escape(BENCH)} \| (\d+) \| (\d+) \| (\S+%), cycles (\S+%) \|", edit, 1)[0]
	functions = [
		f"<b>{html.escape(f'instructions    {int(total[0]):>7,}  →  {int(total[1]):>7,}   {total[2]}')}</b>"
	]
	for name, mark, before, after, delta in find(
		rf"^\| {re.escape(BENCH)} \| instructions \| `([^`]+)`( \(not in base\))? \| (\d+) \| (\d+) \| (\S+) \(", edit
	):
		line = f"  {name:<13} {int(before):>7,}  →  {int(after):>7,}   {int(delta):+,}{'  new' if mark else ''}"
		functions.append(html.escape(line))
	site, callee, allocs = find(rf"^\| {re.escape(BENCH)} \| `([^`]+)` → `([^`]+)` \(not in base\) \| 0 \| (\d+) \|", edit, 1)[0]
	size = find(rf"^\| {re.escape(BENCH)} \| alloc_bytes \| 0 bytes \| (\d+) bytes", edit, 1)[0]
	assembly = []
	for executed, cycles, code, source in find(
		r"^ +[0-9a-f]+ +(\d+) +(\d+)  (\S.*?)  \((\S+)\)$",
		read("inspect-edit.md").split("__rustc::__rdl_alloc (")[1].split("\n```\n")[1],
	):
		assembly.append(
			f"{int(cycles):>5,}  {html.escape(f'{code:<20}')} <i>{html.escape(source.replace('library/', ''))}</i>"
		)
	change, low, high = find(rf"^\| {re.escape(BENCH)} \|[^|]+µs \|[^|]+µs \| (\S+%)[^|]*\| (\S+%) to (\S+%) \|", timed, 1)[0]
	folded = find(r"(SwoleSim measured no work) for \"\S+\": (.*) (\(.*\))$", refusals, 1)[0]
	opened = find(r"its (measured call called openat on /etc/hostname)", refusals, 1)[0]
	hint = find(r"^hint: (move host environment/file reads).* (into #\[bench\(setup = \.\.\.\)\])", refusals, 1)[0]
	thread_bench, thread_val, thread_low, thread_high = find(
		r"^\| benches/threads\.rs::(\S+) \|[^|]+\| (~\d+) \((\d+) to (\d+)\) \|", refusals, 1
	)[0]
	if int(thread_low) >= int(thread_high):
		raise SystemExit(f"site/build.py: degenerate sampled range for {thread_bench}: {thread_low} to {thread_high}")

	lifter, legend = barbell(rows)
	blocks = {
		"barbell": lifter,
		"legend": legend,
		"noise": figure,
		"functions": "\n".join(functions),
		"sites": (
			f"<b>{html.escape(f'alloc_count   0 → {allocs}')}</b>\n"
			f"<b>{html.escape(f'alloc_bytes   0 → {int(size):,}')}</b>\n"
			f"  {html.escape(site)} → {html.escape(callee)}  new"
		),
		"assembly": "cycles  <b>__rustc::__rdl_alloc, new</b>\n" + "\n".join(assembly[-4:]),
		"refuse-folded": f"{html.escape(folded[0])}: {html.escape(folded[1])}\n<i>{html.escape(folded[2])}</i>",
		"refuse-read": f"its {html.escape(opened)}\n<i>hint: {html.escape(hint[0])} {html.escape(hint[1])}</i>",
		"sample": html.escape(read("benches/sum.rs").strip()),
		"refuse-threads": (
			f"{html.escape(thread_bench)}   estimated cycles\n"
			f"{html.escape(f'{thread_val} ({thread_low} to {thread_high})')}"
		),
	}
	values = {
		"base_cycles": f"{base:,}",
		"head_cycles": f"{head:,}",
		"runs": len(criterion) + 1,
		"comparisons": len(criterion),
		"criterion_false": wrong,
		"allocs": allocs,
		"sim_change": rounded(total[3]),
		"bench_change": rounded(change),
		"bench_low": rounded(low),
		"bench_high": rounded(high),
		**meta,
	}
	page = re.sub(r"<!-- build:([\w-]+) -->", lambda match: blocks.pop(match[1]), page)
	page = re.sub(r"\{\{(\w+)\}\}", lambda match: html.escape(str(values[match[1]]), quote=True), page)
	if blocks:
		raise SystemExit(f"site/build.py: the page leaves out {', '.join(blocks)}")

	shutil.rmtree(OUT, ignore_errors=True)
	shutil.copytree(ROOT / "public", OUT)
	(OUT / "index.html").write_text(page, encoding="utf-8")
	print(f"built {OUT}")


if __name__ == "__main__":
	main()
