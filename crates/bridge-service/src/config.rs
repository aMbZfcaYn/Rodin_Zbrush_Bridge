use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use bridge_storage::{RetentionPolicy, StorageLimits};

pub const BUILD_ID: &str = concat!(env!("CARGO_PKG_NAME"), "-", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Debug)]
pub struct ServiceConfig {
    pub session_root: PathBuf,
    pub public_ports: std::ops::RangeInclusive<u16>,
    pub allowed_origins: HashSet<String>,
    pub max_message_size: usize,
    pub storage_limits: StorageLimits,
    pub lease_duration: Duration,
    pub task_timeout: Duration,
    pub ping_timeout: Duration,
    pub maintenance_interval: Duration,
    pub retention: RetentionPolicy,
    pub host_pid: Option<u32>,
    pub host_exit_grace: Duration,
    pub rodin_url: Option<String>,
}

impl ServiceConfig {
    #[must_use]
    pub fn production(session_root: PathBuf) -> Self {
        Self {
            session_root,
            public_ports: 61_863..=61_872,
            allowed_origins: HashSet::from(["https://hyper3d.ai".to_owned()]),
            max_message_size: 256 * 1024 * 1024,
            storage_limits: StorageLimits::default(),
            lease_duration: Duration::from_secs(30),
            task_timeout: Duration::from_secs(2_000),
            ping_timeout: Duration::from_millis(500),
            maintenance_interval: Duration::from_secs(60),
            retention: RetentionPolicy::default(),
            host_pid: None,
            host_exit_grace: Duration::from_secs(5),
            rodin_url: Some("https://hyper3d.ai/workspace/rodin".to_owned()),
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.allowed_origins.is_empty() {
            return Err("Origin allowlist cannot be empty");
        }
        if self.max_message_size == 0 || self.max_message_size > 256 * 1024 * 1024 {
            return Err("message size is outside the compile-time limit");
        }
        if self.public_ports.is_empty() {
            return Err("public port range cannot be empty");
        }
        Ok(())
    }
}

#[must_use]
pub const fn loopback(port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
}
