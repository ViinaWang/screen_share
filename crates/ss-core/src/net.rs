//! Host address selection for ICE host candidates and share links.

use std::net::{IpAddr, Ipv4Addr};

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct HostAddr {
    pub ip: IpAddr,
    pub interface: String,
    /// Excluded from auto-selection (loopback, link-local, proxy TUN ranges...).
    pub excluded_reason: Option<&'static str>,
}

/// 198.18.0.0/15 (RFC 2544 benchmarking) — used as "fake-IP" range by proxy TUN adapters
/// (Clash/Meta/sing-box). Unreachable from other machines.
fn is_benchmark(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    o[0] == 198 && (o[1] == 18 || o[1] == 19)
}

fn exclusion(ip: IpAddr, iface: &str) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                Some("loopback")
            } else if v4.is_link_local() {
                Some("link-local (no DHCP)")
            } else if is_benchmark(v4) {
                Some("proxy/TUN fake-IP range")
            } else if v4.is_unspecified() || v4.is_broadcast() || v4.is_multicast() {
                Some("not unicast")
            } else if iface.to_ascii_lowercase().contains("vethernet") {
                Some("Hyper-V/WSL virtual switch")
            } else {
                None
            }
        }
        IpAddr::V6(_) => Some("IPv6 (disabled by default)"),
    }
}

/// Preference rank for auto-selection, lower = better (typical LAN ranges first).
fn rank(ip: &IpAddr) -> u8 {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            match (o[0], o[1]) {
                (192, 168) => 0,
                (10, _) => 1,
                (172, 16..=31) => 2,
                (100, 64..=127) => 4, // CGNAT / Tailscale
                _ => 3,
            }
        }
        IpAddr::V6(_) => 9,
    }
}

/// All addresses of the machine with the reason they'd be excluded from auto-selection.
pub fn list_host_addrs() -> Vec<HostAddr> {
    let mut v: Vec<HostAddr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .map(|i| {
            let ip = i.ip();
            HostAddr { excluded_reason: exclusion(ip, &i.name), ip, interface: i.name }
        })
        .collect();
    v.sort_by_key(|h| (h.excluded_reason.is_some(), rank(&h.ip)));
    v
}

/// Addresses used as ICE host candidates: the explicit list if non-empty, else auto-selection.
pub fn select_ips(explicit: &[IpAddr]) -> Vec<IpAddr> {
    if !explicit.is_empty() {
        return explicit.to_vec();
    }
    let mut ips: Vec<IpAddr> =
        list_host_addrs().into_iter().filter(|h| h.excluded_reason.is_none()).map(|h| h.ip).collect();
    ips.dedup();
    ips
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusions() {
        assert!(exclusion("198.18.0.1".parse().unwrap(), "Meta").is_some());
        assert!(exclusion("169.254.3.4".parse().unwrap(), "eth").is_some());
        assert!(exclusion("127.0.0.1".parse().unwrap(), "lo").is_some());
        assert!(exclusion("192.168.1.5".parse().unwrap(), "WLAN").is_none());
        assert!(rank(&"192.168.1.5".parse().unwrap()) < rank(&"10.0.0.1".parse().unwrap()));
    }
}
