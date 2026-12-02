//! The loopback IOC for the put and feed tests: softIocPVX serving tui-kit's
//! `test-support` fixture (`TST:PVA:AI`, `TST:PVA:WAVEF`, …) and, next to it,
//! this crate's `tests/fixtures/bpm_hub.db` (crate 21's Booster PVs,
//! `TST:PVA:WAVEL`/`WAVEU`). The kit's `IocHarness` serves only its own file,
//! so these tests spawn the IOC here; the kit is not changed.
//!
//! The IOC binds 127.0.0.1 only. The tester's loopback-only discovery
//! (docker-compose.test.yml) still applies on top.

#![allow(dead_code)] // each test file uses a different part of it

use std::io::Write;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const MANIFEST: &str = env!("CARGO_MANIFEST_DIR");

pub struct IocHarness {
    child: Child,
    pva_port: u16,
}

impl IocHarness {
    pub fn spawn_pva() -> Result<Self, String> {
        let root = PathBuf::from(MANIFEST);
        let kit = root.join("../tui-kit/crates/test-support/fixtures/test_pva.db");
        let ours = root.join("tests/fixtures/bpm_hub.db");
        for db in [&kit, &ours] {
            if !db.is_file() {
                return Err(format!("missing fixture {}", db.display()));
            }
        }
        let bin = ["softIocPVX", "softIocPVA"]
            .into_iter()
            .find(|b| on_path(b))
            .ok_or("neither softIocPVX nor softIocPVA found on PATH")?;
        let pva_port = TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map_err(|e| e.to_string())?
            .port();
        let child = Command::new(bin)
            .arg("-d")
            .arg(&kit)
            .arg("-d")
            .arg(&ours)
            .env("EPICS_PVAS_SERVER_PORT", pva_port.to_string())
            .env("EPICS_PVAS_INTF_ADDR_LIST", "127.0.0.1")
            .env("EPICS_PVA_SERVER_PORT", pva_port.to_string())
            .env("EPICS_PVA_ADDR_LIST", "127.0.0.1")
            .env("EPICS_PVA_AUTO_ADDR_LIST", "NO")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawning {bin}: {e}"))?;
        let h = Self { child, pva_port };
        // One record from each file: both were loaded.
        h.wait_until_ready("TST:PVA:AI", Duration::from_secs(5))?;
        h.wait_until_ready("BOOSTER:BPM:BPM_NUMBERS_21:SET", Duration::from_secs(5))?;
        Ok(h)
    }

    pub fn pva_port(&self) -> u16 {
        self.pva_port
    }

    /// Out-of-band read with pvxget, straight to this IOC's TCP port.
    pub fn pvget(&self, pv: &str) -> Result<String, String> {
        self.tool(if on_path("pvxget") { "pvxget" } else { "pvget" }, &[pv])
    }

    /// Out-of-band write with pvxput, straight to this IOC's TCP port.
    pub fn pvput(&self, pv: &str, value: &str) -> Result<(), String> {
        self.tool(
            if on_path("pvxput") { "pvxput" } else { "pvput" },
            &[pv, value],
        )
        .map(|_| ())
    }

    fn tool(&self, bin: &str, args: &[&str]) -> Result<String, String> {
        let out = Command::new(bin)
            .arg("-w")
            .arg("2")
            .args(args)
            .env(
                "EPICS_PVA_NAME_SERVERS",
                format!("127.0.0.1:{}", self.pva_port),
            )
            .env("EPICS_PVA_AUTO_ADDR_LIST", "NO")
            .env("EPICS_PVA_ADDR_LIST", "")
            .output()
            .map_err(|e| format!("{bin}: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "{bin} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        String::from_utf8(out.stdout)
            .map(|s| s.trim().to_string())
            .map_err(|e| e.to_string())
    }

    fn wait_until_ready(&self, pv: &str, max: Duration) -> Result<(), String> {
        let deadline = Instant::now() + max;
        let mut last = String::new();
        while Instant::now() < deadline {
            match self.pvget(pv) {
                Ok(_) => return Ok(()),
                Err(e) => last = e,
            }
            sleep(Duration::from_millis(100));
        }
        Err(format!("{pv} not served within {max:?}: {last}"))
    }
}

impl Drop for IocHarness {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = writeln!(stdin, "exit");
        }
        sleep(Duration::from_millis(200));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}
