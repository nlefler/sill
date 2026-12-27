//! This computer's side of a Connection Test: the link the session goes by, as the system's own files say it, and the
//! router's pings. What they do not say is left out.

use sill_proto::{Side, Trips};
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::time::{Duration, Instant};

fn read(p: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// The interface with `ip`.
fn interface(ip: IpAddr) -> Option<String> {
    if_addrs::get_if_addrs().ok()?.into_iter().find(|i| i.ip() == ip).map(|i| i.name)
}

/// The default route's interface and router, from `/proc/net/route`: the one of the least metric.
fn default_route(table: &str) -> Option<(String, Ipv4Addr)> {
    table
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let hex = |i: usize| u32::from_str_radix(f.get(i)?, 16).ok();
            // A gateway (flag 2) for every address, its bytes in the machine's order.
            (hex(1)? == 0 && hex(7)? == 0 && hex(3)? & 2 != 0).then_some(())?;
            Some((f[6].parse::<u32>().ok()?, (f[0].to_string(), Ipv4Addr::from(hex(2)?.to_ne_bytes()))))
        })
        .min_by_key(|r| r.0)
        .map(|r| r.1)
}

/// `/proc/net/wireless`: the interface's signal and noise in dBm, where the driver says them.
fn wireless(table: &str, name: &str) -> (Option<i64>, Option<i64>) {
    let Some(l) = table.lines().find_map(|l| l.trim().strip_prefix(name)?.strip_prefix(':')) else { return (None, None) };
    let dbm = |i| l.split_whitespace().nth(i).and_then(|v| v.trim_end_matches('.').parse::<i64>().ok()).filter(|v| (-120..0).contains(v));
    (dbm(2), dbm(3))
}

/// Everything but the router's pings, and the router to ping.
pub fn link(local: Option<IpAddr>) -> (Side, Option<Ipv4Addr>) {
    let mut s = Side { app: Some(env!("CARGO_PKG_VERSION").into()), ..Default::default() };
    s.low_power = read("/sys/firmware/acpi/platform_profile").map(|p| p == "low-power");
    let Some(name) = local.filter(|ip| !ip.is_loopback()).and_then(interface) else { return (s, None) };
    let route = default_route(&read("/proc/net/route").unwrap_or_default());
    let dir = |n: &str| Path::new("/sys/class/net").join(n);
    // A tunnel has no hardware address of its own: what carries it is the default route's.
    let tunnel = read(dir(&name).join("type")).is_some_and(|t| t != "1");
    s.vpn = tunnel.then_some(true);
    let under = if tunnel { route.as_ref().map(|r| r.0.clone()) } else { Some(name) };
    let Some(under) = under else { return (s, None) };
    if dir(&under).join("wireless").exists() || dir(&under).join("phy80211").exists() {
        s.link = Some("wifi".into());
        (s.signal, s.noise) = wireless(&read("/proc/net/wireless").unwrap_or_default(), &under);
    } else if dir(&under).join("device").exists() {
        s.link = Some("ethernet".into());
        s.speed = read(dir(&under).join("speed")).and_then(|v| v.parse().ok()).filter(|v| *v > 0);
    }
    (s, route.filter(|r| r.0 == under).map(|r| r.1))
}

/// An echo request of the unprivileged kind: the kernel fills in its identifier.
fn echo(seq: u16) -> [u8; 16] {
    let mut p = [0u8; 16];
    p[0] = 8;
    p[6..8].copy_from_slice(&seq.to_be_bytes());
    p[8..].copy_from_slice(b"SillTest");
    let sum = p.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]]) as u32).sum::<u32>();
    let sum = (sum & 0xFFFF) + (sum >> 16);
    p[2..4].copy_from_slice(&(!(sum as u16)).to_be_bytes());
    p
}

/// Ping the router; `None` where the system lets no program do so without rights.
pub fn ping_router(router: Ipv4Addr, pings: usize, gap: f64) -> Option<(Option<Trips>, bool)> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::ICMPV4)).ok()?;
    s.connect(&std::net::SocketAddr::from((router, 0)).into()).ok()?;
    let mut sent = vec![];
    let mut ms = vec![None; pings];
    let hear = |until: Instant, sent: &[Instant], ms: &mut [Option<f64>]| {
        while let Some(left) = until.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()) {
            let _ = s.set_read_timeout(Some(left.max(Duration::from_millis(1))));
            let mut b = [std::mem::MaybeUninit::<u8>::uninit(); 64];
            let Ok(n) = s.recv(&mut b) else { continue };
            // SAFETY: `recv` filled the first `n`.
            let b: Vec<u8> = b[..n].iter().map(|x| unsafe { x.assume_init() }).collect();
            if n >= 8 && b[0] == 0 {
                let i = u16::from_be_bytes([b[6], b[7]]) as usize;
                if let (Some(at), Some(m)) = (sent.get(i), ms.get_mut(i)) {
                    m.get_or_insert(at.elapsed().as_secs_f64() * 1000.0);
                }
            }
        }
    };
    for i in 0..pings {
        sent.push(Instant::now());
        let _ = s.send(&echo(i as u16));
        hear(Instant::now() + Duration::from_secs_f64(gap), &sent, &mut ms);
    }
    if ms.iter().any(Option::is_none) {
        hear(Instant::now() + Duration::from_millis(400), &sent, &mut ms);
    }
    let came: Vec<f64> = ms.into_iter().flatten().collect();
    let trips = Trips::of(&came, pings);
    let silent = trips.is_none();
    Some((trips, silent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_tables() {
        let head = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n";
        let gate = format!("{:08X}", u32::from_ne_bytes([192, 168, 1, 1]));
        let t = format!("{head}wlan0\t00000000\t{gate}\t0003\t0\t0\t600\t00000000\t0\t0\t0\neth0\t00000000\t{gate}\t0003\t0\t0\t100\t00000000\t0\t0\t0\neth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n");
        assert_eq!(default_route(&t), Some(("eth0".into(), Ipv4Addr::new(192, 168, 1, 1))));
        assert_eq!(default_route(head), None);
        let w = "Inter-| sta-|   Quality        |\n face | tus | link level noise |\nwlan0: 0000   58.  -52.  -256        0      0\n";
        assert_eq!(wireless(w, "wlan0"), (Some(-52), None));
        assert_eq!(wireless(w, "wlan1"), (None, None));
    }

    #[test]
    fn a_ping_comes_back_from_this_computer() {
        assert_eq!(echo(1)[..2], [8, 0]);
        // Where the system allows it.
        if let Some((t, silent)) = ping_router(Ipv4Addr::LOCALHOST, 3, 0.01) {
            assert!(!silent && t.unwrap().lost == 0);
        }
    }

    #[test]
    fn nothing_is_said_of_the_loopback() {
        let (s, router) = link(Some(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert_eq!((s.link, router), (None, None));
    }
}
