//! The LAN network probe (s51): target specs, the LAN spec built from
//! detected interfaces, and a live loopback probe.

use std::net::TcpListener;

use fabricate_core::gui_api;
use fabricate_core::hardware::LanInterface;
use fabricate_core::network_probe::{
    lan_target_spec, parse_targets, probe_targets, service_name_for_port, ProbeTarget,
    DEFAULT_PORTS, MAX_PROBE_HOSTS, PROBE_CONNECT_TIMEOUT,
};

fn default_ports() -> Vec<u16> {
    DEFAULT_PORTS.iter().map(|(p, _)| *p).collect()
}

#[test]
fn a_single_ip_probes_the_default_ports() {
    let v = parse_targets("192.168.1.10", MAX_PROBE_HOSTS).unwrap();
    assert_eq!(
        v,
        vec![ProbeTarget {
            host: "192.168.1.10".to_owned(),
            ports: default_ports(),
        }]
    );
}

#[test]
fn a_host_with_a_port_probes_only_that_port() {
    let v = parse_targets("10.0.0.5:11434", MAX_PROBE_HOSTS).unwrap();
    assert_eq!(
        v,
        vec![ProbeTarget {
            host: "10.0.0.5".to_owned(),
            ports: vec![11434],
        }]
    );
    assert!(parse_targets("10.0.0.5:0", MAX_PROBE_HOSTS).is_err());
    assert!(parse_targets("10.0.0.5:65536", MAX_PROBE_HOSTS).is_err());
    let v = parse_targets("[::1]:8080", MAX_PROBE_HOSTS).unwrap();
    assert_eq!(
        v,
        vec![ProbeTarget {
            host: "[::1]".to_owned(),
            ports: vec![8080],
        }]
    );
}

#[test]
fn a_cidr_expands_to_the_usable_hosts_only() {
    let v = parse_targets("192.168.1.0/30", MAX_PROBE_HOSTS).unwrap();
    assert_eq!(
        v,
        vec![
            ProbeTarget {
                host: "192.168.1.1".to_owned(),
                ports: default_ports(),
            },
            ProbeTarget {
                host: "192.168.1.2".to_owned(),
                ports: default_ports(),
            },
        ]
    );
    // /32 is the one host itself.
    let v = parse_targets("192.168.1.9/32", MAX_PROBE_HOSTS).unwrap();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].host, "192.168.1.9");
}

#[test]
fn an_ip_range_and_its_shorthand_expand_to_every_host() {
    let v = parse_targets("192.168.1.10-192.168.1.12", MAX_PROBE_HOSTS).unwrap();
    assert_eq!(
        v.iter().map(|t| t.host.as_str()).collect::<Vec<_>>(),
        ["192.168.1.10", "192.168.1.11", "192.168.1.12"]
    );
    let v = parse_targets("192.168.1.10-12", MAX_PROBE_HOSTS).unwrap();
    assert_eq!(
        v.iter().map(|t| t.host.as_str()).collect::<Vec<_>>(),
        ["192.168.1.10", "192.168.1.11", "192.168.1.12"]
    );
}

#[test]
fn a_comma_and_newline_list_is_trimmed_and_deduplicated() {
    let v = parse_targets(
        " 192.168.1.10 , 192.168.1.11 \n 192.168.1.10 , 192.168.1.12:8080\n",
        MAX_PROBE_HOSTS,
    )
    .unwrap();
    assert_eq!(
        v.iter().map(|t| t.host.as_str()).collect::<Vec<_>>(),
        ["192.168.1.10", "192.168.1.11", "192.168.1.12"]
    );
    // The repeated host keeps its ports in first-seen order, deduplicated.
    assert_eq!(v[0].ports, default_ports());
    assert_eq!(v[2].ports, vec![8080]);
}

#[test]
fn an_oversized_cidr_is_rejected_before_any_allocation() {
    let e = parse_targets("10.0.0.0/8", MAX_PROBE_HOSTS).unwrap_err();
    assert!(e.contains("host limit"), "{e}");
    // A range past the limit is rejected the same way.
    let e = parse_targets("192.168.1.1-192.168.2.10", MAX_PROBE_HOSTS).unwrap_err();
    assert!(e.contains("host limit"), "{e}");
    // The total unique host count is enforced across segments.
    assert!(parse_targets("192.168.1.1,192.168.1.2,192.168.1.3", 2).is_err());
}

#[test]
fn an_invalid_range_is_rejected() {
    let e = parse_targets("192.168.1.20-192.168.1.10", MAX_PROBE_HOSTS).unwrap_err();
    assert!(e.contains("starts after it ends"), "{e}");
    assert!(parse_targets("", MAX_PROBE_HOSTS).is_err());
    assert!(parse_targets(" , \n ", MAX_PROBE_HOSTS).is_err());
}

#[test]
fn the_lan_spec_clamps_wide_subnets_to_the_hosts_own_24() {
    let lan = vec![
        LanInterface {
            name: "eth0".to_owned(),
            ip: "10.20.30.40".to_owned(),
            prefix_len: 16,
            network_cidr: "10.20.0.0/16".to_owned(),
        },
        LanInterface {
            name: "eth1".to_owned(),
            ip: "192.168.7.9".to_owned(),
            prefix_len: 24,
            network_cidr: "192.168.7.0/24".to_owned(),
        },
    ];
    let spec = lan_target_spec(&lan, MAX_PROBE_HOSTS).unwrap();
    assert_eq!(spec, "10.20.30.0/24,192.168.7.0/24");
    assert!(lan_target_spec(&[], MAX_PROBE_HOSTS).is_none());
    // The spec must stay parseable under the limit it was built for.
    assert!(parse_targets(&spec, MAX_PROBE_HOSTS).is_ok());
}

#[test]
fn a_listening_loopback_port_is_reported_reachable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let v = gui_api::probe_network(Some(&format!("127.0.0.1:{port}")), false).unwrap();
    assert_eq!(v["hosts_scanned"], 1);
    assert_eq!(v["ports_probed"], 1);
    let reachable = v["reachable"].as_array().unwrap();
    assert_eq!(reachable.len(), 1);
    assert_eq!(reachable[0]["host"], "127.0.0.1");
    assert_eq!(reachable[0]["port"], port);
    assert_eq!(reachable[0]["service"], service_name_for_port(port));
}

#[test]
fn a_closed_loopback_port_is_not_reported() {
    // Bind and drop to get a port that is closed again.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let report = probe_targets(
        &[ProbeTarget {
            host: "127.0.0.1".to_owned(),
            ports: vec![port],
        }],
        PROBE_CONNECT_TIMEOUT,
    );
    assert_eq!(report.hosts_scanned, 1);
    assert_eq!(report.ports_probed, 1);
    assert!(report.reachable.is_empty());
}
