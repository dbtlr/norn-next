//! TCP ports a case can hold or hand to a host, taken below the default range
//! the kernel gives to outgoing connections.
//!
//! **Kernel port 0 is not a free port.** It draws from the same pool outgoing
//! connections do, and that costs a case twice:
//!
//! - A port the case has freed can become another program's source port before
//!   the case or its host binds it again.
//! - On macOS the kernel hands a loopback bind a port on which another
//!   program already has a connection from a different local address. When that
//!   program runs as another user, as system daemons do, macOS refuses a bind
//!   of the wildcard address there, `SO_REUSEADDR` or not. The start's port
//!   probe is such a bind, so the port reads as held although nothing listens
//!   on it.
//!
//! The ports issued here are below the default ephemeral range of Linux and
//! macOS, so on a machine that keeps the default only a program that names one
//! can be on it. A machine configured with a range that reaches below 30000 can
//! meet both problems again.

use std::collections::HashSet;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::Mutex;

/// The issued range. Linux's ephemeral range starts at 32768 by default, and
/// macOS's at 49152.
const ISSUE_FROM: u16 = 20_000;
const ISSUE_BELOW: u16 = 30_000;

/// Every port this process has issued. The kernel reuses a port as soon as
/// its listener drops, so two cases in one test binary could otherwise be
/// handed the same port: one case's host not yet bound, another's relay helper
/// bound on the port the first dropped.
static ISSUED_PORTS: Mutex<Option<HashSet<u16>>> = Mutex::new(None);

/// Record `port` as issued; false when this process had issued it already.
fn issue(port: u16) -> bool {
    ISSUED_PORTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get_or_insert_with(HashSet::new)
        .insert(port)
}

fn bind_unissued_at(address: Ipv4Addr) -> TcpListener {
    // Start at a per-process offset so concurrent test binaries mostly walk
    // different ports. A port whose bind fails is skipped. macOS lets a
    // loopback bind pass beside another process's wildcard listener, so a
    // loopback request checks the wildcard first. A wildcard request on macOS
    // can still land beside another process's loopback listener.
    let span = u32::from(ISSUE_BELOW - ISSUE_FROM);
    let start = std::process::id().wrapping_mul(2_654_435_761) % span;
    for step in 0..span {
        let port = ISSUE_FROM + ((start + step) % span) as u16;
        if !issue(port) {
            continue;
        }
        if address.is_loopback() && TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_err() {
            continue;
        }
        if let Ok(listener) = TcpListener::bind((address, port)) {
            return listener;
        }
    }
    panic!("no unissued port for {address} in {ISSUE_FROM}..{ISSUE_BELOW}");
}

/// A listener on `127.0.0.1` at a port this process has not issued before.
pub fn bind_unissued() -> TcpListener {
    bind_unissued_at(Ipv4Addr::LOCALHOST)
}

/// A listener on `0.0.0.0`, every IPv4 address, at a port this process has not
/// issued before. A case that needs the wildcard held takes it here in one
/// bind: freeing a loopback port and binding the wildcard there leaves a gap
/// another process can take.
pub fn bind_unissued_wildcard() -> TcpListener {
    bind_unissued_at(Ipv4Addr::UNSPECIFIED)
}

/// A port nothing listens on now, never issued before in this process, so two
/// cases in one binary cannot be handed the same one. On a machine that keeps
/// the default ephemeral range, no outgoing connection takes it either. Another
/// process may still take it before the caller binds it; that race
/// is accepted, because the caller hands the port to a host that binds it.
pub fn free_port() -> u16 {
    bind_unissued()
        .local_addr()
        .expect("reading the port the listener holds")
        .port()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A freed port is not issued again**, by any of the three doors, and
    /// every port is below the ephemeral ranges.
    #[test]
    fn every_issued_port_is_new_and_below_the_ephemeral_ranges() {
        let mut ports = HashSet::new();
        for _ in 0..20 {
            let loopback = bind_unissued().local_addr().unwrap();
            let wildcard = bind_unissued_wildcard().local_addr().unwrap();
            assert_eq!(loopback.ip(), Ipv4Addr::LOCALHOST);
            assert_eq!(wildcard.ip(), Ipv4Addr::UNSPECIFIED);
            for port in [loopback.port(), wildcard.port(), free_port()] {
                assert!(port < 32_768, "{port} is in Linux's ephemeral range");
                assert!(ports.insert(port), "{port} was issued twice");
            }
        }
    }
}
