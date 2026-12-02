//! Browsing through a PVA gateway's name directory.
//!
//! Behind a gateway (the image names only bidaqt's, `bidaqt-bobts.fnal.gov:5085`)
//! the IOCs cannot be listed or pinged directly: in a Kubernetes pod they are not
//! even reachable. The gateway serves an RPC directory PV, `<PREFIX>:GW:channels`
//! (bidaqt's is `BIDAQT:GW:channels`):
//!
//! - `op=servers` returns a table (first row the header) of every upstream
//!   server: `server  host  pvs  listed  error`;
//! - `op=channels server=IP:PORT` returns that server's PV names.
//!
//! Both replies are an NTScalarArray whose `value` is a string array
//! (`pvxcall` prints it as `string[] value = {N}[...]`): `op=servers` the
//! table's rows, header first, `op=channels` the names. Here they are read
//! over native RPC ([`call`], [`servers`], [`channels`]); [`parse_string_array`]
//! is kept for `pvxcall` output.
//!
//! Each upstream server becomes a host of its own, its PVs read through the
//! gateway like every other PV. A server's names are fetched again only when
//! its `listed` time changes, so the periodic rescan costs one `op=servers`
//! call plus the servers that changed.
use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::{Duration, SystemTime};

use crate::data::{PvData, Scalar, ScalarArray, ScalarType};
use crate::discovery::ServerInfo;
use crate::pva::{PvaClient, PvaError};
use crate::types::PvKey;

/// A gateway's name directory PV ends so.
pub const DIRECTORY_SUFFIX: &str = ":GW:channels";
/// Channel lists fetched at once.
const PARALLEL: usize = 8;

/// One row of the gateway's `op=servers` table.
#[derive(Debug, Clone, PartialEq)]
pub struct Upstream {
    pub addr: SocketAddr,
    pub host: Option<String>,
    /// PVs the gateway last listed for it; `None` when it never could.
    pub pvs: Option<usize>,
    pub listed: Option<String>,
    /// Why the gateway's last listing failed, when it did.
    pub error: Option<String>,
}

/// The directory PV a server lists, if it lists one (it is then a gateway).
pub fn directory_of(server: &ServerInfo) -> Option<String> {
    server
        .pv_names
        .iter()
        .map(|k| k.name())
        .find(|n| n.ends_with(DIRECTORY_SUFFIX))
        .map(str::to_string)
}

/// The strings of a `string[] value = {N}["a", "b"]` line in `pvxcall` /
/// `pvxget` output. `None` when there is no such line.
pub fn parse_string_array(out: &str) -> Option<Vec<String>> {
    let line = out
        .lines()
        .find(|l| l.trim_start().starts_with("string[] value"))?;
    let open = line.find("}[")? + 2;
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut in_str = false;
    let mut esc = false;
    for c in line[open..].chars() {
        if in_str {
            if esc {
                cur.push(c);
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                items.push(std::mem::take(&mut cur));
                in_str = false;
            } else {
                cur.push(c);
            }
        } else if c == '"' {
            in_str = true;
        } else if c == ']' {
            return Some(items);
        }
    }
    Some(items)
}

/// The `op=servers` rows (header first) as upstream servers. A row is
/// `server [host] pvs [listed] [error…]`: the host may be missing, `pvs` is the
/// first number after the server, `listed` an ISO time, the rest the error.
pub fn parse_servers_table(rows: &[String]) -> Vec<Upstream> {
    rows.iter()
        .skip(1)
        .filter_map(|row| {
            let t: Vec<&str> = row.split_whitespace().collect();
            let addr: SocketAddr = t.first()?.parse().ok()?;
            let i = (1..t.len()).find(|&i| t[i].parse::<i64>().is_ok())?;
            let host = t[1..i].join(" ");
            let pvs = t[i]
                .parse::<i64>()
                .ok()
                .filter(|n| *n >= 0)
                .map(|n| n as usize);
            let mut j = i + 1;
            let listed = t.get(j).filter(|x| is_iso_time(x)).map(|x| {
                j += 1;
                x.to_string()
            });
            let error = t[j.min(t.len())..].join(" ");
            Some(Upstream {
                addr,
                host: (!host.is_empty()).then_some(host),
                pvs,
                listed,
                error: (!error.is_empty()).then_some(error),
            })
        })
        .collect()
}

fn is_iso_time(s: &str) -> bool {
    s.len() >= 19 && s.as_bytes()[0].is_ascii_digit() && s.contains('T') && s.contains('-')
}

/// Channel lists already fetched from one gateway, by upstream server, with
/// the `listed` time they were fetched at.
#[derive(Debug, Default)]
pub struct ChannelCache {
    lists: HashMap<SocketAddr, (Option<String>, Vec<PvKey>)>,
}

/// Every server behind the gateway's directory `dir`, as hosts. `call` runs
/// one RPC on the directory with the given `key=value` arguments and returns
/// the reply's strings ([`native`] over PVA). A server the gateway cannot list now shows down (no
/// round trip) with the names it last had; the rest carry the gateway's own
/// round trip, `gw_rtt`.
pub fn relayed_servers(
    dir: &str,
    gw_rtt: Option<Duration>,
    now: SystemTime,
    call: &(dyn Fn(&str, &[String]) -> Option<Vec<String>> + Sync),
    cache: &mut ChannelCache,
) -> Vec<ServerInfo> {
    let Some(rows) = call(dir, &["op=servers".to_string()]) else {
        return Vec::new();
    };
    let ups = parse_servers_table(&rows);

    let stale: Vec<&Upstream> = ups
        .iter()
        .filter(|u| u.pvs.unwrap_or(0) > 0)
        .filter(|u| {
            cache
                .lists
                .get(&u.addr)
                .map_or(true, |(l, _)| *l != u.listed)
        })
        .collect();
    for chunk in stale.chunks(PARALLEL) {
        let got: Vec<(SocketAddr, Option<String>, Option<Vec<String>>)> = std::thread::scope(|s| {
            let hs: Vec<_> = chunk
                .iter()
                .map(|u| {
                    s.spawn(move || {
                        let args = ["op=channels".to_string(), format!("server={}", u.addr)];
                        (u.addr, u.listed.clone(), call(dir, &args))
                    })
                })
                .collect();
            hs.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        for (addr, listed, names) in got {
            if let Some(names) = names {
                let keys = names.iter().map(PvKey::new).collect();
                cache.lists.insert(addr, (listed, keys));
            }
        }
    }

    ups.into_iter()
        .map(|u| ServerInfo {
            addr: u.addr.ip(),
            port: u.addr.port(),
            dns_name: u.host.clone(),
            pv_names: cache
                .lists
                .get(&u.addr)
                .map(|(_, k)| k.clone())
                .unwrap_or_default(),
            guid: None,
            version: None,
            rtt: if u.error.is_none() && u.pvs.is_some() {
                gw_rtt
            } else {
                None
            },
            last_seen: if u.error.is_none() && u.pvs.is_some() {
                Some(now)
            } else {
                None
            },
        })
        .collect()
}

/// How long one directory call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// One RPC on a directory PV with named text arguments (`op`, `server`).
pub fn call(
    client: &mut PvaClient,
    dir: &str,
    args: &[(String, PvData)],
) -> Result<PvData, PvaError> {
    client.rpc(dir, args, CALL_TIMEOUT)
}

/// The strings of a reply's `value` (an NTScalarArray of strings).
pub fn strings_of(reply: &PvData) -> Option<Vec<String>> {
    match reply.at("value") {
        Some(PvData::Array(_, ScalarArray::Text(v))) => Some(v.clone()),
        _ => None,
    }
}

fn text(s: &str) -> PvData {
    PvData::Scalar(ScalarType::Str, Scalar::Text(s.to_string()))
}

fn strings(
    client: &mut PvaClient,
    dir: &str,
    args: &[(&str, &str)],
) -> Result<Vec<String>, PvaError> {
    let args: Vec<(String, PvData)> = args.iter().map(|(k, v)| (k.to_string(), text(v))).collect();
    let reply = call(client, dir, &args)?;
    strings_of(&reply)
        .ok_or_else(|| PvaError::Rpc(format!("{dir}: the reply holds no string array")))
}

/// Every upstream server the gateway's directory `dir` lists.
pub fn servers(client: &mut PvaClient, dir: &str) -> Result<Vec<Upstream>, PvaError> {
    Ok(parse_servers_table(&strings(
        client,
        dir,
        &[("op", "servers")],
    )?))
}

/// The PV names the gateway lists for one upstream server (none for a
/// server it does not know).
pub fn channels(
    client: &mut PvaClient,
    dir: &str,
    server: SocketAddr,
) -> Result<Vec<String>, PvaError> {
    strings(
        client,
        dir,
        &[("op", "channels"), ("server", &server.to_string())],
    )
}

/// A `call` for [`relayed_servers`] over PVA: a client of its own per call
/// (calls run in parallel), through `server` or the EPICS environment.
pub fn native(
    server: Option<SocketAddr>,
) -> impl Fn(&str, &[String]) -> Option<Vec<String>> + Sync {
    move |dir: &str, args: &[String]| {
        let mut client = match server {
            Some(a) => PvaClient::connect_to(a),
            None => PvaClient::new(),
        }
        .ok()?;
        let pairs: Vec<(&str, &str)> = args.iter().filter_map(|a| a.split_once('=')).collect();
        strings(&mut client, dir, &pairs).ok()
    }
}

/// The directly listed servers, then every server behind each gateway among
/// them that is not already listed directly.
pub fn with_relayed(
    mut direct: Vec<ServerInfo>,
    mut relayed_of: impl FnMut(&ServerInfo, &str) -> Vec<ServerInfo>,
) -> Vec<ServerInfo> {
    let gateways: Vec<(ServerInfo, String)> = direct
        .iter()
        .filter_map(|s| directory_of(s).map(|d| (s.clone(), d)))
        .collect();
    for (gw, dir) in gateways {
        for r in relayed_of(&gw, &dir) {
            if !direct.iter().any(|d| d.addr == r.addr && d.port == r.port) {
                direct.push(r);
            }
        }
    }
    direct
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const SERVERS: &str = r#"BIDAQT:GW:channels
    string[] value = {4}["server                 host                pvs    listed                error", "10.200.12.28:5075      bidaq0-bbdcct.fnal.gov  23     2026-11-14T21:01:39Z", "10.200.12.141:5075                         -1                           [Errno 113] No route to host", "10.200.16.40:5075      pip2rfpi.fnal.gov   1655   2026-11-13T21:51:10Z  timed out"]
    struct "alarm_t" {
    } alarm
"#;

    fn arr(items: &[&str]) -> String {
        let q: Vec<String> = items.iter().map(|s| format!("{s:?}")).collect();
        format!(
            "X\n    string[] value = {{{}}}[{}]\n",
            items.len(),
            q.join(", ")
        )
    }

    #[test]
    fn a_string_array_is_read_from_tool_output() {
        let v = parse_string_array(&arr(&["A:B", "C \"q\" D"])).unwrap();
        assert_eq!(v, vec!["A:B".to_string(), "C \"q\" D".to_string()]);
        assert!(parse_string_array("no array here").is_none());
        assert_eq!(parse_string_array(&arr(&[])).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn the_servers_table_keeps_empty_hosts_and_errors() {
        let rows = parse_string_array(SERVERS).unwrap();
        let ups = parse_servers_table(&rows);
        assert_eq!(ups.len(), 3);
        assert_eq!(ups[0].addr, "10.200.12.28:5075".parse().unwrap());
        assert_eq!(ups[0].host.as_deref(), Some("bidaq0-bbdcct.fnal.gov"));
        assert_eq!(ups[0].pvs, Some(23));
        assert!(ups[0].error.is_none());
        assert_eq!(ups[1].host, None);
        assert_eq!(ups[1].pvs, None);
        assert_eq!(
            ups[1].error.as_deref(),
            Some("[Errno 113] No route to host")
        );
        assert_eq!(ups[2].pvs, Some(1655));
        assert_eq!(ups[2].error.as_deref(), Some("timed out"));
    }

    #[test]
    fn a_gateway_is_known_by_its_directory_pv() {
        let mut s = ServerInfo {
            addr: "10.200.12.87".parse().unwrap(),
            port: 5085,
            dns_name: None,
            pv_names: vec![
                PvKey::new("BIDAQT:GW:clients"),
                PvKey::new("BIDAQT:GW:channels"),
            ],
            guid: None,
            version: None,
            rtt: None,
            last_seen: None,
        };
        assert_eq!(directory_of(&s).as_deref(), Some("BIDAQT:GW:channels"));
        s.pv_names = vec![PvKey::new("TST:AI")];
        assert_eq!(directory_of(&s), None);
    }

    /// A fake gateway: the servers table above, and per server its names.
    fn fake(
        calls: &Mutex<Vec<String>>,
    ) -> impl Fn(&str, &[String]) -> Option<Vec<String>> + Sync + '_ {
        move |dir: &str, args: &[String]| {
            assert_eq!(dir, "BIDAQT:GW:channels");
            calls.lock().unwrap().push(args.join(" "));
            match args.join(" ").as_str() {
                "op=servers" => parse_string_array(SERVERS),
                "op=channels server=10.200.12.28:5075" => {
                    parse_string_array(&arr(&["BOOSTER:DCCTWF", "BOOSTER:LLRFWF"]))
                }
                "op=channels server=10.200.16.40:5075" => parse_string_array(&arr(&["PIP2:RF:X"])),
                _ => None,
            }
        }
    }

    #[test]
    fn every_server_behind_the_gateway_is_a_host_with_its_pvs() {
        let calls = Mutex::new(Vec::new());
        let mut cache = ChannelCache::default();
        let now = SystemTime::now();
        let rtt = Some(Duration::from_millis(2));
        let hosts = relayed_servers("BIDAQT:GW:channels", rtt, now, &fake(&calls), &mut cache);
        assert_eq!(hosts.len(), 3);
        let dcct = &hosts[0];
        assert_eq!(dcct.dns_name.as_deref(), Some("bidaq0-bbdcct.fnal.gov"));
        assert_eq!(
            (dcct.addr.to_string(), dcct.port),
            ("10.200.12.28".to_string(), 5075)
        );
        let names: Vec<&str> = dcct.pv_names.iter().map(|k| k.name()).collect();
        assert_eq!(names, vec!["BOOSTER:DCCTWF", "BOOSTER:LLRFWF"]);
        assert_eq!(
            dcct.rtt, rtt,
            "a listed server shows the gateway's round trip"
        );
        // Never listed: down, no names, never asked for its channels.
        assert_eq!(hosts[1].rtt, None);
        assert!(hosts[1].pv_names.is_empty());
        assert!(!calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.contains("10.200.12.141")));
        // Listed once, failing now: down, with the names it last had.
        assert_eq!(hosts[2].rtt, None);
        assert_eq!(hosts[2].pv_names.len(), 1);
    }

    #[test]
    fn a_rescan_fetches_only_the_servers_that_changed() {
        let calls = Mutex::new(Vec::new());
        let mut cache = ChannelCache::default();
        let now = SystemTime::now();
        relayed_servers("BIDAQT:GW:channels", None, now, &fake(&calls), &mut cache);
        calls.lock().unwrap().clear();
        let hosts = relayed_servers("BIDAQT:GW:channels", None, now, &fake(&calls), &mut cache);
        assert_eq!(*calls.lock().unwrap(), vec!["op=servers".to_string()]);
        assert_eq!(hosts[0].pv_names.len(), 2, "names come from the cache");
    }

    #[test]
    fn hosts_behind_a_gateway_join_the_direct_ones_once() {
        let srv = |ip: &str, port: u16, pvs: &[&str]| ServerInfo {
            addr: ip.parse().unwrap(),
            port,
            dns_name: None,
            pv_names: pvs.iter().map(|n| PvKey::new(*n)).collect(),
            guid: None,
            version: None,
            rtt: None,
            last_seen: None,
        };
        let direct = vec![
            srv("10.200.12.87", 5085, &["BIDAQT:GW:channels"]),
            srv("127.0.0.1", 5075, &["T:A"]),
        ];
        let all = with_relayed(direct, |gw, dir| {
            assert_eq!((gw.port, dir), (5085, "BIDAQT:GW:channels"));
            vec![
                srv("10.200.12.28", 5075, &["B:X"]),
                srv("127.0.0.1", 5075, &["T:A"]),
            ]
        });
        let addrs: Vec<String> = all
            .iter()
            .map(|s| format!("{}:{}", s.addr, s.port))
            .collect();
        assert_eq!(
            addrs,
            vec!["10.200.12.87:5085", "127.0.0.1:5075", "10.200.12.28:5075"]
        );
        let none = with_relayed(vec![srv("127.0.0.1", 5075, &["T:A"])], |_, _| {
            panic!("no gateway, no call")
        });
        assert_eq!(none.len(), 1);
    }

    #[test]
    fn an_unreadable_directory_adds_no_hosts() {
        let none = |_: &str, _: &[String]| -> Option<Vec<String>> { None };
        let mut cache = ChannelCache::default();
        assert!(relayed_servers(
            "BIDAQT:GW:channels",
            None,
            SystemTime::now(),
            &none,
            &mut cache
        )
        .is_empty());
    }
}
