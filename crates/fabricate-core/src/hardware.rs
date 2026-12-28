//! Hardware detection and benchmarks for the wizard (docs/wizard.md).
//!
//! CPU, RAM and disk are benchmarked with fixed amounts of work timed by
//! [`crate::bench::measure`]; nothing waits on a clock. The GPU is detected
//! (NVIDIA through `nvidia-smi`, Apple through `system_profiler`) but not
//! benchmarked: there is no compute stack to run a benchmark on, and the
//! report says so rather than inventing a number.
//!
//! The tier is assigned from capacity (cores, RAM, VRAM) against documented
//! thresholds. Those thresholds are Fabricate defaults, not measured
//! limits, and the tier says so.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::bench::measure;
use crate::config::Config;

// ---- the profile -----------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Cpu {
    pub model: Option<String>,
    pub logical_cores: usize,
    pub physical_cores: Option<usize>,
    /// Millions of integer operations each thread did.
    pub work_millions: u64,
    /// Threads in the multi-thread run (one per logical core).
    pub threads: usize,
    /// Millions of operations per second, one thread.
    pub single_mops: u64,
    /// Millions of operations per second, all threads together.
    pub multi_mops: u64,
    pub single_ms: u64,
    pub multi_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Ram {
    pub total_mb: Option<u64>,
    pub available_mb: Option<u64>,
    pub buffer_mb: u64,
    /// Memory copy speed over a buffer of `buffer_mb`.
    pub copy_mb_s: Option<u64>,
    pub copy_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Disk {
    pub total_gb: Option<u64>,
    pub free_gb: Option<u64>,
    pub bench_mb: u64,
    pub small_files: u64,
    /// Sequential write, flushed to disk before the clock stops.
    pub write_mb_s: Option<u64>,
    /// Sequential read straight after the write, so mostly from the page
    /// cache: an upper bound, not the device's read speed.
    pub read_mb_s: Option<u64>,
    /// Create, read and remove small files: the metadata speed a worktree
    /// checkout lives on.
    pub small_files_per_s: Option<u64>,
    pub write_ms: u64,
    pub read_ms: u64,
    pub small_files_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GpuDevice {
    pub name: String,
    /// `None` when the tool does not say (Apple GPUs share system memory).
    pub memory_mb: Option<u64>,
    pub driver: Option<String>,
    /// `nvidia`, `amd`, `apple`, `intel` or `unknown`.
    pub vendor: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Gpu {
    pub detected: bool,
    pub count: usize,
    pub devices: Vec<GpuDevice>,
    pub total_memory_mb: u64,
    /// Always false for now: GPUs are detected, not benchmarked.
    pub benchmarked: bool,
    /// What was found and how, in words.
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LanInterface {
    pub name: String,
    pub ip: String,
    pub prefix_len: u8,
    pub network_cidr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Hardware {
    pub os: String,
    pub arch: String,
    pub cpu: Cpu,
    pub ram: Ram,
    pub disk: Disk,
    pub gpu: Gpu,
    // `skip_serializing_if` keeps an empty list out of the JSON, so reports
    // written before s51 (no `lan` key) still seal over their re-serialized
    // form.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan: Vec<LanInterface>,
}

// ---- parsers ---------------------------------------------------------

/// `/proc/meminfo` to (total, available) in MiB.
pub fn parse_meminfo(text: &str) -> (Option<u64>, Option<u64>) {
    let kb = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse::<u64>().ok())
            .map(|k| k / 1024)
    };
    (kb("MemTotal:"), kb("MemAvailable:"))
}

/// `/proc/cpuinfo` to (model name, physical cores). Physical cores are the
/// distinct (physical id, core id) pairs; `None` when the file has none.
pub fn parse_cpuinfo(text: &str) -> (Option<String>, Option<usize>) {
    let mut model = None;
    let mut pairs = std::collections::BTreeSet::new();
    let (mut phys, mut core) = (String::from("0"), None::<String>);
    for line in text.lines().chain(std::iter::once("")) {
        if line.trim().is_empty() {
            if let Some(c) = core.take() {
                pairs.insert((phys.clone(), c));
            }
            phys = "0".into();
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "model name" if model.is_none() => model = Some(v.to_owned()),
            "physical id" => phys = v.to_owned(),
            "core id" => core = Some(v.to_owned()),
            _ => {}
        }
    }
    (model, (!pairs.is_empty()).then_some(pairs.len()))
}

/// `df -Pk` to (total KiB, available KiB) of the first filesystem line.
pub fn parse_df(text: &str) -> Option<(u64, u64)> {
    text.lines().skip(1).find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 4 {
            return None;
        }
        Some((f[1].parse().ok()?, f[3].parse().ok()?))
    })
}

// ---- the non-benchmarking probe (GH-149) ------------------------------

/// The CPU capacity, without a benchmark: the model name and the core
/// counts.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SystemCpu {
    pub model: Option<String>,
    pub logical_cores: usize,
    pub physical_cores: Option<usize>,
}

/// The RAM capacity, without a benchmark: total and available in MiB.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SystemRam {
    pub total_mib: Option<u64>,
    pub available_mib: Option<u64>,
}

/// The disk capacity of the filesystem holding the probed directory,
/// without a benchmark: total and free in GiB.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SystemDisk {
    pub total_gib: Option<u64>,
    pub free_gib: Option<u64>,
}

/// The system state the health probe reports
/// (specs/health-observability.md): the CPU, RAM and disk capacity, read
/// without any benchmark and without any clock, so the `no_timers` guard
/// stays green.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SystemState {
    pub cpu: SystemCpu,
    pub ram: SystemRam,
    pub disk: SystemDisk,
}

/// The system state on the machine serving `dir`: the model and the core
/// counts from `/proc/cpuinfo`, the RAM from `/proc/meminfo`, and the
/// disk of the filesystem holding `dir` from `df -Pk`. A missing or
/// unreadable source leaves its fields `None` (the logical core count
/// falls back to 1), never an error.
pub fn system_state(dir: &Path) -> SystemState {
    let (model, physical) = fs::read_to_string("/proc/cpuinfo")
        .map(|t| parse_cpuinfo(&t))
        .unwrap_or((None, None));
    let logical = std::thread::available_parallelism().map_or(1, usize::from);
    let (total, available) = fs::read_to_string("/proc/meminfo")
        .map(|t| parse_meminfo(&t))
        .unwrap_or((None, None));
    let space = stdout_of("df", &["-Pk", &dir.to_string_lossy()])
        .and_then(|t| parse_df(&t))
        .map(|(t, a)| (t / (1024 * 1024), a / (1024 * 1024)));
    SystemState {
        cpu: SystemCpu {
            model,
            logical_cores: logical,
            physical_cores: physical,
        },
        ram: SystemRam {
            total_mib: total,
            available_mib: available,
        },
        disk: SystemDisk {
            total_gib: space.map(|s| s.0),
            free_gib: space.map(|s| s.1),
        },
    }
}

// ---- LAN interfaces (s51) --------------------------------------------

/// A dotted-quad IPv4 address to its 32-bit value.
pub fn parse_ipv4(s: &str) -> Option<u32> {
    let mut n = 0u32;
    let mut octets = 0usize;
    for part in s.split('.') {
        let o: u32 = part.parse().ok()?;
        if o > 255 {
            return None;
        }
        n = (n << 8) | o;
        octets += 1;
    }
    (octets == 4).then_some(n)
}

/// A 32-bit value to its dotted-quad IPv4 address.
pub fn format_ipv4(n: u32) -> String {
    format!(
        "{}.{}.{}.{}",
        n >> 24,
        (n >> 16) & 0xff,
        (n >> 8) & 0xff,
        n & 0xff
    )
}

/// The network address of `ip` with the top `prefix` bits kept.
pub fn network_of(ip: u32, prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        ip & (0xFFFF_FFFF_u32 << (32 - prefix as u32))
    }
}

/// The usable host count of a subnet: `/32` is its one address, `/31`
/// both, and anything wider excludes the network and broadcast.
pub fn subnet_host_count(prefix: u8) -> u64 {
    match prefix {
        32 => 1,
        31 => 2,
        p => (1u64 << (32 - p)) - 2,
    }
}

/// `ip -4 -o addr show` to the non-loopback interfaces: the name, the
/// IPv4 address, its prefix length and the network it sits in.
pub fn parse_ip_addr_output(text: &str) -> Vec<LanInterface> {
    let mut out = Vec::new();
    for line in text.lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        // `<ifindex>: <ifname> inet <addr>/<prefix> ...`
        let Some((name, rest)) = t.split_first().and_then(|(_, r)| r.split_first()) else {
            continue;
        };
        if *name == "lo" || *name == "lo0" {
            continue;
        }
        let Some(i) = rest.iter().position(|w| *w == "inet") else {
            continue;
        };
        let Some(addr) = rest.get(i + 1) else {
            continue;
        };
        let Some((ip, prefix)) = addr.split_once('/') else {
            continue;
        };
        let Some(ip_n) = parse_ipv4(ip) else {
            continue;
        };
        if ip_n >> 24 == 127 {
            continue;
        }
        let Some(prefix) = prefix.parse::<u8>().ok().filter(|p| *p <= 32) else {
            continue;
        };
        let net = network_of(ip_n, prefix);
        out.push(LanInterface {
            name: (*name).to_owned(),
            ip: ip.to_owned(),
            prefix_len: prefix,
            network_cidr: format!("{}/{}", format_ipv4(net), prefix),
        });
    }
    out
}

/// A netmask in hex (`0xffffff00`) or dotted-quad (`255.255.255.0`) form
/// to its prefix length.
fn mask_prefix(mask: &str) -> Option<u8> {
    let n = if let Some(hex) = mask.strip_prefix("0x") {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        parse_ipv4(mask)?
    };
    Some(n.count_ones() as u8)
}

/// `ifconfig` (Linux, BSD, macOS) to the non-loopback interfaces: the
/// `inet` address with its netmask as a prefix length.
pub fn parse_ifconfig_output(text: &str) -> Vec<LanInterface> {
    let mut out = Vec::new();
    let mut name: Option<String> = None;
    for line in text.lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        if let Some(first) = t.first() {
            if first.ends_with(':') && t.iter().any(|w| w.starts_with("flags=")) {
                name = Some(first.trim_end_matches(':').to_owned());
                continue;
            }
        }
        let Some(name) = name.clone() else {
            continue;
        };
        if name == "lo" || name == "lo0" {
            continue;
        }
        // `inet <addr> netmask <mask> ...`
        let Some(i) = t.iter().position(|w| *w == "inet") else {
            continue;
        };
        let (Some(ip), Some(kw), Some(mask)) = (t.get(i + 1), t.get(i + 2), t.get(i + 3)) else {
            continue;
        };
        if *kw != "netmask" {
            continue;
        }
        let Some(ip_n) = parse_ipv4(ip) else {
            continue;
        };
        if ip_n >> 24 == 127 {
            continue;
        }
        let Some(prefix) = mask_prefix(mask) else {
            continue;
        };
        let net = network_of(ip_n, prefix);
        out.push(LanInterface {
            name,
            ip: (*ip).to_owned(),
            prefix_len: prefix,
            network_cidr: format!("{}/{}", format_ipv4(net), prefix),
        });
    }
    out
}

/// The non-loopback LAN interfaces of this machine: `ip -4 -o addr show`
/// where it exists, `ifconfig` where it does not; empty when neither
/// reports any.
pub fn detect_lan_interfaces() -> Vec<LanInterface> {
    if let Some(t) = stdout_of("ip", &["-4", "-o", "addr", "show"]) {
        let v = parse_ip_addr_output(&t);
        if !v.is_empty() {
            return v;
        }
    }
    stdout_of("ifconfig", &[])
        .map(|t| parse_ifconfig_output(&t))
        .unwrap_or_default()
}

fn vendor_of(name: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    if n.contains("nvidia") || n.contains("geforce") || n.contains("rtx") {
        "nvidia"
    } else if n.contains("apple") {
        "apple"
    } else if n.contains("amd") || n.contains("radeon") {
        "amd"
    } else if n.contains("intel") {
        "intel"
    } else {
        "unknown"
    }
}

/// `nvidia-smi --query-gpu=name,memory.total,driver_version
/// --format=csv,noheader,nounits`. Lines that are not CSV (an error
/// message) are ignored.
pub fn parse_nvidia_smi(text: &str) -> Vec<GpuDevice> {
    text.lines()
        .filter_map(|l| {
            let p: Vec<&str> = l.split(',').map(str::trim).collect();
            if p.len() < 2 || p[0].is_empty() {
                return None;
            }
            Some(GpuDevice {
                name: p[0].to_owned(),
                memory_mb: p[1].parse().ok(),
                driver: p.get(2).filter(|d| !d.is_empty()).map(|d| (*d).to_owned()),
                vendor: "nvidia".into(),
            })
        })
        .collect()
}

/// macOS `system_profiler SPDisplaysDataType`.
pub fn parse_system_profiler(text: &str) -> Vec<GpuDevice> {
    let mut out: Vec<GpuDevice> = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if let Some(name) = l.strip_prefix("Chipset Model:") {
            let name = name.trim().to_owned();
            out.push(GpuDevice {
                vendor: vendor_of(&name).into(),
                name,
                memory_mb: None,
                driver: None,
            });
        } else if l.starts_with("VRAM") {
            let Some((_, v)) = l.split_once(':') else {
                continue;
            };
            let mut it = v.split_whitespace();
            let n = it.next().and_then(|n| n.parse::<u64>().ok());
            let mb = match (n, it.next()) {
                (Some(n), Some("GB")) => Some(n * 1024),
                (Some(n), Some("MB")) => Some(n),
                _ => None,
            };
            if let Some(d) = out.last_mut() {
                d.memory_mb = mb;
            }
        }
    }
    out
}

/// `lspci` display adapters, by name.
pub fn parse_lspci(text: &str) -> Vec<String> {
    const CLASSES: [&str; 3] = [
        "VGA compatible controller",
        "3D controller",
        "Display controller",
    ];
    text.lines()
        .filter_map(|l| {
            CLASSES.iter().find_map(|c| {
                let key = format!("{c}: ");
                l.find(&key).map(|i| l[i + key.len()..].trim().to_owned())
            })
        })
        .collect()
}

// ---- detection -------------------------------------------------------

fn stdout_of(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

const NOT_BENCHMARKED: &str =
    "the GPU is detected, not benchmarked (there is no GPU compute benchmark yet); \
     only its capacity is used";

/// Look for a GPU: NVIDIA through `nvidia-smi`, then Apple/AMD through
/// `system_profiler`. Display adapters that `lspci` sees but no runtime
/// reports are named in the note and not counted.
pub fn detect_gpu(cfg: &Config) -> Gpu {
    let found = |devices: Vec<GpuDevice>, via: &str| {
        let total: u64 = devices.iter().filter_map(|d| d.memory_mb).sum();
        let names: Vec<&str> = devices.iter().map(|d| d.name.as_str()).collect();
        Gpu {
            detected: true,
            count: devices.len(),
            total_memory_mb: total,
            benchmarked: false,
            note: format!(
                "{} GPU(s) detected through {via}: {}; {NOT_BENCHMARKED}",
                devices.len(),
                names.join(", ")
            ),
            devices,
        }
    };
    if let Some(t) = stdout_of(
        cfg.tools.nvidia_smi(),
        &[
            "--query-gpu=name,memory.total,driver_version",
            "--format=csv,noheader,nounits",
        ],
    ) {
        let d = parse_nvidia_smi(&t);
        if !d.is_empty() {
            return found(d, "nvidia-smi");
        }
    }
    if let Some(t) = stdout_of(cfg.tools.system_profiler(), &["SPDisplaysDataType"]) {
        let d = parse_system_profiler(&t);
        if !d.is_empty() {
            return found(d, "system_profiler");
        }
    }
    let adapters = stdout_of(cfg.tools.lspci(), &[])
        .map(|t| parse_lspci(&t))
        .unwrap_or_default();
    let mut note = String::from("no GPU detected (nvidia-smi and system_profiler found none)");
    if !adapters.is_empty() {
        note.push_str(&format!(
            "; display adapters seen by lspci but not counted, because no GPU runtime \
             reports them: {}",
            adapters.join(", ")
        ));
    }
    Gpu {
        note,
        ..Gpu::default()
    }
}

// ---- benchmarks ------------------------------------------------------

fn per_second(units: u64, ms: u64) -> u64 {
    units.saturating_mul(1000) / ms.max(1)
}

/// A fixed amount of integer work. `black_box` keeps it from being folded
/// away; the result is returned so the work is not dead code.
fn spin(ops: u64) -> u64 {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    for _ in 0..ops {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        x ^= x >> 29;
    }
    std::hint::black_box(x)
}

/// CPU: `work_millions` million operations on one thread, then the same on
/// every logical core at once.
pub fn bench_cpu(work_millions: u64) -> Cpu {
    let ops = work_millions.max(1).saturating_mul(1_000_000);
    let logical = std::thread::available_parallelism().map_or(1, usize::from);
    let (_, single_ms) = measure(|| spin(ops));
    let (_, multi_ms) = measure(|| {
        std::thread::scope(|s| {
            let hs: Vec<_> = (0..logical).map(|_| s.spawn(|| spin(ops))).collect();
            for h in hs {
                let _ = h.join();
            }
        })
    });
    let (model, physical) = fs::read_to_string("/proc/cpuinfo")
        .map(|t| parse_cpuinfo(&t))
        .unwrap_or((None, None));
    Cpu {
        model: model.or_else(|| {
            stdout_of("sysctl", &["-n", "machdep.cpu.brand_string"]).map(|s| s.trim().to_owned())
        }),
        logical_cores: logical,
        physical_cores: physical,
        work_millions: work_millions.max(1),
        threads: logical,
        single_mops: per_second(work_millions.max(1), single_ms),
        multi_mops: per_second(work_millions.max(1) * logical as u64, multi_ms),
        single_ms,
        multi_ms,
    }
}

/// RAM: total and available from the OS, and the speed of copying a
/// `buffer_mb` buffer (four passes).
pub fn bench_ram(buffer_mb: u64) -> Ram {
    let (total, avail) = fs::read_to_string("/proc/meminfo")
        .map(|t| parse_meminfo(&t))
        .unwrap_or((None, None));
    let total = total.or_else(|| {
        stdout_of("sysctl", &["-n", "hw.memsize"])
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|b| b / (1024 * 1024))
    });
    let buffer_mb = buffer_mb.max(1);
    let len = usize::try_from(buffer_mb * 1024 * 1024).unwrap_or(1 << 20);
    let src = vec![0xA5u8; len];
    const PASSES: u64 = 4;
    let (_, ms) = measure(|| {
        for _ in 0..PASSES {
            let copy = std::hint::black_box(&src).to_vec();
            std::hint::black_box(copy);
        }
    });
    Ram {
        total_mb: total,
        available_mb: avail,
        buffer_mb,
        copy_mb_s: Some(per_second(buffer_mb * PASSES, ms)),
        copy_ms: ms,
    }
}

/// Disk: total and free space where `dir` lives, sequential write and read
/// of `mb` MiB, and `small_files` small files created, read and removed.
/// Everything is made under `dir` and removed again.
pub fn bench_disk(dir: &Path, mb: u64, small_files: u64) -> Result<Disk, String> {
    let io = |what: &'static str| move |e: std::io::Error| format!("disk benchmark: {what}: {e}");
    fs::create_dir_all(dir).map_err(io("cannot create the scratch directory"))?;
    let space = stdout_of("df", &["-Pk", &dir.to_string_lossy()])
        .and_then(|t| parse_df(&t))
        .map(|(t, a)| (t / (1024 * 1024), a / (1024 * 1024)));
    let mb = mb.max(1);
    let big = dir.join("seq.bin");
    let chunk = vec![0x5Au8; 1024 * 1024];

    let (written, write_ms) = measure(|| -> std::io::Result<()> {
        let mut f = fs::File::create(&big)?;
        for _ in 0..mb {
            f.write_all(&chunk)?;
        }
        f.sync_all()
    });
    written.map_err(io("write"))?;

    let (read, read_ms) = measure(|| -> std::io::Result<u64> {
        let mut f = fs::File::open(&big)?;
        let mut buf = vec![0u8; 1024 * 1024];
        let mut n = 0u64;
        loop {
            let k = f.read(&mut buf)?;
            if k == 0 {
                return Ok(n);
            }
            n += k as u64;
        }
    });
    let read = read.map_err(io("read"))?;
    let _ = fs::remove_file(&big);
    if read != mb * 1024 * 1024 {
        return Err(format!(
            "disk benchmark: read back {read} bytes, wrote {}",
            mb * 1024 * 1024
        ));
    }

    let small = dir.join("small");
    let (made, small_ms) = measure(|| -> std::io::Result<()> {
        fs::create_dir_all(&small)?;
        for i in 0..small_files.max(1) {
            let p = small.join(format!("f{i}"));
            fs::write(&p, [b'x'; 1024])?;
            fs::read(&p)?;
            fs::remove_file(&p)?;
        }
        Ok(())
    });
    let _ = fs::remove_dir_all(&small);
    made.map_err(io("small files"))?;
    Ok(Disk {
        total_gb: space.map(|s| s.0),
        free_gb: space.map(|s| s.1),
        bench_mb: mb,
        small_files: small_files.max(1),
        write_mb_s: Some(per_second(mb, write_ms)),
        read_mb_s: Some(per_second(mb, read_ms)),
        small_files_per_s: Some(per_second(small_files.max(1), small_ms)),
        write_ms,
        read_ms,
        small_files_ms: small_ms,
    })
}

/// Benchmark this machine. The disk benchmark runs under `scratch`, which
/// should be on the disk tickets are worked on.
pub fn measure_hardware(cfg: &Config, scratch: &Path) -> Result<Hardware, String> {
    let w = &cfg.wizard;
    Ok(Hardware {
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        cpu: bench_cpu(w.cpu_work_millions()),
        ram: bench_ram(w.ram_buffer_mb()),
        disk: bench_disk(scratch, w.disk_bench_mb(), w.small_files())?,
        gpu: detect_gpu(cfg),
        lan: detect_lan_interfaces(),
    })
}

// ---- the tier --------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Tier {
    /// `cpu-only`, `homelab`, `workstation` or `multi-gpu`.
    pub name: String,
    pub level: u8,
    /// Suggested slots for a coder lane and a grill lane at this tier.
    pub coder_slots: u32,
    pub grill_slots: u32,
    /// The class of local model the GPU can host, as a suggestion.
    pub local_model: String,
    /// Why this tier, and what held the next one back.
    pub reasons: Vec<String>,
    pub warnings: Vec<String>,
    /// How to read the above.
    pub basis: String,
}

/// What a tier needs. A documented default (docs/wizard.md), not measured.
struct Need {
    name: &'static str,
    level: u8,
    gpus: usize,
    vram_mb: u64,
    ram_mb: u64,
    cores: usize,
    coder_slots: u32,
    grill_slots: u32,
    model: &'static str,
}

const GIB: u64 = 1024;

const TIERS: [Need; 3] = [
    Need {
        name: "multi-gpu",
        level: 3,
        gpus: 2,
        vram_mb: 16 * GIB,
        ram_mb: 64 * GIB,
        cores: 16,
        coder_slots: 4,
        grill_slots: 2,
        model: "large local model (70B class, quantised) or several medium ones side by side",
    },
    Need {
        name: "workstation",
        level: 2,
        gpus: 1,
        vram_mb: 16 * GIB,
        ram_mb: 32 * GIB,
        cores: 8,
        coder_slots: 2,
        grill_slots: 1,
        model: "medium local model (14B to 32B class, quantised)",
    },
    Need {
        name: "homelab",
        level: 1,
        gpus: 1,
        vram_mb: 8 * GIB,
        ram_mb: 16 * GIB,
        cores: 4,
        coder_slots: 1,
        grill_slots: 1,
        model: "small local model (up to about 8B, quantised)",
    },
];

/// The level of a tier by name (`cpu-only` 0 up to `multi-gpu` 3).
pub fn tier_level(name: &str) -> Option<u8> {
    match name {
        "cpu-only" => Some(0),
        "homelab" => Some(1),
        "workstation" => Some(2),
        "multi-gpu" => Some(3),
        _ => None,
    }
}

const LOW_DISK_GB: u64 = 20;
const SLOW_WRITE_MB_S: u64 = 50;
const LOW_AVAILABLE_MB: u64 = 4 * GIB;

/// VRAM of the best GPU. An Apple GPU shares system memory, so half of RAM
/// is assumed available to it (a default, stated in the reasons).
fn best_vram_mb(h: &Hardware) -> u64 {
    h.gpu
        .devices
        .iter()
        .map(|d| match (d.memory_mb, d.vendor.as_str()) {
            (Some(m), _) => m,
            (None, "apple") => h.ram.total_mb.unwrap_or(0) / 2,
            (None, _) => 0,
        })
        .max()
        .unwrap_or(0)
}

/// The tier this hardware reaches, why, and what held the next one back.
pub fn assign_tier(h: &Hardware) -> Tier {
    let gpus = h.gpu.count;
    let vram = best_vram_mb(h);
    let ram = h.ram.total_mb.unwrap_or(0);
    let cores = h.cpu.logical_cores;
    let gib = |mb: u64| format!("{} GiB", mb / GIB);

    let misses = |n: &Need| -> Vec<String> {
        let mut m = Vec::new();
        if gpus < n.gpus {
            m.push(if gpus == 0 {
                "no GPU detected".to_owned()
            } else {
                format!("{gpus} GPU < {}", n.gpus)
            });
        }
        if gpus >= 1 && vram < n.vram_mb {
            m.push(format!("VRAM {} < {}", gib(vram), gib(n.vram_mb)));
        }
        if ram < n.ram_mb {
            m.push(format!("RAM {} < {}", gib(ram), gib(n.ram_mb)));
        }
        if cores < n.cores {
            m.push(format!("{cores} cores < {}", n.cores));
        }
        m
    };

    let mut reasons = Vec::new();
    let mut reached = None;
    for n in &TIERS {
        let m = misses(n);
        if m.is_empty() {
            reached = Some(n);
            break;
        }
        reasons.push(format!("{} not met: {}", n.name, m.join(", ")));
    }
    let (name, level, coder_slots, grill_slots, model) = match reached {
        Some(n) => (n.name, n.level, n.coder_slots, n.grill_slots, n.model),
        None => (
            "cpu-only",
            0,
            1,
            1,
            "none: use a hosted model, there is no GPU big enough to run one",
        ),
    };
    reasons.push(format!(
        "{name}: {cores} cores, {} RAM, {} GPU(s) with up to {} VRAM",
        gib(ram),
        gpus,
        gib(vram)
    ));

    let mut warnings = Vec::new();
    if let Some(f) = h.disk.free_gb.filter(|f| *f < LOW_DISK_GB) {
        warnings.push(format!(
            "low disk space: {f} GiB free where tickets are worked on (default threshold {LOW_DISK_GB} GiB)"
        ));
    }
    if let Some(w) = h.disk.write_mb_s.filter(|w| *w < SLOW_WRITE_MB_S) {
        warnings.push(format!(
            "slow disk write speed: {w} MB/s (default threshold {SLOW_WRITE_MB_S} MB/s)"
        ));
    }
    if let Some(a) = h.ram.available_mb.filter(|a| *a < LOW_AVAILABLE_MB) {
        warnings.push(format!(
            "low available memory: {} MiB free right now (default threshold {} MiB)",
            a, LOW_AVAILABLE_MB
        ));
    }

    Tier {
        name: name.to_owned(),
        level,
        coder_slots,
        grill_slots,
        local_model: model.to_owned(),
        reasons,
        warnings,
        basis: "The tier thresholds, slot counts and model class are documented defaults \
                (docs/wizard.md), not measured on this machine. The benchmarks report speed; \
                only capacity (cores, RAM, VRAM, GPU count) sets the tier."
            .to_owned(),
    }
}
