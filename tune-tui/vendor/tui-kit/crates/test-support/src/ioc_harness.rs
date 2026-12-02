use anyhow::{Context, Result};
use std::io::Write;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const FIXTURES_DIR: &str = env!("CARGO_MANIFEST_DIR");

pub struct IocHarness {
    pva: IocProcess,
}

struct IocProcess {
    child: Child,
    pva_port: u16,
}

impl IocHarness {
    pub fn spawn_pva() -> Result<Self> {
        let pva_port = pick_free_port()?;
        let db = PathBuf::from(FIXTURES_DIR).join("fixtures/test_pva.db");
        // Prefer PVXS's softIocPVX; fall back to pvAccessCPP's softIocPVA. If
        // neither is on PATH we surface a clear error before exec'ing the
        // missing binary.
        let bin = if which_in_path("softIocPVX").is_some() {
            "softIocPVX"
        } else if which_in_path("softIocPVA").is_some() {
            "softIocPVA"
        } else {
            anyhow::bail!(
                "neither softIocPVX nor softIocPVA found on PATH — install EPICS Base + PVXS"
            );
        };
        // PVXS server config uses EPICS_PVAS_* (note trailing S for "Server").
        // pvAccessCPP fallback reads EPICS_PVA_SERVER_PORT. Set both so either
        // implementation binds the requested port.
        let child = Command::new(bin)
            .arg("-d")
            .arg(&db)
            .env("EPICS_PVAS_SERVER_PORT", pva_port.to_string())
            .env("EPICS_PVAS_INTF_ADDR_LIST", "127.0.0.1")
            .env("EPICS_PVA_SERVER_PORT", pva_port.to_string())
            .env("EPICS_PVA_ADDR_LIST", "127.0.0.1")
            .env("EPICS_PVA_AUTO_ADDR_LIST", "NO")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to spawn softIocPVX/softIocPVA")?;
        let h = Self {
            pva: IocProcess { child, pva_port },
        };
        h.wait_until_ready("TST:PVA:AI", Duration::from_secs(5))?;
        Ok(h)
    }

    /// Sibling to [`spawn_pva`] that binds a CALLER-CHOSEN port. Required for
    /// disconnect/reconnect tests where the second IOC must reuse the original
    /// address so the client's per-PV thread observes the resurrected server.
    pub fn spawn_pva_on(pva_port: u16) -> Result<Self> {
        let db = PathBuf::from(FIXTURES_DIR).join("fixtures/test_pva.db");
        let bin = if which_in_path("softIocPVX").is_some() {
            "softIocPVX"
        } else if which_in_path("softIocPVA").is_some() {
            "softIocPVA"
        } else {
            anyhow::bail!(
                "neither softIocPVX nor softIocPVA found on PATH — install EPICS Base + PVXS"
            );
        };
        let child = Command::new(bin)
            .arg("-d")
            .arg(&db)
            .env("EPICS_PVAS_SERVER_PORT", pva_port.to_string())
            .env("EPICS_PVAS_INTF_ADDR_LIST", "127.0.0.1")
            .env("EPICS_PVA_SERVER_PORT", pva_port.to_string())
            .env("EPICS_PVA_ADDR_LIST", "127.0.0.1")
            .env("EPICS_PVA_AUTO_ADDR_LIST", "NO")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to spawn softIocPVX/softIocPVA")?;
        let h = Self {
            pva: IocProcess { child, pva_port },
        };
        h.wait_until_ready("TST:PVA:AI", Duration::from_secs(5))?;
        Ok(h)
    }

    pub fn pva_port(&self) -> u16 {
        self.pva.pva_port
    }

    /// Out-of-band assertion helper. Uses pvxget/pvget with
    /// `EPICS_PVA_NAME_SERVERS` so the client bypasses UDP discovery and
    /// connects directly to our test IOC's TCP port — `EPICS_PVA_ADDR_LIST`
    /// alone does NOT work for this with PVXS clients.
    pub fn pvget(&self, pv: &str) -> Result<String> {
        let bin = if which_in_path("pvxget").is_some() {
            "pvxget"
        } else {
            "pvget"
        };
        let out = Command::new(bin)
            .arg("-w")
            .arg("2")
            .arg(pv)
            .env(
                "EPICS_PVA_NAME_SERVERS",
                format!("127.0.0.1:{}", self.pva.pva_port),
            )
            .env("EPICS_PVA_AUTO_ADDR_LIST", "NO")
            .env("EPICS_PVA_ADDR_LIST", "")
            .output()?;
        if !out.status.success() {
            anyhow::bail!("pvget failed: {}", String::from_utf8_lossy(&out.stderr));
        }
        Ok(String::from_utf8(out.stdout)?.trim().to_string())
    }

    pub fn pvput(&self, pv: &str, value: &str) -> Result<()> {
        let bin = if which_in_path("pvxput").is_some() {
            "pvxput"
        } else {
            "pvput"
        };
        let out = Command::new(bin)
            .arg("-w")
            .arg("2")
            .arg(pv)
            .arg(value)
            .env(
                "EPICS_PVA_NAME_SERVERS",
                format!("127.0.0.1:{}", self.pva.pva_port),
            )
            .env("EPICS_PVA_AUTO_ADDR_LIST", "NO")
            .env("EPICS_PVA_ADDR_LIST", "")
            .output()?;
        if !out.status.success() {
            anyhow::bail!("pvput failed: {}", String::from_utf8_lossy(&out.stderr));
        }
        Ok(())
    }

    fn wait_until_ready(&self, pv: &str, max: Duration) -> Result<()> {
        let deadline = Instant::now() + max;
        let mut last_err = String::new();
        while Instant::now() < deadline {
            match self.pvget(pv) {
                Ok(_) => return Ok(()),
                Err(e) => last_err = e.to_string(),
            }
            sleep(Duration::from_millis(100));
        }
        anyhow::bail!("PVA IOC did not become ready within {max:?}: {last_err}")
    }
}

impl Drop for IocHarness {
    fn drop(&mut self) {
        // Idempotent: stdin/kill/wait are no-ops on an already-exited child.
        if let Some(mut stdin) = self.pva.child.stdin.take() {
            let _ = writeln!(stdin, "exit");
        }
        sleep(Duration::from_millis(200));
        let _ = self.pva.child.kill();
        let _ = self.pva.child.wait();
    }
}

fn pick_free_port() -> Result<u16> {
    let l = TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?.port())
}

fn which_in_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?
        .to_string_lossy()
        .split(':')
        .find_map(|dir| {
            let p = PathBuf::from(dir).join(name);
            if p.is_file() {
                Some(p)
            } else {
                None
            }
        })
}
