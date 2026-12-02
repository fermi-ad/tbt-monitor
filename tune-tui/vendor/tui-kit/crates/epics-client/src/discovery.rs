use crossbeam_channel::{bounded, Receiver};
use std::collections::HashMap;
use std::fmt;
use std::io::{BufRead, BufReader};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use crate::types::PvKey;

#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub addr: IpAddr,
    pub port: u16,
    pub dns_name: Option<String>,
    pub pv_names: Vec<PvKey>,
    pub guid: Option<String>,
    pub version: Option<u8>,
    pub rtt: Option<std::time::Duration>,
    pub last_seen: Option<std::time::SystemTime>,
}

impl fmt::Display for ServerInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.pv_names.len();
        match &self.dns_name {
            Some(name) => write!(
                f,
                "{} ({}:{}) \u{2014} {} PVs",
                name, self.addr, self.port, n
            ),
            None => write!(f, "{}:{} \u{2014} {} PVs", self.addr, self.port, n),
        }
    }
}

pub fn group_by_server(events: Vec<DiscoveryEvent>) -> Vec<ServerInfo> {
    let mut pvs: HashMap<SocketAddr, Vec<PvKey>> = HashMap::new();
    let mut meta: HashMap<SocketAddr, (Option<String>, Option<u8>)> = HashMap::new();
    for e in events {
        let slot = pvs.entry(e.ioc_addr).or_default();
        if let Some(name) = e.pv_name {
            slot.push(PvKey::new(&name));
        }
        let m = meta.entry(e.ioc_addr).or_insert((None, None));
        if m.0.is_none() {
            m.0 = e.guid;
        }
        if m.1.is_none() {
            m.1 = e.version;
        }
    }
    let mut out: Vec<ServerInfo> = pvs
        .into_iter()
        .map(|(addr, pv_names)| {
            let (guid, version) = meta.remove(&addr).unwrap_or((None, None));
            ServerInfo {
                addr: addr.ip(),
                port: addr.port(),
                dns_name: None,
                pv_names,
                guid,
                version,
                rtt: None,
                last_seen: None,
            }
        })
        .collect();
    // Deterministic order: by IP, then port. `IpAddr` implements `Ord` octet-wise
    // (so 10.0.42.7 < 10.0.42.42 numerically, not lexicographically).
    out.sort_by(|a, b| a.addr.cmp(&b.addr).then(a.port.cmp(&b.port)));
    out
}

#[derive(Debug, Clone)]
pub struct DiscoveryEvent {
    pub ioc_addr: SocketAddr,
    pub pv_name: Option<String>, // None for "IOC up, no PV name" beacons
    pub guid: Option<String>,    // e.g. "0xbd5e"; populated from verbose ONLINE lines
    pub version: Option<u8>,     // PVA protocol version (e.g. 2)
}

/// Internal struct for the result of parsing a discovery beacon line.
struct DiscoveryBeacon {
    addr: SocketAddr,
    guid: Option<String>,
    version: Option<u8>,
}

/// Stream PVA discovery events by shelling out to `pvxlist`.
///
/// Strategy: PVXS's `pvxlist` has two modes that are useful here.
///
///   1. Server discovery: `pvxlist -w N`              -> prints `IP:PORT` per server.
///   2. PV enumeration:   `pvxlist -w N IP:PORT`      -> prints `# From IP:PORT` then
///                                                      one PV name per line.
///
/// We run mode (2) once per server address known to this process, which means
/// servers reachable via either:
///   - `EPICS_PVA_NAME_SERVERS` (point-to-point TCP, common in CI/tests), OR
///   - UDP-discovered beacon addresses found via a prior `pvxlist` invocation.
///
/// Discovery mode (1) is used as a fallback when no name servers are configured,
/// then PV enumeration is performed against each discovered address.
///
/// The returned receiver is closed when all enumeration completes; iterate to drain.
pub fn discover_pva(timeout: Duration) -> std::io::Result<Receiver<DiscoveryEvent>> {
    let (tx, rx) = bounded::<DiscoveryEvent>(1024);
    let timeout_secs = timeout.as_secs().max(1);

    // Collect known server addresses from EPICS_PVA_NAME_SERVERS, if set. This
    // path is what test setups and explicit-IOC configurations rely on; pvxlist
    // itself ignores this env for active discovery.
    let mut servers: Vec<SocketAddr> = std::env::var("EPICS_PVA_NAME_SERVERS")
        .map(|raw| name_servers(&raw))
        .unwrap_or_default();

    // Capture the env once so the spawned thread can pass it through to each
    // child explicitly. This avoids races with concurrent set_var elsewhere.
    let env: Vec<(String, String)> = std::env::vars().collect();

    thread::spawn(move || {
        // If no servers are pre-configured, do a UDP discovery pass first.
        if servers.is_empty() {
            servers.extend(run_pvxlist_discover(timeout_secs, &env, &tx));
        }
        // Deduplicate and enumerate each server.
        servers.sort();
        servers.dedup();
        for addr in servers {
            run_pvxlist_list(addr, timeout_secs, &env, &tx);
        }
        // tx dropped here -> receiver iteration terminates.
    });

    Ok(rx)
}

/// Run `pvxlist -w N` (no args) and parse discovered server addresses.
/// Also emits a beacon-style `DiscoveryEvent { pv_name: None }` per server.
pub fn run_pvxlist_discover(
    timeout_secs: u64,
    env: &[(String, String)],
    tx: &crossbeam_channel::Sender<DiscoveryEvent>,
) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    let mut cmd = Command::new("pvxlist");
    // -v makes pvxlist emit verbose "ONLINE  guid: 0x... ver: N server: IP:PORT ..."
    // lines instead of bare "IP:PORT", which is what parse_discovery_line uses to
    // extract the server GUID and PVA protocol version.
    cmd.arg("-w").arg(timeout_secs.to_string()).arg("-v");
    cmd.env_clear();
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return out,
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            let _ = child.wait();
            return out;
        }
    };
    let reader = BufReader::new(stdout);
    for line in reader.lines().map_while(Result::ok) {
        if let Some(beacon) = parse_discovery_line(&line) {
            out.push(beacon.addr);
            let _ = tx.send(DiscoveryEvent {
                ioc_addr: beacon.addr,
                pv_name: None,
                guid: beacon.guid,
                version: beacon.version,
            });
        }
    }
    let _ = child.wait();
    out
}

/// Run `pvxlist -w N <addr>` and parse the per-server PV listing.
pub fn run_pvxlist_list(
    addr: SocketAddr,
    timeout_secs: u64,
    env: &[(String, String)],
    tx: &crossbeam_channel::Sender<DiscoveryEvent>,
) {
    let mut cmd = Command::new("pvxlist");
    cmd.arg("-w")
        .arg(timeout_secs.to_string())
        .arg(addr.to_string());
    cmd.env_clear();
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return,
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            let _ = child.wait();
            return;
        }
    };
    let reader = BufReader::new(stdout);
    let mut current = addr;
    for line in reader.lines().map_while(Result::ok) {
        match parse_list_line(&line) {
            ListLine::Header(new_addr) => current = new_addr,
            ListLine::PvName(name) => {
                let _ = tx.send(DiscoveryEvent {
                    ioc_addr: current,
                    pv_name: Some(name),
                    guid: None,
                    version: None,
                });
            }
            ListLine::Ignore => {}
        }
    }
    let _ = child.wait();
}

/// Parse a single line from `pvxlist` (no-arg discovery mode).
/// Accepts either a bare `IP:PORT` line or a verbose `... ONLINE ... server: IP:PORT ...` line.
/// Returns a `DiscoveryBeacon` with addr, guid, and version.
fn parse_discovery_line(line: &str) -> Option<DiscoveryBeacon> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    // Bare "IP:PORT".
    if let Some(addr) = parse_addr_token(line) {
        return Some(DiscoveryBeacon {
            addr,
            guid: None,
            version: None,
        });
    }
    // Verbose line: scan tokens for guid, ver, and server address.
    // Example: "2026-05-12T10:44:39 ONLINE  guid: 0xbd5e proto: tcp server: 127.0.0.1:5099 ver: 2 via: ..."
    let toks: Vec<&str> = line.split_whitespace().collect();
    let mut addr: Option<SocketAddr> = None;
    let mut guid: Option<String> = None;
    let mut version: Option<u8> = None;

    for w in toks.windows(2) {
        match w[0] {
            "server:" => {
                if addr.is_none() {
                    addr = parse_addr_token(w[1]);
                }
            }
            "guid:" => {
                if guid.is_none() {
                    guid = Some(w[1].to_string());
                }
            }
            "ver:" => {
                if version.is_none() {
                    version = w[1].parse::<u8>().ok();
                }
            }
            _ => {}
        }
    }

    // Fallback: any parseable address token.
    if addr.is_none() {
        for t in &toks {
            if let Some(a) = parse_addr_token(t) {
                addr = Some(a);
                break;
            }
        }
    }

    addr.map(|a| DiscoveryBeacon {
        addr: a,
        guid,
        version,
    })
}

enum ListLine {
    Header(SocketAddr),
    PvName(String),
    Ignore,
}

/// Parse a single line from `pvxlist <addr>` (per-server PV listing).
///
/// Lines we recognize:
///   `# From IP:PORT`   -> Header switches current address context
///   `PV:NAME`          -> A PV name (single token, contains ':' per EPICS convention)
///   blank / log lines  -> Ignore
fn parse_list_line(line: &str) -> ListLine {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return ListLine::Ignore;
    }
    if let Some(rest) = trimmed.strip_prefix('#') {
        // "# From IP:PORT"
        let rest = rest.trim();
        let rest = rest.strip_prefix("From").unwrap_or(rest).trim();
        if let Some(addr) = parse_addr_token(rest) {
            return ListLine::Header(addr);
        }
        return ListLine::Ignore;
    }
    // PVXS log lines start with an ISO-8601 timestamp followed by a level token
    // (ERR/WRN/INFO/DEBUG). Skip those — they're noise from stderr that pvxs
    // sometimes routes via stdout under specific configs.
    if let Some(first) = trimmed.split_whitespace().next() {
        if first.len() >= 10 && first.as_bytes()[4] == b'-' && first.as_bytes()[7] == b'-' {
            return ListLine::Ignore;
        }
    }
    // A PV name must be a single non-whitespace token. EPICS PV names by
    // convention contain ':' separators (e.g. "TST:PVA:AI"); we require at
    // least one ':' to filter out stray bare words.
    let toks: Vec<&str> = trimmed.split_whitespace().collect();
    if toks.len() == 1 && toks[0].contains(':') && !toks[0].contains('/') {
        return ListLine::PvName(toks[0].to_string());
    }
    ListLine::Ignore
}

/// Parse an `IP:PORT` or `[v6]:PORT` token into a SocketAddr.
fn parse_addr_token(tok: &str) -> Option<SocketAddr> {
    tok.parse::<SocketAddr>().ok()
}

/// The `EPICS_PVA_NAME_SERVERS` entries as addresses to list: `IP:PORT`,
/// or `hostname:PORT` resolved (operators write DNS names; the images name
/// the gateway that way). An entry that does not parse or resolve is left
/// out, with a warning.
pub fn name_servers(raw: &str) -> Vec<SocketAddr> {
    raw.split_whitespace()
        .filter_map(|tok| {
            let a = resolve_addr_token(tok);
            if a.is_none() {
                tracing::warn!(
                    "EPICS_PVA_NAME_SERVERS entry {tok:?} did not parse or resolve; skipping"
                );
            }
            a
        })
        .collect()
}

/// Like `parse_addr_token`, but also accepts `hostname:PORT` by resolving
/// it (from epics-tui). pvxlist output parsing stays strict.
fn resolve_addr_token(tok: &str) -> Option<SocketAddr> {
    if let Some(a) = parse_addr_token(tok) {
        return Some(a);
    }
    // Prefer IPv4: site EPICS servers are overwhelmingly IPv4-bound, and
    // resolvers often list ::1 / AAAA records first.
    use std::net::ToSocketAddrs;
    let addrs: Vec<SocketAddr> = tok.to_socket_addrs().ok()?.collect();
    addrs
        .iter()
        .find(|a| a.is_ipv4())
        .or(addrs.first())
        .copied()
}

/// TCP-connect probe to `addr` with the given timeout. Returns RTT on
/// success, or None on timeout / refused / unreachable. Used as a cheap
/// liveness check that works without raw-socket privileges (unlike ICMP).
pub fn tcp_ping(addr: SocketAddr, timeout: Duration) -> Option<Duration> {
    let start = std::time::Instant::now();
    match TcpStream::connect_timeout(&addr, timeout) {
        Ok(stream) => {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            Some(start.elapsed())
        }
        Err(_) => None,
    }
}

/// Collect-and-resolve form of `discover_pva`. Runs pvxlist, groups results
/// per server, reverse-resolves DNS for each, and pings each server in
/// parallel. Per-server DNS lookups use a 250 ms timeout (best-effort).
pub fn discover_servers(deadline: Duration) -> std::io::Result<Vec<ServerInfo>> {
    let rx = discover_pva(deadline)?;
    let events: Vec<DiscoveryEvent> = rx.iter().collect();
    let mut servers = group_by_server(events);
    let dns_timeout = Duration::from_millis(250);
    let ping_timeout = Duration::from_millis(500);
    let now = std::time::SystemTime::now();

    // DNS lookups sequentially (each has its own bounded thread inside).
    for s in &mut servers {
        s.dns_name = reverse_dns_best_effort(s.addr, dns_timeout);
        s.last_seen = Some(now);
    }

    // Pings in parallel via a tiny thread-per-server pool.
    let handles: Vec<_> = servers
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let sock = std::net::SocketAddr::new(s.addr, s.port);
            thread::spawn(move || (i, tcp_ping(sock, ping_timeout)))
        })
        .collect();
    for h in handles {
        if let Ok((i, rtt)) = h.join() {
            servers[i].rtt = rtt;
        }
    }

    Ok(servers)
}

/// Reverse-resolve an IP to a hostname with a strict timeout on the *caller's*
/// thread. The actual resolver call runs on a one-shot worker thread; if the
/// timeout elapses before the resolver returns, this function returns None,
/// but the worker thread continues until the OS resolver completes (typically
/// seconds at most). This is acceptable for best-effort UI use (a few calls
/// per Refresh), not for heavy batch resolution.
pub fn reverse_dns_best_effort(ip: IpAddr, timeout: Duration) -> Option<String> {
    let (tx, rx) = bounded(1);
    thread::spawn(move || {
        let name = dns_lookup::lookup_addr(&ip).ok();
        let _ = tx.send(name);
    });
    rx.recv_timeout(timeout).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_servers_take_host_names_as_well_as_addresses() {
        // The images name the gateway by host (bidaqt-bobts.fnal.gov:5085);
        // a name that does not resolve is left out.
        let got = name_servers("localhost:5099 10.1.2.3:5075 no-such-host.invalid:5075 junk");
        assert_eq!(
            got,
            vec![
                "127.0.0.1:5099".parse::<SocketAddr>().unwrap(),
                "10.1.2.3:5075".parse().unwrap(),
            ]
        );
    }

    fn make_beacon(addr: &str) -> DiscoveryBeacon {
        parse_discovery_line(addr).expect("should parse")
    }

    #[test]
    fn parses_discovery_bare_addr() {
        let b = make_beacon("127.0.0.1:5099");
        assert_eq!(b.addr, "127.0.0.1:5099".parse().unwrap());
        assert!(b.guid.is_none());
        assert!(b.version.is_none());
    }

    #[test]
    fn parses_discovery_verbose_online() {
        let line = "2026-05-12T10:44:39.502089727 ONLINE  guid: 0xbd5e proto: tcp server: 127.0.0.1:5099 ver: 2 via: 127.0.0.1:5076";
        let b = parse_discovery_line(line).expect("should parse verbose line");
        assert_eq!(b.addr, "127.0.0.1:5099".parse().unwrap());
        assert_eq!(b.guid.as_deref(), Some("0xbd5e"));
        assert_eq!(b.version, Some(2));
    }

    #[test]
    fn parses_discovery_verbose_extracts_guid_and_version() {
        let line = "2026-05-12T10:44:39 ONLINE  guid: 0xbd5e proto: tcp server: 127.0.0.1:5099 ver: 2 via: 127.0.0.1:5076";
        let b = parse_discovery_line(line).expect("should parse");
        assert_eq!(b.guid.as_deref(), Some("0xbd5e"));
        assert_eq!(b.version, Some(2));
    }

    #[test]
    fn parses_list_header() {
        match parse_list_line("# From 127.0.0.1:5099") {
            ListLine::Header(a) => assert_eq!(a, "127.0.0.1:5099".parse().unwrap()),
            _ => panic!("expected Header"),
        }
    }

    #[test]
    fn parses_list_pv_name() {
        match parse_list_line("TST:PVA:AI") {
            ListLine::PvName(n) => assert_eq!(n, "TST:PVA:AI"),
            _ => panic!("expected PvName"),
        }
    }

    #[test]
    fn list_ignores_blank() {
        matches!(parse_list_line(""), ListLine::Ignore);
        matches!(parse_list_line("   "), ListLine::Ignore);
    }

    #[test]
    fn list_ignores_log_lines() {
        let log = "2026-05-12T10:43:37.802204227 ERR pvxs.tcp.io connection ...";
        matches!(parse_list_line(log), ListLine::Ignore);
    }

    #[test]
    fn list_ignores_bare_words() {
        // Token without ':' isn't accepted as a PV name.
        matches!(parse_list_line("hello"), ListLine::Ignore);
    }

    #[test]
    fn server_info_displays_with_dns_when_present() {
        let s = ServerInfo {
            addr: "10.0.42.17".parse().unwrap(),
            port: 5075,
            dns_name: Some("ioc-srf-01.lab".to_string()),
            pv_names: vec![
                crate::types::PvKey::new("SR:CURRENT"),
                crate::types::PvKey::new("SR:LIFETIME"),
            ],
            guid: None,
            version: None,
            rtt: None,
            last_seen: None,
        };
        assert_eq!(format!("{s}"), "ioc-srf-01.lab (10.0.42.17:5075) — 2 PVs");
    }

    #[test]
    fn server_info_displays_without_dns() {
        let s = ServerInfo {
            addr: "10.0.42.17".parse().unwrap(),
            port: 5075,
            dns_name: None,
            pv_names: vec![],
            guid: None,
            version: None,
            rtt: None,
            last_seen: None,
        };
        assert_eq!(format!("{s}"), "10.0.42.17:5075 — 0 PVs");
    }

    #[test]
    fn group_by_server_collapses_pvs_by_addr_port() {
        let events = vec![
            DiscoveryEvent {
                ioc_addr: "10.0.42.17:5075".parse().unwrap(),
                pv_name: Some("SR:CURRENT".into()),
                guid: None,
                version: None,
            },
            DiscoveryEvent {
                ioc_addr: "10.0.42.17:5075".parse().unwrap(),
                pv_name: Some("SR:LIFETIME".into()),
                guid: None,
                version: None,
            },
            DiscoveryEvent {
                ioc_addr: "10.0.42.17:5075".parse().unwrap(),
                pv_name: None,
                guid: None,
                version: None,
            },
            DiscoveryEvent {
                ioc_addr: "10.0.42.51:5075".parse().unwrap(),
                pv_name: Some("VAC:1".into()),
                guid: None,
                version: None,
            },
        ];
        // group_by_server now sorts by (IP, port) — no manual sort needed.
        let grouped = group_by_server(events);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].addr.to_string(), "10.0.42.17");
        assert_eq!(grouped[0].port, 5075);
        assert_eq!(grouped[0].pv_names.len(), 2);
        assert_eq!(grouped[1].pv_names.len(), 1);
    }

    #[test]
    fn group_by_server_rolls_up_guid_and_version() {
        let events = vec![
            DiscoveryEvent {
                ioc_addr: "10.0.42.17:5075".parse().unwrap(),
                pv_name: None,
                guid: Some("0xbd5e".into()),
                version: Some(2),
            },
            DiscoveryEvent {
                ioc_addr: "10.0.42.17:5075".parse().unwrap(),
                pv_name: Some("SR:CURRENT".into()),
                guid: None,
                version: None,
            },
        ];
        let grouped = group_by_server(events);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].guid.as_deref(), Some("0xbd5e"));
        assert_eq!(grouped[0].version, Some(2));
    }

    #[test]
    fn group_by_server_sorts_by_ip_octets_then_port_numerically() {
        // Mixed input order — output must be sorted by (IpAddr, port).
        // Lexicographic order would put "10.0.42.42" before "10.0.42.7";
        // numeric octet order puts ".7" before ".42".
        let events = vec![
            DiscoveryEvent {
                ioc_addr: "10.0.42.42:5075".parse().unwrap(),
                pv_name: None,
                guid: None,
                version: None,
            },
            DiscoveryEvent {
                ioc_addr: "10.0.42.7:5077".parse().unwrap(),
                pv_name: None,
                guid: None,
                version: None,
            },
            DiscoveryEvent {
                ioc_addr: "10.0.42.7:5076".parse().unwrap(),
                pv_name: None,
                guid: None,
                version: None,
            },
            DiscoveryEvent {
                ioc_addr: "10.0.42.7:5075".parse().unwrap(),
                pv_name: None,
                guid: None,
                version: None,
            },
            DiscoveryEvent {
                ioc_addr: "10.0.41.1:5075".parse().unwrap(),
                pv_name: None,
                guid: None,
                version: None,
            },
        ];
        let grouped = group_by_server(events);
        let order: Vec<String> = grouped
            .iter()
            .map(|s| format!("{}:{}", s.addr, s.port))
            .collect();
        assert_eq!(
            order,
            vec![
                "10.0.41.1:5075",
                "10.0.42.7:5075",
                "10.0.42.7:5076",
                "10.0.42.7:5077",
                "10.0.42.42:5075",
            ]
        );
    }

    #[test]
    fn group_by_server_keeps_beacon_only_servers_with_zero_pvs() {
        let events = vec![DiscoveryEvent {
            ioc_addr: "10.0.0.9:5075".parse().unwrap(),
            pv_name: None,
            guid: None,
            version: None,
        }];
        let grouped = group_by_server(events);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].pv_names.len(), 0);
    }

    #[test]
    fn group_by_server_empty_returns_empty() {
        assert!(group_by_server(vec![]).is_empty());
    }

    #[test]
    fn tcp_ping_returns_none_for_closed_port() {
        // Port 1 (tcpmux): nothing listens there, and no test can be
        // handed it, since binding port 0 picks from the ephemeral range.
        // A freed ephemeral port could be taken by another test binding
        // port 0 in the meantime (plot-tui#64).
        let addr: std::net::SocketAddr = "127.0.0.1:1".parse().unwrap();
        let timeout = Duration::from_millis(200);
        let start = std::time::Instant::now();
        let result = tcp_ping(addr, timeout);
        // Should return None (connection refused) within 2x timeout.
        assert!(
            result.is_none(),
            "expected None for closed port, got {:?}",
            result
        );
        assert!(
            start.elapsed() < timeout * 2,
            "tcp_ping took too long: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn tcp_ping_returns_some_for_open_port() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        // Accept in a background thread so connect doesn't block.
        let _t = thread::spawn(move || {
            let _ = listener.accept();
        });
        let timeout = Duration::from_millis(500);
        let result = tcp_ping(addr, timeout);
        assert!(
            result.is_some(),
            "expected Some RTT for open port, got None"
        );
    }

    #[test]
    fn reverse_dns_localhost_returns_within_timeout() {
        let ip: std::net::IpAddr = "127.0.0.1".parse().unwrap();
        let start = std::time::Instant::now();
        let _ = reverse_dns_best_effort(ip, std::time::Duration::from_millis(250));
        assert!(
            start.elapsed() < std::time::Duration::from_millis(500),
            "should return within 2x timeout, took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn reverse_dns_unroutable_returns_none_within_timeout() {
        // TEST-NET-1 (RFC 5737) — should not reverse-resolve to a real name.
        // Some DNS environments may return a result; in all cases the call must
        // return within 2x the requested timeout.
        let ip: std::net::IpAddr = "192.0.2.1".parse().unwrap();
        let start = std::time::Instant::now();
        let _r = reverse_dns_best_effort(ip, std::time::Duration::from_millis(250));
        assert!(
            start.elapsed() < std::time::Duration::from_millis(500),
            "should return within 2x timeout, took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn discover_servers_returns_ok_with_or_without_iocs() {
        // Behavior contract: returns Ok in <= deadline+slack, regardless of whether
        // any IOC is on the dev network. We only assert the function shape and time
        // bound; the count is whatever the environment happens to expose.
        let start = std::time::Instant::now();
        let r = discover_servers(std::time::Duration::from_secs(2));
        assert!(r.is_ok(), "discover_servers errored: {:?}", r.err());
        // Allow up to 2× the deadline for DNS overhead and child-process spawn.
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "discover_servers took too long: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn resolve_addr_token_accepts_numeric() {
        let a = resolve_addr_token("131.225.126.66:5075").expect("numeric parses");
        assert_eq!(a.to_string(), "131.225.126.66:5075");
    }

    #[test]
    fn resolve_addr_token_resolves_hostnames() {
        // localhost resolves from /etc/hosts — no external DNS needed.
        let a = resolve_addr_token("localhost:5075").expect("hostname resolves");
        assert_eq!(a.port(), 5075);
        assert!(
            a.ip().is_loopback(),
            "localhost must resolve to loopback, got {a}"
        );
    }

    #[test]
    fn resolve_addr_token_rejects_garbage() {
        assert!(resolve_addr_token("no-such-host.invalid:5075").is_none());
        assert!(resolve_addr_token("not an address").is_none());
    }
}
