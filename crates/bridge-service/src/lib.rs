#![forbid(unsafe_code)]
#![doc = "Public WebSocket, private control API, and daemon orchestration."]

mod client;
mod config;
mod daemon;
mod host;
mod platform;
mod preview;

use std::fmt;
use std::io;

pub use client::{is_healthy, send_control};
pub use config::{loopback, ServiceConfig, BUILD_ID};
pub use daemon::{
    detect_zbrush_ancestor, generate_token, process_exists, read_descriptor, run_daemon,
    BridgeDescriptor,
};
pub use host::{
    prepare_host_task, read_panel_snapshot, read_preview_input, write_task_snapshot,
    HostPanelSnapshot, PreparedHostTask,
};
pub use preview::{generate_preview, PreviewError};

#[derive(Debug)]
pub enum ServiceError {
    Io(io::Error),
    Configuration(&'static str),
    Storage(bridge_storage::StorageError),
    InvalidDescriptor,
    Random,
    Control,
}

impl fmt::Display for ServiceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(_) => formatter.write_str("service I/O failed"),
            Self::Configuration(message) => write!(formatter, "invalid configuration: {message}"),
            Self::Storage(_) => formatter.write_str("service storage failed"),
            Self::InvalidDescriptor => formatter.write_str("bridge descriptor is invalid"),
            Self::Random => formatter.write_str("secure random source failed"),
            Self::Control => formatter.write_str("private control request failed"),
        }
    }
}

impl std::error::Error for ServiceError {}

impl From<io::Error> for ServiceError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<bridge_storage::StorageError> for ServiceError {
    fn from(value: bridge_storage::StorageError) -> Self {
        Self::Storage(value)
    }
}

pub type ServiceResult<T> = Result<T, ServiceError>;
