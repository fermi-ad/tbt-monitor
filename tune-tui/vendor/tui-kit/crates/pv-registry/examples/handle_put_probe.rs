//! Probe Handle::put exactly as the TUI drives it (registry actor thread,
//! fire via channel, ack receiver): `cargo run -p pv-registry --example
//! handle_put_probe -- <PV> <int-value>`.

use epics_client::types::{PvKey, PvValue};
use pv_registry::Registry;
use std::time::Duration;

fn main() {
    let mut args = std::env::args().skip(1);
    let pv = args
        .next()
        .expect("usage: handle_put_probe <PV> <int-value>");
    let val: i32 = args.next().expect("value").parse().expect("int value");

    let handle = Registry::spawn();
    // Mimic the TUI: hold a live monitor on the readback while putting.
    let rb = pv.strip_suffix("_S").map(|b| format!("{b}_R"));
    let _sub = rb.map(|r| handle.subscribe(PvKey::new(r)));
    std::thread::sleep(Duration::from_secs(2));

    let ack = handle.put(PvKey::new(pv), PvValue::Long(val));
    match ack.recv_timeout(Duration::from_secs(10)) {
        Ok(res) => println!("put ack: {res:?}"),
        Err(e) => println!("put ack channel error: {e:?}"),
    }
}
