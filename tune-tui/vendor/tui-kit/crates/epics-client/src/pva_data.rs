//! Whole values and types: [`PvaClient::get_data`], [`PvaClient::info`].
use super::{PvaClient, PvaError};
use crate::data::{from_rows, to_sets, try_sets, type_from_rows, PvData, PvType};
use crate::types::PvKey;
use std::net::SocketAddr;
use std::time::Duration;

/// The channel and the dotted field path of `CHANNEL/FIELD/SUB` (`""` for
/// a plain name).
fn channel_and_path(key: &PvKey) -> (&str, String) {
    let (channel, prefix) = key.channel_and_prefix();
    (channel, prefix.trim_end_matches('.').to_string())
}

/// A failed get or info, from the wrapper's text: pvxs's `Timeout` is no
/// answer in time (an unknown PV looks the same), anything else an error.
fn read_error(text: &str, timeout: Duration) -> PvaError {
    let text = text.strip_prefix("PVXS error: ").unwrap_or(text);
    if text.ends_with("': Timeout") {
        PvaError::Timeout(timeout)
    } else {
        PvaError::Get(text.to_string())
    }
}

impl PvaClient {
    /// A client that finds every PV through one server or gateway at
    /// `addr`, over TCP only (no UDP search, no address list).
    pub fn connect_to(addr: SocketAddr) -> Result<Self, PvaError> {
        Ok(Self {
            ctx: pvxs_sys::Context::for_server(&addr.to_string())
                .map_err(|e| PvaError::Init(e.to_string()))?,
            server: Some(addr.to_string()),
        })
    }

    /// Read a PV whole: every field with its wire type, or the member a
    /// field path (`PV/display.limitHigh`) names. `request` is a pvRequest
    /// (`field(value,alarm)`), `None` for every field.
    pub fn get_data(
        &mut self,
        key: &PvKey,
        request: Option<&str>,
        timeout: Duration,
    ) -> Result<PvData, PvaError> {
        let (channel, path) = channel_and_path(key);
        let rows = self
            .ctx
            .get_rows(channel, request.unwrap_or(""), timeout.as_secs_f64())
            .map_err(|e| read_error(&e.to_string(), timeout))?;
        let data = from_rows(&rows).map_err(|e| PvaError::Get(e.to_string()))?;
        if path.is_empty() {
            return Ok(data);
        }
        data.at(&path)
            .cloned()
            .ok_or_else(|| PvaError::Get(format!("{channel} has no field {path}")))
    }

    /// Write the given fields and nothing else: each path is relative to the
    /// key's field path (`PV/display` + `limitHigh`), a structure value
    /// sets every leaf under it. Integers go exactly as given; text into a
    /// number, an unknown field or a refusal is [`PvaError::Put`] naming the
    /// field, no answer in time [`PvaError::Timeout`].
    pub fn put_fields(
        &mut self,
        key: &PvKey,
        fields: &[(String, PvData)],
        request: Option<&str>,
        timeout: Duration,
    ) -> Result<(), PvaError> {
        if crate::read_only::on() {
            return Err(PvaError::Put(crate::read_only::refusal(key.name())));
        }
        let (channel, base) = channel_and_path(key);
        let mut sets = Vec::new();
        for (path, v) in fields {
            let full = match (base.is_empty(), path.is_empty()) {
                (true, _) => path.clone(),
                (_, true) => base.clone(),
                _ => format!("{base}.{path}"),
            };
            sets.extend(try_sets(&full, v).map_err(PvaError::Put)?);
        }
        if sets.is_empty() {
            return Err(PvaError::Put("nothing to write".into()));
        }
        self.ctx
            .put_sets(channel, &sets, request.unwrap_or(""), timeout.as_secs_f64())
            .map_err(|e| super::put_error(&e.to_string(), timeout))
    }

    /// Call the RPC service `channel` with named one-value arguments (each
    /// keeps its type: int64, uint64, double, text, bool) and return the
    /// reply whole. A server's error is [`PvaError::Rpc`] with its text, no
    /// answer in time [`PvaError::Timeout`].
    pub fn rpc(
        &mut self,
        channel: &str,
        args: &[(String, PvData)],
        timeout: Duration,
    ) -> Result<PvData, PvaError> {
        let sets: Vec<_> = args.iter().flat_map(|(n, v)| to_sets(n, v)).collect();
        let rows = self
            .ctx
            .rpc_rows(channel, &sets, timeout.as_secs_f64())
            .map_err(|e| {
                let text = e.to_string();
                let text = text
                    .strip_prefix("PVXS error: ")
                    .unwrap_or(&text)
                    .to_string();
                if text.ends_with("': Timeout") {
                    PvaError::Timeout(timeout)
                } else {
                    PvaError::Rpc(text)
                }
            })?;
        from_rows(&rows).map_err(|e| PvaError::Rpc(e.to_string()))
    }

    /// A PV's type (or a field path's), without its data.
    pub fn info(&mut self, key: &PvKey, timeout: Duration) -> Result<PvType, PvaError> {
        let (channel, path) = channel_and_path(key);
        let rows = self
            .ctx
            .info_rows(channel, timeout.as_secs_f64())
            .map_err(|e| read_error(&e.to_string(), timeout))?;
        let ty = type_from_rows(&rows).map_err(|e| PvaError::Get(e.to_string()))?;
        if path.is_empty() {
            return Ok(ty);
        }
        ty.at(&path)
            .cloned()
            .ok_or_else(|| PvaError::Get(format!("{channel} has no field {path}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timeout_is_told_from_an_error() {
        let t = Duration::from_millis(5);
        assert!(matches!(
            read_error("PVXS error: Error in get for 'X': Timeout", t),
            PvaError::Timeout(_)
        ));
        assert!(matches!(
            read_error("Error in get for 'X': bad", t),
            PvaError::Get(_)
        ));
    }

    #[test]
    fn a_field_path_splits_off() {
        let k = PvKey::new("A:B/display/limitHigh");
        assert_eq!(
            channel_and_path(&k),
            ("A:B", "display.limitHigh".to_string())
        );
        assert_eq!(channel_and_path(&PvKey::new("A:B")), ("A:B", String::new()));
    }
}
