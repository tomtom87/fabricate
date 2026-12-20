#![cfg(unix)]
//! Hardware detection and benchmarks (M3): CPU, RAM, disk and GPU, and the
//! tier assigned from them. Parsers are tested on sample text; the
//! benchmarks run for real on small workloads in temp dirs.

mod common;
use common::script;

use fabricate_core::config::Config;
use fabricate_core::hardware::{
    self, assign_tier, Cpu, Disk, Gpu, GpuDevice, Hardware, LanInterface, Ram,
};

#[test]
fn meminfo_gives_total_and_available_in_mib() {
    let t =
        "MemTotal:       16384000 kB\nMemFree:         1000000 kB\nMemAvailable:    8192000 kB\n";
    assert_eq!(hardware::parse_meminfo(t), (Some(16000), Some(8000)));
    assert_eq!(hardware::parse_meminfo("nothing"), (None, None));
}

#[test]
fn cpuinfo_gives_the_model_and_counts_physical_cores_not_threads() {
    let mut t = String::new();
    for (p, core) in [(0, 0), (1, 0), (2, 1), (3, 1)] {
        t.push_str(&format!(
            "processor\t: {p}\nmodel name\t: Test CPU @ 3.00GHz\nphysical id\t: 0\ncore id\t\t: {core}\n\n"
        ));
    }
    assert_eq!(
        hardware::parse_cpuinfo(&t),
        (Some("Test CPU @ 3.00GHz".to_owned()), Some(2))
    );
    assert_eq!(hardware::parse_cpuinfo(""), (None, None));
}

#[test]
fn df_gives_total_and_available_kib() {
    let t = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n/dev/sda1        102400000  51200000  51200000      50% /\n";
    assert_eq!(hardware::parse_df(t), Some((102_400_000, 51_200_000)));
    assert_eq!(hardware::parse_df("garbage"), None);
}

#[test]
fn nvidia_smi_csv_gives_each_gpu() {
    let t =
        "NVIDIA GeForce RTX 3090, 24576, 550.54.14\nNVIDIA GeForce RTX 3090, 24576, 550.54.14\n";
    let d = hardware::parse_nvidia_smi(t);
    assert_eq!(d.len(), 2);
    assert_eq!(d[0].name, "NVIDIA GeForce RTX 3090");
    assert_eq!(d[0].memory_mb, Some(24576));
    assert_eq!(d[0].driver.as_deref(), Some("550.54.14"));
    assert_eq!(d[0].vendor, "nvidia");
    assert!(hardware::parse_nvidia_smi("").is_empty());
    assert!(hardware::parse_nvidia_smi("No devices were found").is_empty());
}

#[test]
fn macos_system_profiler_gives_apple_and_discrete_gpus() {
    let t = "Graphics/Displays:\n\n    Apple M2 Pro:\n\n      Chipset Model: Apple M2 Pro\n      Type: GPU\n      Total Number of Cores: 19\n      Vendor: Apple (0x106b)\n\n    AMD Radeon Pro 5500M:\n\n      Chipset Model: AMD Radeon Pro 5500M\n      VRAM (Total): 8 GB\n      Vendor: AMD (0x1002)\n";
    let d = hardware::parse_system_profiler(t);
    assert_eq!(d.len(), 2);
    assert_eq!(
        (d[0].name.as_str(), d[0].memory_mb, d[0].vendor.as_str()),
        ("Apple M2 Pro", None, "apple")
    );
    assert_eq!(
        (d[1].name.as_str(), d[1].memory_mb, d[1].vendor.as_str()),
        ("AMD Radeon Pro 5500M", Some(8192), "amd")
    );
}

#[test]
fn lspci_lists_display_adapters_only() {
    let t = "00:02.0 VGA compatible controller: Intel Corporation UHD Graphics 630\n00:1f.3 Audio device: Intel Corporation Cannon Lake\n01:00.0 3D controller: NVIDIA Corporation GP107 [GeForce GTX 1050]\n";
    assert_eq!(
        hardware::parse_lspci(t),
        vec![
            "Intel Corporation UHD Graphics 630".to_owned(),
            "NVIDIA Corporation GP107 [GeForce GTX 1050]".to_owned()
        ]
    );
}

#[test]
fn ip_addr_output_gives_the_lan_interfaces_and_skips_loopback() {
    let t = "1: lo    inet 127.0.0.1/8 scope host lo\\\n\
             \tvalid_lft forever preferred_lft forever\n\
             2: eth0    inet 192.168.1.42/24 brd 192.168.1.255 scope global eth0\\\n\
             \tvalid_lft forever preferred_lft forever\n";
    let v = hardware::parse_ip_addr_output(t);
    assert_eq!(
        v,
        vec![LanInterface {
            name: "eth0".to_owned(),
            ip: "192.168.1.42".to_owned(),
            prefix_len: 24,
            network_cidr: "192.168.1.0/24".to_owned(),
        }]
    );
    assert!(hardware::parse_ip_addr_output("").is_empty());
}

#[test]
fn ifconfig_output_gives_the_lan_interfaces_and_skips_loopback() {
    let t = "lo0: flags=8049<UP,LOOPBACK,RUNNING,MULTICAST> mtu 16384\n\
             \tinet 127.0.0.1 netmask 0xff000000\n\
             en0: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500\n\
             \tinet 192.168.1.42 netmask 0xffffff00 broadcast 192.168.1.255\n\
             \tether 3a:4b:5c:6d:7e:8f\n";
    let v = hardware::parse_ifconfig_output(t);
    assert_eq!(
        v,
        vec![LanInterface {
            name: "en0".to_owned(),
            ip: "192.168.1.42".to_owned(),
            prefix_len: 24,
            network_cidr: "192.168.1.0/24".to_owned(),
        }]
    );
    // The dotted-quad netmask form parses to the same prefix.
    let v = hardware::parse_ifconfig_output(
        "eth0: flags=4163<UP,BROADCAST,RUNNING,MULTICAST>  mtu 1500\n\
         \tinet 10.1.2.3  netmask 255.255.255.0  broadcast 10.1.2.255\n",
    );
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].prefix_len, 24);
    assert_eq!(v[0].network_cidr, "10.1.2.0/24");
}

#[test]
fn an_empty_lan_list_is_omitted_from_the_json_and_a_missing_lan_reads_as_empty() {
    // Reports written before s51 have no `lan` key; an empty list must
    // serialize without one, or the seal of such a report no longer matches.
    let v = serde_json::to_value(Hardware::default()).unwrap();
    assert!(
        !v.as_object().unwrap().contains_key("lan"),
        "an empty lan list must not appear in the JSON: {v}"
    );

    let h = Hardware {
        lan: vec![LanInterface {
            name: "eth0".to_owned(),
            ip: "192.168.1.42".to_owned(),
            prefix_len: 24,
            network_cidr: "192.168.1.0/24".to_owned(),
        }],
        ..Hardware::default()
    };
    let v = serde_json::to_value(&h).unwrap();
    assert_eq!(
        v["lan"].as_array().map(Vec::len),
        Some(1),
        "a non-empty lan list must stay in the JSON: {v}"
    );

    // JSON without a `lan` key deserializes to an empty list.
    let mut o = serde_json::to_value(Hardware::default())
        .unwrap()
        .as_object()
        .unwrap()
        .clone();
    o.remove("lan");
    let h: Hardware = serde_json::from_value(serde_json::Value::Object(o)).unwrap();
    assert!(h.lan.is_empty());
}

fn cfg(tools: &str) -> Config {
    Config::from_toml_str(&format!(
        "[factory]\nname=\"hw\"\nstate_root=\"s\"\n[tools]\n{tools}\n"
    ))
    .unwrap()
}

#[test]
fn gpus_are_detected_through_nvidia_smi() {
    let d = tempfile::tempdir().unwrap();
    let smi = script(
        d.path(),
        "nvidia-smi",
        "echo 'NVIDIA A100, 40960, 535.1'; echo 'NVIDIA A100, 40960, 535.1'",
    );
    let gpu = hardware::detect_gpu(&cfg(&format!("nvidia_smi = \"{}\"", smi.display())));
    assert!(gpu.detected);
    assert_eq!((gpu.count, gpu.total_memory_mb), (2, 81920));
    assert!(
        !gpu.benchmarked,
        "there is no GPU benchmark yet, and it says so"
    );
    assert!(gpu.note.contains("not benchmarked"), "{}", gpu.note);
}

#[test]
fn a_machine_with_no_gpu_says_so_and_names_any_display_adapter() {
    let d = tempfile::tempdir().unwrap();
    let missing = d.path().join("nope");
    let none = hardware::detect_gpu(&cfg(&format!(
        "nvidia_smi = \"{m}\"\nlspci = \"{m}\"\nsystem_profiler = \"{m}\"",
        m = missing.display()
    )));
    assert!(!none.detected);
    assert_eq!((none.count, none.total_memory_mb), (0, 0));
    assert!(none.note.contains("no GPU detected"), "{}", none.note);

    let broken = script(d.path(), "smi", "echo 'NVIDIA-SMI has failed' >&2; exit 9");
    let lspci = script(
        d.path(),
        "lspci",
        "echo '00:02.0 VGA compatible controller: Intel Corporation UHD Graphics 630'",
    );
    let some = hardware::detect_gpu(&cfg(&format!(
        "nvidia_smi = \"{}\"\nlspci = \"{}\"\nsystem_profiler = \"{}\"",
        broken.display(),
        lspci.display(),
        missing.display()
    )));
    assert!(!some.detected);
    assert!(
        some.note.contains("no GPU detected") && some.note.contains("UHD Graphics 630"),
        "{}",
        some.note
    );
}

#[test]
fn the_benchmarks_run_on_small_workloads_and_clean_up() {
    let d = tempfile::tempdir().unwrap();
    let cpu = hardware::bench_cpu(2);
    assert!(cpu.logical_cores >= 1);
    assert_eq!(cpu.threads, cpu.logical_cores);
    assert!(cpu.single_mops > 0 && cpu.multi_mops > 0, "{cpu:?}");
    assert_eq!(cpu.work_millions, 2);

    let ram = hardware::bench_ram(8);
    assert!(ram.copy_mb_s.unwrap() > 0 && ram.buffer_mb == 8, "{ram:?}");
    assert!(ram.total_mb.unwrap() > 0, "{ram:?}");

    let scratch = d.path().join("scratch");
    let disk = hardware::bench_disk(&scratch, 4, 50).unwrap();
    assert!(
        disk.write_mb_s.unwrap() > 0 && disk.read_mb_s.unwrap() > 0,
        "{disk:?}"
    );
    assert!(disk.small_files_per_s.unwrap() > 0, "{disk:?}");
    assert!(
        disk.total_gb.unwrap() > 0 && disk.free_gb.is_some(),
        "{disk:?}"
    );
    assert_eq!((disk.bench_mb, disk.small_files), (4, 50));
    assert!(!scratch.exists() || std::fs::read_dir(&scratch).unwrap().next().is_none());
}

// ---- tiers ----------------------------------------------------------

fn hw(cores: usize, ram_mb: u64, vram_mb: &[u64], free_gb: u64) -> Hardware {
    Hardware {
        cpu: Cpu {
            logical_cores: cores,
            ..Cpu::default()
        },
        ram: Ram {
            total_mb: Some(ram_mb),
            available_mb: Some(ram_mb / 2),
            ..Ram::default()
        },
        disk: Disk {
            free_gb: Some(free_gb),
            write_mb_s: Some(500),
            ..Disk::default()
        },
        gpu: Gpu {
            detected: !vram_mb.is_empty(),
            count: vram_mb.len(),
            devices: vram_mb
                .iter()
                .map(|m| GpuDevice {
                    name: "gpu".into(),
                    memory_mb: Some(*m),
                    driver: None,
                    vendor: "nvidia".into(),
                })
                .collect(),
            total_memory_mb: vram_mb.iter().sum(),
            ..Gpu::default()
        },
        ..Hardware::default()
    }
}

const GIB: u64 = 1024;

#[test]
fn tiers_follow_documented_default_rules() {
    let t = assign_tier(&hw(16, 16 * GIB, &[], 500));
    assert_eq!((t.name.as_str(), t.level), ("cpu-only", 0));
    let t = assign_tier(&hw(8, 32 * GIB, &[12 * GIB], 500));
    assert_eq!((t.name.as_str(), t.level), ("homelab", 1));
    let t = assign_tier(&hw(16, 64 * GIB, &[24 * GIB], 500));
    assert_eq!((t.name.as_str(), t.level), ("workstation", 2));
    let t = assign_tier(&hw(32, 128 * GIB, &[24 * GIB, 24 * GIB], 2000));
    assert_eq!((t.name.as_str(), t.level), ("multi-gpu", 3));
}

#[test]
fn a_tier_needs_everything_not_just_the_gpu_and_says_what_held_it_back() {
    // A big GPU on a small machine is a homelab at best, and the reason says why.
    let t = assign_tier(&hw(4, 16 * GIB, &[24 * GIB], 500));
    assert_eq!(t.name, "homelab");
    assert!(
        t.reasons
            .iter()
            .any(|r| r.contains("workstation") && r.contains("RAM")),
        "{:?}",
        t.reasons
    );
    // A GPU below the homelab VRAM floor is CPU-only.
    let t = assign_tier(&hw(16, 64 * GIB, &[4 * GIB], 500));
    assert_eq!(t.name, "cpu-only");
    assert!(
        t.reasons.iter().any(|r| r.contains("VRAM")),
        "{:?}",
        t.reasons
    );
    // Two GPUs but little RAM is not multi-gpu.
    let t = assign_tier(&hw(16, 32 * GIB, &[24 * GIB, 24 * GIB], 500));
    assert_eq!(t.name, "workstation");
}

#[test]
fn a_tier_recommends_lane_slots_and_a_model_class_labelled_as_defaults() {
    let t = assign_tier(&hw(8, 32 * GIB, &[12 * GIB], 500));
    assert_eq!(t.coder_slots, 1);
    assert!(t.local_model.contains("small"), "{}", t.local_model);
    let t = assign_tier(&hw(32, 128 * GIB, &[24 * GIB, 24 * GIB], 2000));
    assert!(t.coder_slots >= 2);
    for tier in [assign_tier(&hw(2, 4 * GIB, &[], 10)), t] {
        assert!(
            tier.basis.contains("default") && tier.basis.contains("not measured"),
            "{}",
            tier.basis
        );
    }
}

#[test]
fn warnings_flag_low_disk_memory_and_slow_writes_by_documented_defaults() {
    let mut h = hw(8, 32 * GIB, &[12 * GIB], 500);
    assert!(assign_tier(&h).warnings.is_empty());
    h.disk.free_gb = Some(5);
    h.disk.write_mb_s = Some(20);
    h.ram.available_mb = Some(2 * GIB);
    let w = assign_tier(&h).warnings.join("\n");
    assert!(
        w.contains("disk space") && w.contains("write speed") && w.contains("available memory"),
        "{w}"
    );
}
