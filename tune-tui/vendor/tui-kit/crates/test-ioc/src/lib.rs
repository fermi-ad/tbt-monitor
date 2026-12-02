//! A full-featured in-process PV Access test IOC, shipped with the kit so
//! every TUI can be tried against every kind of PV without a real IOC: each
//! scalar type, arrays (one of a million elements), edge values, enums,
//! tables, structures, unions, `any`, structure arrays, a ramp that alarms,
//! a counter, and RPC services (`RPC:echo`, `RPC:add`, `RPC:table`,
//! `RPC:fail`, `RPC:slow`) and a gateway name directory (`GW:channels`,
//! two fake upstream servers). Every PV takes puts and reads them back.
//!
//! [`TestIoc::start`] serves on loopback for tests; a program's
//! `--test-ioc` uses [`TestIoc::start_from_env`].
mod catalogue;
mod services;

use anyhow::{Context as _, Result};
use epics_client::data::{rows_of, to_sets, PvData, Scalar, ScalarType};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// The prefix a program's `--test-ioc` serves under.
pub const DEFAULT_PREFIX: &str = "TEST:";

/// A running test IOC; it stops when dropped.
pub struct TestIoc {
    stop: Arc<AtomicBool>,
    updater: Option<JoinHandle<()>>,
    names: Vec<String>,
    tcp_port: u16,
    // dropped last
    server: pvxs_sys::Server,
}

impl TestIoc {
    /// Serve on loopback only, on an ephemeral port (for tests).
    pub fn start(prefix: &str) -> Result<TestIoc> {
        let server = pvxs_sys::Server::start_isolated().context("starting the test IOC")?;
        Self::serve(server, prefix)
    }

    /// Serve as the EPICS environment says (`EPICS_PVAS_*`), so other
    /// programs on the network can reach it.
    pub fn start_from_env(prefix: &str) -> Result<TestIoc> {
        let server = pvxs_sys::Server::start_from_env().context("starting the test IOC")?;
        Self::serve(server, prefix)
    }

    fn serve(server: pvxs_sys::Server, prefix: &str) -> Result<TestIoc> {
        let h = server.handle();
        let mut names = Vec::new();
        for (name, value) in catalogue::catalogue() {
            let full = format!("{prefix}{name}");
            h.open_rows(&full, rows_of(&value))
                .with_context(|| format!("serving {full}"))?;
            names.push(full);
        }
        for (name, handler) in services::services(prefix) {
            let full = format!("{prefix}{name}");
            h.add_rpc(&full, handler)
                .with_context(|| format!("serving {full}"))?;
            names.push(full);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let updater = {
            let stop = stop.clone();
            let (ramp, counter) = (format!("{prefix}RAMP"), format!("{prefix}COUNTER"));
            std::thread::Builder::new()
                .name("test-ioc-updater".into())
                .spawn(move || update(h, &ramp, &counter, &stop))?
        };
        Ok(TestIoc {
            stop,
            updater: Some(updater),
            names,
            tcp_port: server.tcp_port(),
            server,
        })
    }

    /// Where clients reach it (`PvaClient::connect_to`).
    pub fn addr(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.tcp_port))
    }

    /// Every name served, prefix included.
    pub fn names(&self) -> Vec<String> {
        self.names.clone()
    }

    /// The server, to serve more PVs beside the catalogue.
    pub fn server(&self) -> &pvxs_sys::Server {
        &self.server
    }
}

impl Drop for TestIoc {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.updater.take() {
            let _ = t.join();
        }
    }
}

/// The RAMP's alarm: severity and message from its limits 20/40/60/80.
fn ramp_alarm(x: f64) -> (i32, &'static str) {
    if !(20.0..=80.0).contains(&x) {
        (2, if x < 20.0 { "LOLO" } else { "HIHI" })
    } else if !(40.0..=60.0).contains(&x) {
        (1, if x < 40.0 { "LOW" } else { "HIGH" })
    } else {
        (0, "")
    }
}

/// RAMP +1 % every 100 ms (0 to 100, round again), COUNTER +1 a second.
fn update(h: pvxs_sys::ServerHandle, ramp: &str, counter: &str, stop: &AtomicBool) {
    let mut x = 0.0_f64;
    let mut n: i64 = 0;
    let mut tick: u64 = 0;
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
        tick += 1;
        x = if x >= 100.0 { 0.0 } else { x + 1.0 };
        let (sevr, msg) = ramp_alarm(x);
        let mut sets = to_sets("value", &PvData::Scalar(ScalarType::F64, Scalar::Float(x)));
        sets.extend(to_sets(
            "alarm",
            &catalogue::alarm(sevr, i32::from(sevr != 0) * 3, msg),
        ));
        sets.extend(to_sets("timeStamp", &catalogue::time_stamp()));
        let _ = h.post_sets(ramp, sets);
        if tick.is_multiple_of(10) {
            n += 1;
            let mut sets = to_sets("value", &PvData::Scalar(ScalarType::I64, Scalar::Int(n)));
            sets.extend(to_sets("timeStamp", &catalogue::time_stamp()));
            let _ = h.post_sets(counter, sets);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ramp_alarms_at_its_limits() {
        assert_eq!(ramp_alarm(50.0).0, 0);
        assert_eq!(ramp_alarm(30.0), (1, "LOW"));
        assert_eq!(ramp_alarm(70.0), (1, "HIGH"));
        assert_eq!(ramp_alarm(10.0), (2, "LOLO"));
        assert_eq!(ramp_alarm(90.0), (2, "HIHI"));
    }
}
