//! areaDetector images (NTNDArray): read once ([`crate::pva::PvaClient::get_ndarray`])
//! or monitored ([`NdArrayMonitor`]), the pixels as raw bytes. From
//! camera-hub-tui.
//!
//! The pixels come over as bytes through pvxs-sys's NTNDArray accessor,
//! copied once on their way into Rust: a 5 MP Mono8 frame stays 5 MB, where
//! the `PvData` tree (every element a `u64`) would make it 40 MB. Reads
//! only: nothing here writes, so [`crate::read_only`] has nothing to refuse.

use std::time::{Duration, Instant};

/// One image: the selected `value` union member's payload and what
/// describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct NdArray {
    /// NDDataType_t: 0 Int8, 1 UInt8, 2 Int16, 3 UInt16, 4 Int32,
    /// 5 UInt32, 6 Int64, 7 UInt64, 8 Float32, 9 Float64.
    pub data_type: i32,
    /// `dimension[].size`, fastest-varying first (x, then y, …).
    pub dims: Vec<u32>,
    /// The payload in host byte order.
    pub bytes: Vec<u8>,
    /// `uniqueId` (0 when absent).
    pub unique_id: i64,
    /// `dataTimeStamp` in ns since the EPICS epoch (0 when absent).
    pub timestamp_ns: i64,
    /// `codec.name` ("" for uncompressed).
    pub codec: String,
}

/// Why a value is no image.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum NdArrayError {
    #[error("PV did not carry an NTNDArray value union")]
    NotAnImage,
    #[error("dimension {0} is missing or invalid")]
    BadDimension(usize),
    #[error("pvxs error: {0}")]
    Pvxs(String),
}

/// Read an image out of a value (a GET or a monitor update).
pub fn from_value(value: &pvxs_sys::Value) -> Result<NdArray, NdArrayError> {
    let pvxs = |e: pvxs_sys::PvxsError| NdArrayError::Pvxs(e.to_string());
    let data_type = value.get_ntndarray_data_type().map_err(pvxs)?;
    if data_type < 0 {
        return Err(NdArrayError::NotAnImage);
    }
    let ndim = value.get_ntndarray_ndim().map_err(pvxs)?.max(0) as usize;
    let mut dims = Vec::with_capacity(ndim);
    for i in 0..ndim {
        let size = value.get_ntndarray_dim_size(i as i32).map_err(pvxs)?;
        if size <= 0 {
            return Err(NdArrayError::BadDimension(i));
        }
        dims.push(size as u32);
    }
    let bytes = value.get_ntndarray_bytes().map_err(pvxs)?;
    // Optional in practice: a provider that leaves them out still gives a
    // usable image.
    let unique_id = value.get_field_int32("uniqueId").unwrap_or(0) as i64;
    let seconds = value
        .get_field_double("dataTimeStamp.secondsPastEpoch")
        .unwrap_or(0.0) as i64;
    let nanoseconds = value
        .get_field_int32("dataTimeStamp.nanoseconds")
        .unwrap_or(0) as i64;
    Ok(NdArray {
        data_type,
        dims,
        bytes,
        unique_id,
        timestamp_ns: seconds * 1_000_000_000 + nanoseconds,
        codec: value.get_field_string("codec.name").unwrap_or_default(),
    })
}

/// What a poll of an image monitor found.
#[derive(Debug, Clone, PartialEq)]
pub enum NdEvent {
    /// The newest image (older ones queued behind it are dropped).
    Image(NdArray),
    /// Nothing new within the timeout.
    Idle,
    /// The channel went away (it may come back).
    Disconnected,
    /// The server, the client or the image said no.
    Failed(String),
}

/// A monitor on one image PV, on a PVA context of its own: an image stream
/// carries tens of MB a second, which the shared subscription thread of
/// [`crate::pva::PvaClient::subscribe`] must not. Not `Send` (pvxs
/// monitors are not): open it on the thread that polls it. Dropping it
/// ends the subscription and then the context.
pub struct NdArrayMonitor {
    // Field order matters: the monitor goes before its context.
    monitor: pvxs_sys::Monitor,
    _ctx: pvxs_sys::Context,
    name: String,
}

impl NdArrayMonitor {
    /// Monitor `name`, finding it as the EPICS environment says.
    pub fn from_env(name: &str) -> Result<Self, crate::pva::PvaError> {
        let ctx =
            pvxs_sys::Context::from_env().map_err(|e| crate::pva::PvaError::Init(e.to_string()))?;
        Self::start(ctx, name)
    }

    /// Monitor `name`, found through the one server or gateway at `addr`.
    pub fn connect_to(
        addr: std::net::SocketAddr,
        name: &str,
    ) -> Result<Self, crate::pva::PvaError> {
        let ctx = pvxs_sys::Context::for_server(&addr.to_string())
            .map_err(|e| crate::pva::PvaError::Init(e.to_string()))?;
        Self::start(ctx, name)
    }

    fn start(mut ctx: pvxs_sys::Context, name: &str) -> Result<Self, crate::pva::PvaError> {
        let init = |e: pvxs_sys::PvxsError| crate::pva::PvaError::Init(format!("{name}: {e}"));
        let mut monitor = ctx.monitor(name).map_err(init)?;
        // `monitor` only makes the subscription; without a start nothing
        // ever arrives.
        monitor.start().map_err(init)?;
        Ok(Self {
            monitor,
            _ctx: ctx,
            name: name.to_string(),
        })
    }

    /// The PV this monitors.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Wait up to `timeout` for an image and give the newest one queued: a
    /// backlog of stale frames is never worth showing.
    pub fn poll(&mut self, timeout: Duration) -> NdEvent {
        use pvxs_sys::MonitorEvent as E;
        let deadline = Instant::now() + timeout;
        let mut newest = None;
        loop {
            match self.monitor.pop() {
                Ok(Some(value)) => newest = Some(value),
                Ok(None) => {
                    if let Some(value) = newest {
                        return match from_value(&value) {
                            Ok(a) => NdEvent::Image(a),
                            Err(e) => NdEvent::Failed(e.to_string()),
                        };
                    }
                    if Instant::now() >= deadline {
                        return NdEvent::Idle;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                // A connection is news, not an image: keep waiting.
                Err(E::Connected(_)) => {}
                Err(E::Disconnected(_)) | Err(E::Finished(_)) => return NdEvent::Disconnected,
                Err(E::RemoteError(m)) | Err(E::ClientError(m)) => return NdEvent::Failed(m),
            }
        }
    }
}
