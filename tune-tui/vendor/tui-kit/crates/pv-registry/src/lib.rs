// Vendored verbatim from epics-tui; not held to this repo's clippy gate.
#![allow(clippy::all)]

mod handle;
mod inbox;

pub use epics_client::discovery::DiscoveryEvent;
pub use epics_client::pva::{OrbitArrays, QueryReply, RpcArg};
pub use epics_client::types::{
    Column, PutError, PvKey, PvStatus, PvUpdate, PvValue, Severity, Table,
};
pub use handle::{Handle, Registry, Subscription};
pub use inbox::Command;
