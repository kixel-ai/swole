#!/usr/bin/env python3
"""Deterministic reference-core model used by the cycle-model spike.

The model deliberately consumes compact uop descriptors, the representation the temporary
`swolesim` patch attached to each decoded block. It is a fixed four-wide, two-ALU reference
core. There is no host timing or random choice in the scheduler.
"""

from dataclasses import dataclass
import json
import sys


@dataclass(frozen=True)
class Uop:
    name: str
    latency: int
    ports: tuple[str, ...]
    deps: tuple[int, ...] = ()


class Core:
    def __init__(self, width: int = 4):
        self.width = width

    def run(self, uops: list[Uop]) -> int:
        finish: list[int | None] = [None] * len(uops)
        issued = [False] * len(uops)
        used: dict[str, int] = {}
        done = 0
        now = 0
        while done != len(uops):
            issued_this_cycle = 0
            for index, uop in enumerate(uops):
                if issued[index]:
                    continue
                if any(finish[dep] is None or finish[dep] > now for dep in uop.deps):
                    continue
                port = next((p for p in uop.ports if used.get(p, -1) < now), None)
                if port is None:
                    continue
                used[port] = now
                issued[index] = True
                completion = now + uop.latency
                finish[index] = completion
                done += 1
                issued_this_cycle += 1
                if issued_this_cycle == self.width:
                    break
            now += 1
        return now


def chain(name: str, count: int, latency: int, ports: tuple[str, ...]) -> list[Uop]:
    return [Uop(name, latency, ports, (i - 1,) if i else ()) for i in range(count)]


def ilp_add(count: int) -> list[Uop]:
    uops: list[Uop] = []
    for i in range(count):
        for lane in range(4):
            deps = (i * 4 + lane - 4,) if i else ()
            uops.append(Uop("add", 1, (f"alu{lane % 2}",), deps))
    return uops


def workloads(count: int = 4096) -> dict[str, list[Uop]]:
    return {
        "add_chain": chain("add", count, 1, ("alu0", "alu1")),
        "add_ilp": ilp_add(count),
        "div_chain": chain("div", count, 14, ("div",)),
        "pointer_chase": chain("load", count, 4, ("load",)),
        "avx2": chain("vadd", count // 8, 1, ("vec0", "vec1")),
    }


def flat(ir: int, l1: int = 0, ll: int = 0, mispredicts: int = 0) -> int:
    return ir + 10 * l1 + 100 * ll + 20 * mispredicts


def main() -> None:
    result = {}
    for name, uops in workloads().items():
        result[name] = {"uops": len(uops), "microarch_cycles": Core().run(uops), "flat_cycles": flat(len(uops))}
    json.dump(result, sys.stdout, indent=2, sort_keys=True)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
