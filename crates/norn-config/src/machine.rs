//! The machine surface: what both sides of the client/host seam read.
//!
//! A client needs two things to talk to a host — where it is listening, and
//! what to authenticate with. The serving side needs the second of them to
//! verify. This module owns the loopback [`Endpoint`], the [`tokens`] file,
//! and the read-only [`settings`] that resolve the endpoint and serving knobs.
//!
//! **The shared dependency is not a channel.** Both sides reading the same
//! convention out of the same crate is what keeps them from drifting; it is
//! not a way for them to talk. Client and host coordinate over loopback HTTP
//! and nowhere else.
//!
//! # The endpoint is a convention, not a discovery
//!
//! There is no endpoint file and no discovery handshake. A channel has one
//! default port, fixed at compile time and reached through
//! [`default_endpoint`], and a host listens on it while a client dials it. The
//! two channels' defaults differ, so a dev host and a live host started with
//! no arguments coexist on one machine.
//!
//! **That is a default, not a wall.** [`Endpoint::at`] names any port, which
//! is what a `--port` override is made of, so a dev build can be pointed at a
//! live host's socket by an explicit act. What the channel separates
//! structurally is machine-local *state*: the two channels' directory trees
//! share no path, and no argument reaches across them because no API takes a
//! channel.

pub mod host_log;
pub mod service;
pub mod settings;
pub mod tokens;

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use crate::error::{ConfigError, io};
use crate::{Channel, ConfigDirs};

/// Whether the channel's config directory stands, as `doctor` reports the
/// installation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigDirectory {
    /// A directory is at the name, or a link that resolves to one.
    Present,
    /// Nothing is at the name.
    Absent,
    /// Something other than a directory is at the name.
    NotADirectory,
}

/// The config directory's state. Looks only: creates nothing. A link at the
/// name that points at nothing is refused as state that moved rather than
/// read as a first run.
#[allow(clippy::disallowed_methods)] // Config-directory state: this crate owns it.
pub fn config_directory(dirs: &ConfigDirs) -> Result<ConfigDirectory, ConfigError> {
    let path = dirs.config_dir();
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(ConfigDirectory::Present),
        Ok(_) => Ok(ConfigDirectory::NotADirectory),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::symlink_metadata(path) {
                Ok(_) => Err(ConfigError::DanglingSymlink {
                    path: path.to_path_buf(),
                }),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    Ok(ConfigDirectory::Absent)
                }
                Err(error) => Err(io("checking the config directory at", path, error)),
            }
        }
        Err(error) => Err(io("reading the type of", path, error)),
    }
}

/// The port a released host listens on by default.
///
/// Chosen from a block the IANA registry leaves unassigned, and below the
/// ephemeral ranges both Linux and macOS allocate out of, so that a host's
/// port is not one an unrelated process may already have been handed.
///
/// Private: [`default_endpoint`] is the door. A caller that names a port names
/// it because somebody asked for that port, not because it copied a constant
/// from the channel it is not.
const LIVE_ENDPOINT_PORT: u16 = 28471;

/// The port a development host listens on by default.
///
/// Adjacent to [`LIVE_ENDPOINT_PORT`] and never equal to it: the two hosts run
/// side by side on one machine, and a shared default would put a dev client's
/// requests on a live host's socket with nobody asking for it.
const DEV_ENDPOINT_PORT: u16 = 28472;

/// Where a host listens, and where a client dials.
///
/// **Loopback only.** The address is not a field: there is no remote host to
/// name, and a value type that could name one would be the first half of
/// remote access arriving without anybody deciding to add it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Endpoint {
    port: u16,
}

impl Endpoint {
    /// The loopback endpoint at `port`.
    ///
    /// The one way to name a port that is not the channel's default, which is
    /// what a `--port` override needs.
    pub const fn at(port: u16) -> Self {
        Endpoint { port }
    }

    pub const fn port(self) -> u16 {
        self.port
    }

    /// The socket address to bind or connect to.
    pub const fn address(self) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.port)
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.address())
    }
}

/// The endpoint this build's channel uses.
///
/// The endpoint everything reaches for unless somebody named another one, and
/// it is a function of the compiled channel alone: nothing takes a channel, so
/// there is no argument that asks for the other one's default.
pub const fn default_endpoint() -> Endpoint {
    match Channel::COMPILED {
        Channel::Dev => Endpoint::at(DEV_ENDPOINT_PORT),
        Channel::Live => Endpoint::at(LIVE_ENDPOINT_PORT),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_ports_are_distinct_and_endpoint_is_loopback() {
        assert_ne!(DEV_ENDPOINT_PORT, LIVE_ENDPOINT_PORT);
        let endpoint = default_endpoint();
        assert_eq!(endpoint.address().ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(
            endpoint.to_string(),
            format!("127.0.0.1:{}", endpoint.port())
        );
        assert_eq!(Endpoint::at(endpoint.port()), endpoint);
    }

    #[test]
    #[cfg(not(feature = "channel-live"))]
    fn a_dev_build_dials_the_dev_port() {
        assert_eq!(default_endpoint().port(), DEV_ENDPOINT_PORT);
    }

    #[test]
    #[cfg(feature = "channel-live")]
    fn a_live_build_dials_the_live_port() {
        assert_eq!(default_endpoint().port(), LIVE_ENDPOINT_PORT);
    }
}
