//! Private persistent Redis, separate from the IOC publication streams.
use std::{env, fs, net::IpAddr, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, de::DeserializeOwned};

use super::AcceptedSpec;

pub const STATE_REDIS_ENV: &str = "TBT_TUNE_STATE_REDIS_URL";
const STATE_REDIS_FILE: &str = "TBT_TUNE_STATE_REDIS_URL_FILE";
pub(crate) const KEY_PREFIX: &str = "{DR:TUNE:STATE:v1}:";

#[derive(Clone)]
pub struct RedisState {
    client: redis::Client,
}

impl RedisState {
    pub fn open(url: &str) -> Result<Self> {
        let client = redis::Client::open(url).context("invalid tune state Redis endpoint")?;
        let addr = &client.get_connection_info().addr;
        let redis::ConnectionAddr::Tcp(host, port) = addr else {
            bail!("tune state Redis requires a dedicated loopback TCP endpoint");
        };
        ensure!(
            (host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()))
                && !matches!(port, 6390 | 6391),
            "tune state Redis must use loopback and a port separate from IOC publication"
        );
        Ok(Self { client })
    }

    pub fn from_env() -> Result<Option<Self>> {
        match (env::var_os(STATE_REDIS_ENV), env::var_os(STATE_REDIS_FILE)) {
            (None, None) => Ok(None),
            (Some(url), None) => Self::open(
                url.to_str()
                    .context("tune state Redis endpoint must be UTF-8")?,
            )
            .map(Some),
            (None, Some(path)) => {
                let url =
                    fs::read_to_string(path).context("read tune state Redis endpoint file")?;
                Self::open(url.trim()).map(Some)
            }
            (Some(_), Some(_)) => bail!("set only one of {STATE_REDIS_ENV} and {STATE_REDIS_FILE}"),
        }
    }

    pub(crate) fn connect(&self) -> Result<redis::Connection> {
        let connection = self
            .client
            .get_connection_with_timeout(Duration::from_millis(500))
            .context("connect to tune state Redis")?;
        connection.set_read_timeout(Some(Duration::from_secs(3)))?;
        connection.set_write_timeout(Some(Duration::from_secs(3)))?;
        Ok(connection)
    }

    pub fn accepted_spec(&self) -> Result<AcceptedSpec> {
        #[derive(Deserialize)]
        struct SavedSettings {
            #[serde(flatten)]
            accepted: AcceptedSpec,
        }
        let saved: SavedSettings = self
            .get_json("settings")?
            .context("tune state Redis has no accepted spec")?;
        saved.accepted.spec.validate()?;
        Ok(saved.accepted)
    }

    pub(crate) fn get_json<T: DeserializeOwned>(&self, suffix: &str) -> Result<Option<T>> {
        let mut connection = self.connect()?;
        let bytes: Option<Vec<u8>> = redis::cmd("GET")
            .arg(format!("{KEY_PREFIX}{suffix}"))
            .query(&mut connection)?;
        bytes
            .map(|value| Ok(serde_json::from_slice(&value)?))
            .transpose()
    }

    pub(crate) fn replace(
        &self,
        suffix: &str,
        expected: Option<&[u8]>,
        value: &[u8],
        require_durable: bool,
    ) -> Result<bool> {
        let mut connection = self.connect()?;
        let key = format!("{KEY_PREFIX}{suffix}");
        redis::cmd("WATCH").arg(&key).exec(&mut connection)?;
        let current: Option<Vec<u8>> = redis::cmd("GET").arg(&key).query(&mut connection)?;
        if current.as_deref() != expected && current.as_deref() != Some(value) {
            return Ok(false);
        }
        let durability = if require_durable {
            Some(Durability::require(&mut connection)?)
        } else {
            None
        };
        let committed: Option<()> = redis::pipe()
            .atomic()
            .cmd("SET")
            .arg(&key)
            .arg(value)
            .ignore()
            .query(&mut connection)?;
        if committed.is_none() {
            return Ok(false);
        }
        if let Some(Durability::WaitAof) = durability {
            ensure!(
                wait_aof(&mut connection)?,
                "tune state Redis did not confirm durable storage"
            );
        }
        Ok(true)
    }
}

enum Durability {
    WaitAof,
    AlwaysFsync,
}

impl Durability {
    fn require(connection: &mut redis::Connection) -> Result<Self> {
        match wait_aof(connection) {
            Ok(_) => Ok(Self::WaitAof),
            Err(error)
                if error
                    .detail()
                    .is_some_and(|s| s.contains("unknown command")) =>
            {
                // Redis 7.0 on development workstations predates WAITAOF.
                // Only permit its synchronous AOF configuration for spec writes.
                let config: std::collections::HashMap<String, String> = redis::cmd("CONFIG")
                    .arg(&["GET", "appendonly", "appendfsync"])
                    .query(connection)?;
                ensure!(
                    config.get("appendonly").is_some_and(|s| s == "yes")
                        && config.get("appendfsync").is_some_and(|s| s == "always"),
                    "tune state Redis 7.0 requires appendonly yes and appendfsync always"
                );
                Ok(Self::AlwaysFsync)
            }
            Err(error) => Err(error).context("check tune state Redis AOF durability"),
        }
    }
}

fn wait_aof(connection: &mut redis::Connection) -> redis::RedisResult<bool> {
    let (local, _): (u32, u32) = redis::cmd("WAITAOF")
        .arg(&[1_u32, 0, 1_200])
        .query(connection)?;
    Ok(local == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_publication_and_nonlocal_state_addresses() {
        for address in [
            "redis://127.0.0.1:6390/",
            "redis://127.0.0.1:6391/",
            "redis://10.200.12.21:6392/",
        ] {
            assert!(RedisState::open(address).is_err(), "{address}");
        }
        assert!(RedisState::open("redis://127.0.0.1:6392/").is_ok());
    }

    #[test]
    #[ignore = "requires a dedicated AOF-enabled Redis at TBT_TEST_REDIS_STATE_URL"]
    fn durable_settings_replacement_handles_retries_and_revision_conflicts() -> Result<()> {
        let state = RedisState::open(&env::var("TBT_TEST_REDIS_STATE_URL")?)?;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let suffix = format!("test:spec-{nonce}");
        assert!(state.replace(&suffix, None, b"4", true)?);
        assert!(state.replace(&suffix, None, b"4", true)?);
        assert!(!state.replace(&suffix, Some(b"3"), b"5", true)?);
        assert_eq!(state.get_json::<u32>(&suffix)?, Some(4));
        assert!(state.replace(&suffix, Some(b"4"), b"5", true)?);
        assert_eq!(state.get_json::<u32>(&suffix)?, Some(5));
        redis::cmd("DEL")
            .arg(format!("{KEY_PREFIX}{suffix}"))
            .exec(&mut state.connect()?)?;
        Ok(())
    }
}
