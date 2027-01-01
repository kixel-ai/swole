# Evidence

The runs behind [swole.kixel.me](https://swole.kixel.me). `just site` reads the page's numbers from them. The edit's three files are whole
outputs, and the others keep only the lines or fields the page needs.

They ran on December 31, 2026 with swole 0.5.0 and Criterion 0.8.2, on a shared 128-thread Xeon 6973P-C VM that other
jobs kept at a load average between 77 and 106.

| file | run |
|---|---|
| `criterion.txt` | `wall` 12 times without a change between runs, at Criterion's defaults: each run's time and verdict |
| `bench-unchanged.md` | `swole bench HEAD --bench log` after each of the last 11, on a clean tree: each run's row |
| `sim-unchanged.jsonl` | `swole sim --bench log --json` after each of the 12, each through `jq -c '.benchmarks[].head \| {instructions: .instructions.value, "estimated cycles": .["estimated cycles"].value}'` |
| `sim-edit.md` | `swole sim HEAD --bench log` after the edit: `line.to_ascii_lowercase() == target` in `benches/log.rs` |
| `inspect-edit.md` | `swole inspect errors HEAD --bench log` after the same edit |
| `bench-edit.md` | `swole bench HEAD --bench log` after the same edit |
| `refusals.txt` | the lines that matter from `swole sim` of `checksum`, `config`, and `threads` |

To repeat them, copy this directory out of the repository and commit it to a new one, since swole compares commits.
Your counts will differ from these if your CPU features or libc do.
