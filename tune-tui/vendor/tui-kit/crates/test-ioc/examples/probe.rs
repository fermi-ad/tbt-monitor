//! Read-only probe of the kit's EPICS client against a live system:
//!
//! ```text
//! probe get  NAME          # the whole value, a line a field
//! probe info NAME          # the type
//! probe rpc  NAME [k=v…]   # an RPC call (v: integer, number or text)
//! probe test-ioc           # serve the test IOC (TEST:) until killed
//! ```
//!
//! PVs are found as the EPICS environment says (`EPICS_PVA_NAME_SERVERS`).
//! It never writes.
use epics_client::data::{PvData, Scalar, ScalarType};
use epics_client::pva::PvaClient;
use epics_client::types::PvKey;
use std::time::Duration;

const T: Duration = Duration::from_secs(5);

fn arg_value(v: &str) -> PvData {
    if let Ok(i) = v.parse::<i64>() {
        PvData::Scalar(ScalarType::I64, Scalar::Int(i))
    } else if let Ok(f) = v.parse::<f64>() {
        PvData::Scalar(ScalarType::F64, Scalar::Float(f))
    } else {
        PvData::Scalar(ScalarType::Str, Scalar::Text(v.to_string()))
    }
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, name) = match args.as_slice() {
        [c] if c == "test-ioc" => {
            let ioc = test_ioc::TestIoc::start_from_env(test_ioc::DEFAULT_PREFIX)?;
            println!("serving {} names on {}", ioc.names().len(), ioc.addr());
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
        [c, n, ..] => (c.as_str(), n.as_str()),
        _ => anyhow::bail!("usage: probe get|info|rpc NAME [k=v…] | probe test-ioc"),
    };
    let mut c = PvaClient::new()?;
    match cmd {
        "get" => {
            for l in c.get_data(&PvKey::new(name), None, T)?.lines() {
                println!("{l}");
            }
        }
        "info" => {
            for l in c.info(&PvKey::new(name), T)?.lines() {
                println!("{l}");
            }
        }
        "rpc" => {
            let kv: Vec<(String, PvData)> = args[2..]
                .iter()
                .filter_map(|a| a.split_once('='))
                .map(|(k, v)| (k.to_string(), arg_value(v)))
                .collect();
            let reply = c.rpc(name, &kv, T)?;
            for l in reply.lines() {
                println!("{l}");
            }
            if let Some(rows) = epics_client::gateway::strings_of(&reply) {
                if rows.first().is_some_and(|h| h.starts_with("server")) {
                    for u in epics_client::gateway::parse_servers_table(&rows) {
                        println!(
                            "upstream {} host={:?} pvs={:?} error={:?}",
                            u.addr, u.host, u.pvs, u.error
                        );
                    }
                } else {
                    for r in rows {
                        println!("name {r}");
                    }
                }
            }
        }
        other => anyhow::bail!("unknown command {other}: get, info or rpc"),
    }
    Ok(())
}
