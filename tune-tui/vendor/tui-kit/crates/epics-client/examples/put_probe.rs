//! Probe the put path against a live IOC: `cargo run -p epics-client
//! --example put_probe -- <PV> <value>`. Prints the exact result instead of
//! swallowing it like a fire-and-forget UI put.

use epics_client::pva::PvaClient;
use epics_client::types::{PvKey, PvValue};
use std::time::Duration;

fn main() {
    let mut args = std::env::args().skip(1);
    let pv = args.next().expect("usage: put_probe <PV> <int-value>");
    let val: i32 = args.next().expect("value").parse().expect("int value");

    let mut c = PvaClient::new().expect("client");
    println!(
        "get before: {:?}",
        c.get_blocking(&PvKey::new(pv.clone()), Duration::from_secs(5))
    );
    let res = c.put_blocking(
        &PvKey::new(pv.clone()),
        PvValue::Long(val),
        Duration::from_secs(5),
    );
    println!("put result: {res:?}");
    std::thread::sleep(Duration::from_secs(2));
    println!(
        "get after:  {:?}",
        c.get_blocking(&PvKey::new(pv), Duration::from_secs(5))
    );
}
