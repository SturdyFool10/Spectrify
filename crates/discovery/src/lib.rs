//! LAN discovery shared by the network backends: mDNS service browsing, SSDP search, and a UDP broadcast helper.
//!
//! Everything takes a timeout and returns whatever answered by then; an unreachable network, a firewalled multicast group or a missing
//! interface is an empty list, never an error, because "nothing found" is the normal answer on most networks.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::net::UdpSocket;

/// A service found by mDNS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    /// The instance name (`WLED-Kitchen`), unescaped.
    pub name: String,
    pub host: String,
    pub addresses: Vec<IpAddr>,
    pub port: u16,
    pub txt: BTreeMap<String, String>,
}

impl Service {
    /// The address to connect to: IPv4 first, since most lights speak nothing else.
    pub fn address(&self) -> Option<IpAddr> {
        self.addresses.iter().find(|a| a.is_ipv4()).or(self.addresses.first()).copied()
    }
}

/// Browses `service_type` (`_wled._tcp.local.`) for `timeout` and returns every instance that resolved.
pub async fn mdns_browse(service_type: &str, timeout: Duration) -> Vec<Service> {
    let ty = service_type.to_string();
    tokio::task::spawn_blocking(move || {
        let Ok(daemon) = mdns_sd::ServiceDaemon::new() else { return Vec::new() };
        let Ok(rx) = daemon.browse(&ty) else { return Vec::new() };
        let deadline = std::time::Instant::now() + timeout;
        let mut found: Vec<Service> = Vec::new();
        while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(mdns_sd::ServiceEvent::ServiceResolved(r)) => {
                    let s = Service {
                        name: mdns_sd::instance_name_unescaped(r.get_fullname().strip_suffix(&format!(".{}", r.ty_domain)).unwrap_or(r.get_fullname())).to_string(),
                        host: r.get_hostname().trim_end_matches('.').to_string(),
                        addresses: r.get_addresses().iter().map(|a| a.to_ip_addr()).collect(),
                        port: r.get_port(),
                        txt: r.get_properties().iter().map(|p| (p.key().to_string(), p.val_str().to_string())).collect(),
                    };
                    if !found.iter().any(|f| f.name == s.name) {
                        found.push(s);
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        let _ = daemon.shutdown();
        found
    })
    .await
    .unwrap_or_default()
}

/// A device found on the network that cannot be driven until the user pairs or authorises it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub kind: &'static str,
    pub name: String,
    pub host: String,
    pub port: u16,
    /// What the user has to do next.
    pub how_to_pair: &'static str,
}

/// Browses `service_type` and describes each instance as a [`Candidate`] of `kind`.
pub async fn candidates(service_type: &str, kind: &'static str, how_to_pair: &'static str, timeout: Duration) -> Vec<Candidate> {
    mdns_browse(service_type, timeout).await.into_iter().filter_map(|s| Some(Candidate { kind, name: s.name.clone(), host: s.address()?.to_string(), port: s.port, how_to_pair })).collect()
}

/// An SSDP reply: who sent it and its headers (names lower-cased).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SsdpReply {
    pub from: SocketAddr,
    pub headers: HashMap<String, String>,
}

/// The standard SSDP multicast group and port.
pub const SSDP_ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(239, 255, 255, 250)), 1900);

pub fn m_search(search_target: &str, mx: u8) -> String {
    format!("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: {mx}\r\nST: {search_target}\r\n\r\n")
}

pub fn parse_ssdp(bytes: &[u8]) -> HashMap<String, String> {
    String::from_utf8_lossy(bytes).lines().skip(1).filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string())).collect()
}

/// Sends an M-SEARCH for `search_target` to `dest` (the multicast group, or another port such as Yeelight's 1982) and collects replies.
pub async fn ssdp_search(dest: SocketAddr, search_target: &str, timeout: Duration) -> Vec<SsdpReply> {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await else { return Vec::new() };
    let _ = sock.set_multicast_ttl_v4(2);
    if sock.send_to(m_search(search_target, timeout.as_secs().clamp(1, 5) as u8).as_bytes(), dest).await.is_err() {
        return Vec::new();
    }
    let mut out: Vec<SsdpReply> = Vec::new();
    let deadline = tokio::time::Instant::now() + timeout;
    let mut buf = [0u8; 2048];
    while let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await {
        let headers = parse_ssdp(&buf[..n]);
        if !out.iter().any(|r| r.from.ip() == from.ip()) {
            out.push(SsdpReply { from, headers });
        }
    }
    out
}

/// The IPv4 broadcast addresses of this machine's interfaces (plus the global one), for UDP discovery that is not multicast.
pub fn broadcast_addrs() -> Vec<Ipv4Addr> {
    let mut v: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(a) => a.broadcast,
            _ => None,
        })
        .collect();
    v.push(Ipv4Addr::BROADCAST);
    v.sort();
    v.dedup();
    v
}

/// Every other host address of a subnet (`ip`/`mask`), network and broadcast addresses and `ip` itself left out. Empty for subnets
/// bigger than `max` hosts: scanning a /16 is not discovery, it is a port scan.
pub fn subnet_hosts(ip: Ipv4Addr, mask: Ipv4Addr, max: usize) -> Vec<Ipv4Addr> {
    let (ip_n, mask_n) = (u32::from(ip), u32::from(mask));
    let size = (!mask_n) as u64 + 1;
    if size < 4 || size - 2 > max as u64 {
        return Vec::new();
    }
    let network = ip_n & mask_n;
    (1..size as u32 - 1).map(|i| network + i).filter(|&a| a != ip_n).map(Ipv4Addr::from).collect()
}

/// The hosts on this machine's own subnets (up to `max` per subnet), for probing with a protocol that has no discovery of its own.
pub fn local_hosts(max: usize) -> Vec<Ipv4Addr> {
    let mut v: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(a) => Some(subnet_hosts(a.ip, a.netmask, max)),
            _ => None,
        })
        .flatten()
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Sends `payload` to each destination and collects every datagram that comes back before `timeout`.
pub async fn udp_discover(dests: &[SocketAddr], payload: &[u8], timeout: Duration) -> Vec<(SocketAddr, Vec<u8>)> {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await else { return Vec::new() };
    let _ = sock.set_broadcast(true);
    for d in dests {
        let _ = sock.send_to(payload, d).await;
    }
    let mut out: Vec<(SocketAddr, Vec<u8>)> = Vec::new();
    let deadline = tokio::time::Instant::now() + timeout;
    let mut buf = [0u8; 2048];
    while let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await {
        if !out.iter().any(|(f, _)| f.ip() == from.ip()) {
            out.push((from, buf[..n].to_vec()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssdp_requests_and_replies() {
        let r = m_search("wifi_bulb", 2);
        assert!(r.starts_with("M-SEARCH * HTTP/1.1\r\n") && r.contains("ST: wifi_bulb\r\n") && r.ends_with("\r\n\r\n"));
        let h = parse_ssdp(b"HTTP/1.1 200 OK\r\nCache-Control: max-age=3584\r\nLocation: yeelight://192.168.1.239:55443\r\nid: 0x000000000015243f\r\nmodel: color\r\n\r\n");
        assert_eq!((h["location"].as_str(), h["model"].as_str()), ("yeelight://192.168.1.239:55443", "color"));
    }

    #[tokio::test]
    async fn ssdp_search_collects_unicast_replies_once_per_device() {
        let device = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dest = device.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            let (n, from) = device.recv_from(&mut buf).await.unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).contains("ST: wifi_bulb"));
            for _ in 0..2 {
                device.send_to(b"HTTP/1.1 200 OK\r\nLocation: yeelight://10.0.0.5:55443\r\n\r\n", from).await.unwrap();
            }
        });
        let found = ssdp_search(dest, "wifi_bulb", Duration::from_millis(400)).await;
        assert_eq!(found.len(), 1, "a device that answers twice is one device");
        assert_eq!(found[0].headers["location"], "yeelight://10.0.0.5:55443");
    }

    #[tokio::test]
    async fn udp_discover_collects_replies() {
        let device = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dest = device.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let (n, from) = device.recv_from(&mut buf).await.unwrap();
            let mut reply = buf[..n].to_vec();
            reply.reverse();
            device.send_to(&reply, from).await.unwrap();
        });
        let found = udp_discover(&[dest], b"\x01discover", Duration::from_millis(300)).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, b"revocsid\x01");
    }

    #[test]
    fn subnets_expand_to_their_other_hosts_and_big_ones_do_not() {
        let h = subnet_hosts("192.168.1.10".parse().unwrap(), "255.255.255.0".parse().unwrap(), 512);
        assert_eq!((h.len(), h[0], h[h.len() - 1]), (253, "192.168.1.1".parse().unwrap(), "192.168.1.254".parse().unwrap()));
        assert!(!h.contains(&"192.168.1.10".parse().unwrap()), "not this machine");
        assert!(subnet_hosts("10.0.0.5".parse().unwrap(), "255.255.0.0".parse().unwrap(), 512).is_empty(), "a /16 is too big to probe");
        assert_eq!(subnet_hosts("10.0.0.5".parse().unwrap(), "255.255.255.252".parse().unwrap(), 512).len(), 1);
    }

    #[test]
    fn broadcast_list_always_has_the_global_address() {
        assert!(broadcast_addrs().contains(&Ipv4Addr::BROADCAST));
    }

    #[tokio::test]
    async fn mdns_finds_a_service_registered_on_this_machine() {
        let Ok(daemon) = mdns_sd::ServiceDaemon::new() else { return };
        let ip = if_addrs::get_if_addrs().unwrap_or_default().into_iter().find_map(|i| match i.addr {
            if_addrs::IfAddr::V4(a) if !i.is_loopback() => Some(a.ip),
            _ => None,
        });
        let Some(ip) = ip else { return }; // no network interface: nothing to test
        let props: [(&str, &str); 1] = [("mac", "aa:bb")];
        let info = mdns_sd::ServiceInfo::new("_spectrifytest._tcp.local.", "Test Light", "test-light.local.", ip.to_string().as_str(), 8123, &props[..]).unwrap();
        daemon.register(info).unwrap();
        let found = mdns_browse("_spectrifytest._tcp.local.", Duration::from_secs(4)).await;
        let _ = daemon.shutdown();
        // multicast can be filtered by a sandbox or firewall: only check the details when it worked
        if let Some(s) = found.first() {
            assert_eq!((s.name.as_str(), s.port), ("Test Light", 8123));
            assert_eq!(s.txt.get("mac").map(String::as_str), Some("aa:bb"));
            assert_eq!(s.address(), Some(IpAddr::V4(ip)));
        } else {
            eprintln!("mDNS test: no multicast on this machine, nothing checked");
        }
    }
}
