//! LAN network probe (s51): which hosts on the local network answer on
//! the ports Fabricate and its model runtimes listen on.
//!
//! Targets are spelled out (a host, a `host:port`, a CIDR or a range) or
//! derived from the detected LAN interfaces; the probe connects to each
//! (host, port) with a bounded thread pool and a socket-boundary connect
//! timeout (docs/RULES.md §1) and reports what answered.

use std::collections::VecDeque;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::hardware::{format_ipv4, network_of, parse_ipv4, subnet_host_count, LanInterface};

/// The most hosts one probe may name, so a fat subnet cannot fan out
/// unbounded.
pub const MAX_PROBE_HOSTS: usize = 512;

/// How long one connect may take before the host is counted unreachable:
/// the socket-boundary connect timeout (docs/RULES.md §1).
pub const PROBE_CONNECT_TIMEOUT: Duration = Duration::new(0, 250_000_000);

/// The ports probed when a target names no port of its own.
pub const DEFAULT_PORTS: &[(u16, &str)] = &[
    (7742, "fabricate-daemon"),
    (11434, "ollama"),
    (8000, "openai-compat"),
    (8080, "llama-server"),
];

/// The service a default port is known for, `unknown` otherwise.
pub fn service_name_for_port(port: u16) -> &'static str {
    DEFAULT_PORTS
        .iter()
        .find(|(p, _)| *p == port)
        .map(|(_, n)| *n)
        .unwrap_or("unknown")
}

/// One probe target: a host and the ports to try on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeTarget {
    pub host: String,
    pub ports: Vec<u16>,
}

/// One (host, port) that answered the connect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReachableService {
    pub host: String,
    pub port: u16,
    pub service: String,
}

/// The report of one probe run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkProbeReport {
    pub hosts_scanned: usize,
    pub ports_probed: usize,
    pub reachable: Vec<ReachableService>,
    pub lan_interfaces: Vec<LanInterface>,
    pub note: Option<String>,
}

fn default_ports() -> Vec<u16> {
    DEFAULT_PORTS.iter().map(|(p, _)| *p).collect()
}

/// A segment that names no port of its own probes every default port.
fn expand_single(seg: &str) -> Result<(Vec<String>, Vec<u16>), String> {
    // A bracketed IPv6 host carries two colons of its own; a bare one
    // (no brackets) is not a supported port form.
    if seg.matches(':').count() > 1 && !seg.starts_with('[') {
        return Ok((vec![seg.to_owned()], default_ports()));
    }
    if let Some(i) = seg.rfind(':') {
        let (h, p) = (&seg[..i], &seg[i + 1..]);
        if !h.is_empty() && !p.is_empty() {
            let port: u16 = p
                .parse()
                .map_err(|_| format!("'{p}' is not a port number"))?;
            if port == 0 {
                return Err(format!("the port of {seg} is 0; use 1..=65535"));
            }
            return Ok((vec![h.to_owned()], vec![port]));
        }
    }
    Ok((vec![seg.to_owned()], default_ports()))
}

/// `a.b.c.d/prefix` to its hosts: `/32` is the one address, `/31` both,
/// and anything wider the usable addresses (network and broadcast
/// excluded). The count is checked against `max_hosts` before any of
/// them is allocated.
fn expand_cidr(
    seg: &str,
    ip: &str,
    prefix: &str,
    max_hosts: usize,
) -> Result<(Vec<String>, Vec<u16>), String> {
    let ip_n = parse_ipv4(ip).ok_or_else(|| format!("'{ip}' is not an IPv4 address"))?;
    let prefix: u8 = prefix
        .parse()
        .map_err(|_| format!("'{prefix}' is not a prefix length"))?;
    if prefix > 32 {
        return Err(format!("the prefix of {seg} is {prefix}, more than 32"));
    }
    let count = subnet_host_count(prefix);
    if count > max_hosts as u64 {
        return Err(format!(
            "{seg} expands to {count} hosts, more than the {max_hosts} host limit"
        ));
    }
    let net = network_of(ip_n, prefix);
    let hosts: Vec<String> = match prefix {
        32 => vec![format_ipv4(ip_n)],
        31 => vec![format_ipv4(net), format_ipv4(net + 1)],
        _ => (1..=count as u32).map(|i| format_ipv4(net + i)).collect(),
    };
    Ok((hosts, default_ports()))
}

/// `a.b.c.d-e.f.g.h`, or the shorthand `a.b.c.start-end` (octets), to
/// every address in between. A range may name at most the 256 hosts of
/// one `/24` (and never more than `max_hosts`); the span is checked
/// before any of it is allocated.
fn expand_range(
    seg: &str,
    l: &str,
    r: &str,
    max_hosts: usize,
) -> Result<(Vec<String>, Vec<u16>), String> {
    let (l, r) = (l.trim(), r.trim());
    let (start, end) = if r.split('.').count() == 4 {
        let s = parse_ipv4(l).ok_or_else(|| format!("'{l}' is not an IPv4 address"))?;
        let e = parse_ipv4(r).ok_or_else(|| format!("'{r}' is not an IPv4 address"))?;
        (s, e)
    } else {
        // `a.b.c.start-end`: the base is `a.b.c.0`, both ends are octets.
        let parts: Vec<&str> = l.split('.').collect();
        if parts.len() != 4 {
            return Err(format!("'{seg}' is not an IPv4 range"));
        }
        let base = parse_ipv4(&format!("{}.{}.{}.0", parts[0], parts[1], parts[2]))
            .ok_or_else(|| format!("'{l}' is not an IPv4 range start"))?;
        let s: u8 = parts[3]
            .parse()
            .map_err(|_| format!("'{l}' is not an IPv4 range start"))?;
        let e: u8 = r
            .parse()
            .map_err(|_| format!("'{r}' is not a range end octet (0..=255)"))?;
        (base + u32::from(s), base + u32::from(e))
    };
    if start > end {
        return Err(format!("the range {seg} starts after it ends"));
    }
    let limit = 256.min(max_hosts);
    let count = (end - start + 1) as usize;
    if count > limit {
        return Err(format!(
            "{seg} spans {count} hosts, more than the {limit} host limit"
        ));
    }
    let hosts = (start..=end).map(format_ipv4).collect();
    Ok((hosts, default_ports()))
}

/// A target spec to its probe targets. Segments are separated by commas
/// and newlines; a segment is a CIDR, an IPv4 range, or a single host
/// (`host`, `host:port`, `[::1]:port`). Repeated (host, port) probes are
/// dropped, and the total unique host count is checked against
/// `max_hosts`.
pub fn parse_targets(spec: &str, max_hosts: usize) -> Result<Vec<ProbeTarget>, String> {
    let segments: Vec<&str> = spec
        .split([',', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if segments.is_empty() {
        return Err("the target spec is empty; name a host, host:port, CIDR or range".to_owned());
    }
    let mut hosts: Vec<String> = Vec::new();
    let mut pairs: Vec<(String, u16)> = Vec::new();
    for seg in segments {
        let (seg_hosts, ports) = if let Some((ip, prefix)) = seg.split_once('/') {
            expand_cidr(seg, ip, prefix, max_hosts)?
        } else if let Some((l, r)) = seg.split_once('-') {
            expand_range(seg, l, r, max_hosts)?
        } else {
            expand_single(seg)?
        };
        for h in seg_hosts {
            if !hosts.contains(&h) {
                if hosts.len() >= max_hosts {
                    return Err(format!(
                        "the target spec names more than the {max_hosts} host limit"
                    ));
                }
                hosts.push(h.clone());
            }
            for p in &ports {
                if !pairs.iter().any(|(hp, pp)| *hp == h && *pp == *p) {
                    pairs.push((h.clone(), *p));
                }
            }
        }
    }
    Ok(hosts
        .into_iter()
        .map(|h| {
            let ports = pairs
                .iter()
                .filter(|(hp, _)| *hp == h)
                .map(|(_, p)| *p)
                .collect();
            ProbeTarget { host: h, ports }
        })
        .collect())
}

/// The target spec for the detected LAN interfaces: one CIDR per
/// interface, clamped to the host's own `/24` when the subnet is wider,
/// so a LAN scan stays bounded and fast. A subnet with more usable hosts
/// than `max_hosts` is narrowed to a range of `max_hosts` hosts from the
/// first usable address. `None` when there is nothing to scan.
pub fn lan_target_spec(lan: &[LanInterface], max_hosts: usize) -> Option<String> {
    if max_hosts == 0 {
        return None;
    }
    let mut specs = Vec::new();
    for i in lan {
        let ip = parse_ipv4(&i.ip)?;
        let prefix = i.prefix_len.max(24);
        let net = network_of(ip, prefix);
        if subnet_host_count(prefix) <= max_hosts as u64 {
            specs.push(format!("{}/{}", format_ipv4(net), prefix));
        } else {
            let first = net + 1;
            specs.push(format!(
                "{}-{}",
                format_ipv4(first),
                format_ipv4(first + max_hosts as u32 - 1)
            ));
        }
    }
    (!specs.is_empty()).then(|| specs.join(","))
}

/// One (host, port): resolve the name and try each address with the
/// connect timeout; the first answered connect wins.
fn probe_one(host: &str, port: u16, timeout: Duration) -> Option<ReachableService> {
    let addrs = (host, port).to_socket_addrs().ok()?;
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, timeout).is_ok() {
            return Some(ReachableService {
                host: host.to_owned(),
                port,
                service: service_name_for_port(port).to_owned(),
            });
        }
    }
    None
}

/// Probe every (host, port) of the targets with a bounded pool of at
/// most 32 threads pulling from one queue; the report's `reachable` is
/// sorted by (host, port).
pub fn probe_targets(targets: &[ProbeTarget], timeout: Duration) -> NetworkProbeReport {
    let pairs: Vec<(String, u16)> = targets
        .iter()
        .flat_map(|t| t.ports.iter().map(|p| (t.host.clone(), *p)))
        .collect();
    let ports_probed = pairs.len();
    let queue = Arc::new(Mutex::new(VecDeque::from(pairs)));
    let found = Arc::new(Mutex::new(Vec::new()));
    let workers = 32.min(queue.lock().unwrap().len().max(1));
    let mut handles = Vec::new();
    for _ in 0..workers {
        let queue = Arc::clone(&queue);
        let found = Arc::clone(&found);
        handles.push(std::thread::spawn(move || loop {
            let Some((host, port)) = queue.lock().unwrap().pop_front() else {
                break;
            };
            if let Some(reached) = probe_one(&host, port, timeout) {
                found.lock().unwrap().push(reached);
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    let mut reachable = std::mem::take(&mut *found.lock().unwrap());
    reachable.sort_by(|a, b| (a.host.as_str(), a.port).cmp(&(b.host.as_str(), b.port)));
    let hosts_scanned = targets
        .iter()
        .map(|t| t.host.as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    NetworkProbeReport {
        hosts_scanned,
        ports_probed,
        reachable,
        lan_interfaces: Vec::new(),
        note: None,
    }
}
