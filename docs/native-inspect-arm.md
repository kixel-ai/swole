# Native inspection on AArch64 Linux: Arm SPE spike results

[`swole inspect --native`](native-inspect.md) needs samples that land on the instruction that
stalled. On Arm only the Statistical Profiling Extension (SPE) might give them: the core PMU can
open `cycles:pp` as imprecise cycles. A spike (2027-01-01) set out to measure SPE's skid, latency
weights, and repeatability on `azure-arm`, the project's AArch64 Linux host.

**Verdict: no-go. Neither AArch64 Linux machine swole is developed or checked on, `azure-arm` and
GitHub's `ubuntu-24.04-arm` runner, exposes SPE, and no privilege or guest setting adds it. So SPE's
accuracy is unmeasured, not disproved.** `inspect --native` stays refused on AArch64 Linux, with no
fallback to imprecise cycles. [Reopening](#reopening) needs bare metal.

## What was probed

The probe lists the host's PMUs, reads the firmware's interrupt table (the MADT), and opens any SPE
event, with a plain cycles event as its control.

| | `azure-arm` | `ubuntu-24.04-arm` |
|---|---|---|
| CPU (`MIDR_EL1`) | Neoverse V3 (`0x410fd841`), 128 CPUs | Neoverse N2 (`0x410fd490`), 4 CPUs |
| machine | Azure VM | Azure VM |
| kernel | 6.18.68 | 7.0.0-1020-azure |
| `CONFIG_ARM_SPE_PMU` | `m` | `m` |
| MADT core PMU interrupt | 23 on every CPU | 23 on every CPU |
| **MADT SPE interrupt** | **0 (none) on every CPU** | **0 (none) on every CPU** |
| `arm,spe-v1` platform device | absent | absent |
| `arm_spe_*` PMU | absent | absent |
| `perf_event_paranoid` tried | 1 | 4, 2, 1, 0, -1 |
| tried with `CAP_PERFMON` (as root) | yes | yes |
| control: user cycles event | opens | opens, except unprivileged at 4 |
| load average (1 minute) | 231 on 128 CPUs | 0.56 on 4 CPUs |

Load cannot change any row. On `azure-arm` the shared host's `perf_event_paranoid` and modules were
left alone. The runner is a disposable VM, so there the probe also ran `modprobe arm_spe_pmu`, which
succeeded and added no PMU.

**The hypervisor withholds SPE, not the kernel or its settings.** Arm's [Neoverse V3
manual](https://support.arm.com/documentation/107734/0002/The-Neoverse--V3--core/Supported-standards-and-specifications)
lists FEAT_SPE up to SPEv1p2. Linux creates the SPE device only when the MADT names an SPE interrupt
([`arm_pmu_acpi.c`](https://github.com/gregkh/linux/blob/v6.18/drivers/perf/arm_pmu_acpi.c)), and
with none the driver has nothing to bind. `perf_event_open` is never reached, so
`perf_event_paranoid` and `CAP_PERFMON` do not matter. Whether these VMs also hide SPE in
`ID_AA64DFR0_EL1.PMSVer` is unknown: Linux hides that field from user space.

Other VMs are unlikely to differ. Linux 6.18's KVM [clears `PMSVer` for every
guest](https://github.com/gregkh/linux/blob/v6.18/arch/arm64/kvm/sys_regs.c), and AWS documents SPE
on [Graviton metal
instances](https://github.com/aws/aws-graviton-getting-started/blob/main/perfrunbook/debug_hw_perf.md)
alone. Neither was tried here.

## Refusal

swole already fails closed. On `azure-arm`, `swole doctor` reports:

```
unsupported   sampling (inspect --native): swole inspect --native needs precise sampling on x86_64 Linux (Intel PEBS or AMD IBS)
```

`inspect --native` stops on the same error, which
`arm_counters_never_enable_precise_sampling` in `crates/cargo-swole/src/perf/test.rs` tests.

## What was measured without SPE

A sample is only useful if its address resolves to a source line and an instruction. That half works
on AArch64 today:

- **Instructions.** The decoder that `crates/cargo-swole/src/inspect/disasm/arm.rs` prints with
  spelled every instruction `objdump` names in three rind benchmark executables (rind `99e900ca`).
  They include the hand-written `aese`, `pmull`, `sha512h` and `eor3` kernels that the version of
  SwoleSim used for the spike hid. [Current SwoleSim](reference.md#cpu-features-swolesim-hides)
  exposes each on hosts that support it. The decoder could not spell the SVE controls `ptrue`
  and `cntd`, which the listing would show as `.inst`.

  | executable | instructions | of them rind's | unspelled |
  |---|---:|---:|---:|
  | `sha2` | 127,210 | 3,597 | 0 |
  | `aes_gcm` | 191,359 | 16,470 | 0 |
  | `rsa_priv` | 526,239 | 26,519 | 0 |

- **Inlined frames.** `swole inspect` (simulated) on moq `b43211f3`'s
  `lite_varint::encode[Group/moq-lite-07]` put `LiteSample::encode`'s instructions on the inlined
  `moq-net/src/coding/varint.rs` and `library/alloc` lines they came from.

Neither says anything about where SPE's samples would land.

## Not measured

Each of these needs an SPE PMU, and none should be assumed:

- skid on the pointer chase, `udiv`/`sdiv`, and caller/callee loops;
- whether sample counts, total latency, or issue latency track where cycles go, and so whether a
  report could say cycle share or only, as for AMD, sampled latency;
- variation between runs at 2k, 5k, 10k, and 20k samples on `moq-net` and rind, and so the sample
  count, period, wall-time cap, and overhead;
- decoding SPE's packets, including discarded operations and kernel exclusion;
- opening SPE at each `perf_event_paranoid` level. Linux 6.18's
  [driver](https://github.com/gregkh/linux/blob/v6.18/drivers/perf/arm_spe_pmu.c) itself asks for
  kernel-profiling rights only to record physical addresses or context IDs, which is from its source,
  not a run.

No decoder was written, since no record existed to check it against.

## Reopening

Reopen when someone who would use `inspect --native` has a bare-metal AArch64 Linux host, or when a
cloud VM's SPE probe passes. A Graviton metal instance could settle every item above, but paying for
one now would prove a mode that no current swole host could run or test. Run the probe first: it
exits 0 only when an SPE event opens. Then measure the list above by
[the x86 spike's method](native-inspect.md) before writing any production code.

## Reproduce

The throwaway code is kept out of the tree, at the [`spike/native-inspect-arm-spe`
tag](https://github.com/kixel-ai/swole/tree/spike/native-inspect-arm-spe/spike/native-inspect-arm-spe).
`probe.rs` is the probe, `disasm/` checks the decoder against `objdump`, and
`.github/workflows/arm-spe-probe.yml` ran the probe on [the hosted
runner](https://github.com/kixel-ai/swole/actions/runs/53191211728).
