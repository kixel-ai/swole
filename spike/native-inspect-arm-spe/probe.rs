//! Throwaway probe for /docs/native-inspect-arm.md: does this AArch64 Linux host expose Arm's
//! Statistical Profiling Extension, and may this process open it?
//!
//!     rustc -O --edition 2024 probe.rs -o probe && ./probe; sudo ./probe
//!
//! Exits 0 when an SPE event opens, 3 when the host has no SPE PMU, 4 when one refuses to open.
//! It changes no setting. Root adds the firmware table that says why the PMU is missing.
use std::ffi::{c_int, c_long, c_ulong};
use std::fs::{read, read_dir, read_to_string};
use std::process::exit;

const PMUS: &str = "/sys/bus/event_source/devices";
const MADT: &str = "/sys/firmware/acpi/tables/APIC";

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn close(fd: c_int) -> c_int;
}

fn text(path: &str) -> String {
    read_to_string(path).map_or_else(|e| format!("({e})"), |s| s.trim().replace('\n', " "))
}

/// Opens a stopped, user-only event of this thread, every 10,000 events, on whatever CPU it runs.
fn open(kind: u32, config: u64) -> Result<(), std::io::Error> {
    // struct perf_event_attr at PERF_ATTR_SIZE_VER0, all the fields this needs.
    let mut attr = [0u64; 8];
    attr[0] = u64::from(kind) | 64 << 32; // type, size
    attr[1] = config;
    attr[2] = 10_000; // sample_period
    attr[5] = 1 | 1 << 5 | 1 << 6; // disabled, exclude_kernel, exclude_hv
    const PERF_EVENT_OPEN: c_long = 241; // AArch64
    // SAFETY: `attr` is a whole VER0 perf_event_attr, as its size field says, and outlives the call.
    let fd = unsafe { syscall(PERF_EVENT_OPEN, attr.as_ptr(), 0 as c_int, -1 as c_int, -1 as c_int, 8 as c_ulong) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the kernel just returned this descriptor, which nothing else owns.
    unsafe { close(fd as c_int) };
    Ok(())
}

/// Each distinct (PMU interrupt, SPE interrupt) the MADT's GIC CPU interfaces name, with its count.
/// ACPI 6.3 put the SPE overflow interrupt at byte 78 of the structure; 0 means none.
fn madt(table: &[u8]) -> Result<Vec<((u32, Option<u16>), usize)>, String> {
    let mut found: Vec<((u32, Option<u16>), usize)> = Vec::new();
    let mut rest = table.get(44..).ok_or("short MADT")?;
    while !rest.is_empty() {
        let len = *rest.get(1).ok_or("truncated MADT entry")? as usize;
        let entry = rest.get(..len).filter(|e| e.len() >= 2).ok_or("bad MADT entry length")?;
        if entry[0] == 0x0b {
            let pmu = entry.get(20..24).ok_or("short GICC")?;
            let key = (
                u32::from_le_bytes(pmu.try_into().unwrap()),
                entry.get(78..80).map(|b| u16::from_le_bytes(b.try_into().unwrap())),
            );
            match found.iter_mut().find(|(k, _)| *k == key) {
                Some((_, n)) => *n += 1,
                None => found.push((key, 1)),
            }
        }
        rest = &rest[len..];
    }
    Ok(found)
}

fn main() {
    if !cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        eprintln!("probe: AArch64 Linux only");
        exit(2);
    }
    println!("kernel: {}", text("/proc/sys/kernel/osrelease"));
    println!("midr_el1: {}", text("/sys/devices/system/cpu/cpu0/regs/identification/midr_el1"));
    println!("machine: {} {}", text("/sys/class/dmi/id/sys_vendor"), text("/sys/class/dmi/id/product_name"));
    println!("loadavg: {}", text("/proc/loadavg"));
    println!("perf_event_paranoid: {}", text("/proc/sys/kernel/perf_event_paranoid"));
    let caps = text("/proc/self/status");
    let eff = caps.split("CapEff:").nth(1).and_then(|s| s.split_whitespace().next()).unwrap_or("0");
    let eff = u64::from_str_radix(eff, 16).expect("CapEff is hex");
    println!("CAP_PERFMON: {}", eff >> 38 & 1 == 1);
    match read(MADT) {
        Ok(table) => match madt(&table) {
            Ok(found) => {
                for ((pmu, spe), n) in found {
                    println!("MADT: {n} CPUs with PMU interrupt {pmu}, SPE interrupt {spe:?}");
                }
            }
            Err(why) => println!("MADT: {why}"),
        },
        Err(e) => println!("MADT: {e}"),
    }
    println!("platform device arm,spe-v1: {}", read_dir("/sys/bus/platform/devices").is_ok_and(|d| {
        d.flatten().any(|e| e.file_name().to_string_lossy().contains("spe-v1"))
    }));
    let mut pmus: Vec<String> = read_dir(PMUS)
        .expect("perf events are off in this kernel")
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    pmus.sort();
    println!("PMUs: {}", pmus.join(" "));
    // The control: perf itself works here, so a missing SPE is SPE's own.
    println!("open cycles (control): {:?}", open(0, 0));
    let spe: Vec<&String> = pmus.iter().filter(|p| p.starts_with("arm_spe_")).collect();
    if spe.is_empty() {
        println!("SPE: absent, no arm_spe_* PMU to open at any privilege");
        exit(3);
    }
    let mut refused = false;
    for pmu in spe {
        let kind = text(&format!("{PMUS}/{pmu}/type")).parse().expect("a PMU type is a number");
        for cap in read_dir(format!("{PMUS}/{pmu}/caps")).into_iter().flatten().flatten() {
            println!("{pmu} {}: {}", cap.file_name().to_string_lossy(), text(cap.path().to_str().unwrap()));
        }
        let opened = open(kind, 0);
        refused |= opened.is_err();
        println!("open {pmu}: {opened:?}");
    }
    exit(if refused { 4 } else { 0 });
}
