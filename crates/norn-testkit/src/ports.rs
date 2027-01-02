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
//!
//! **A process owns the ports it is issued.** The range is divided into blocks
//! of 100. A process claims a block by listening on `0.0.0.0` at the block's
//! first port, keeps that listener until it exits, and issues only the block's
//! other ports. No other process that claims its blocks here is issued them,
//! so a port stays the case's while nothing is bound there, or between one
//! listener and the next. The claim is held by the kernel: every checkout,
//! user and temporary directory on the machine sees it, and it ends when the
//! process does, however it dies. The listener is a wildcard one because macOS
//! lets a loopback bind pass beside a wildcard listener.
//!
//! What a claim does not cover:
//!
//! - A program that claims nothing can bind any port. Each port is bind-checked
//!   as it is issued, and not after.
//! - A block is free again once its process exits, though a host that process
//!   started may still use one of its ports.
//! - A child forked without an exec holds the claim until it exits. The
//!   listener is close-on-exec, so a child that execs does not keep it. macOS
//!   sets that flag after it makes the socket, so a child another thread spawns
//!   in between can keep the claim too.

use std::net::{Ipv4Addr, TcpListener};
use std::sync::Mutex;

/// The issued range. Linux's ephemeral range starts at 32768 by default, and
/// macOS's at 49152.
const ISSUE_FROM: u16 = 20_000;
const ISSUE_BELOW: u16 = 30_000;

/// The ports of one block, its claimed first port included.
const BLOCK: u16 = 100;
const BLOCKS: u16 = (ISSUE_BELOW - ISSUE_FROM) / BLOCK;

/// The blocks this process owns, and how far it has issued them. Every port is
/// issued once. The kernel reuses a port as soon as its listener drops, so two
/// cases in one test binary could otherwise be handed the same port: one case's
/// host not yet bound, another's relay helper bound on the port the first
/// dropped.
struct Claims {
    /// The block this process tries first. It tries the others in order.
    first: u16,
    /// How many blocks it has tried to claim.
    tried: u16,
    /// The next port to issue, and the end of the newest owned block.
    next: u16,
    end: u16,
    /// The claims, which last as long as the process.
    held: Vec<TcpListener>,
}

impl Claims {
    fn starting_at(first: u16) -> Claims {
        Claims {
            first: first % BLOCKS,
            tried: 0,
            next: 0,
            end: 0,
            held: Vec::new(),
        }
    }

    /// The next port of an owned block, claiming another block when the newest
    /// has run out. A block whose first port is held is passed over. `None`
    /// once every block has been tried.
    fn next_port(&mut self) -> Option<u16> {
        while self.next == self.end {
            if self.tried == BLOCKS {
                return None;
            }
            let base = ISSUE_FROM + (self.first + self.tried) % BLOCKS * BLOCK;
            self.tried += 1;
            if let Ok(claim) = TcpListener::bind((Ipv4Addr::UNSPECIFIED, base)) {
                self.held.push(claim);
                self.next = base + 1;
                self.end = base + BLOCK;
            }
        }
        let port = self.next;
        self.next += 1;
        Some(port)
    }
}

static CLAIMS: Mutex<Option<Claims>> = Mutex::new(None);

/// Run `act` on this process's claims, made on first use. The first block tried
/// follows from the process id, so processes mostly start apart.
fn with_claims<T>(act: impl FnOnce(&mut Claims) -> T) -> T {
    let mut claims = CLAIMS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    act(claims.get_or_insert_with(|| {
        let spread = std::process::id().wrapping_mul(2_654_435_761);
        Claims::starting_at((spread % u32::from(BLOCKS)) as u16)
    }))
}

fn bind_unissued_at(address: Ipv4Addr) -> TcpListener {
    // A port whose bind fails is skipped: a program that claims nothing can
    // hold it. macOS lets a loopback bind pass beside such a program's wildcard
    // listener, so a loopback request checks the wildcard first. A wildcard
    // request on macOS can still land beside its loopback listener.
    while let Some(port) = with_claims(Claims::next_port) {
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
/// the default ephemeral range, no outgoing connection takes it either, and no
/// process that claims its blocks here is issued it. A program that claims
/// nothing may still take it before the caller binds it; that race is accepted,
/// because the caller hands the port to a host that binds it.
pub fn free_port() -> u16 {
    bind_unissued()
        .local_addr()
        .expect("reading the port the listener holds")
        .port()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::io::{BufRead, BufReader};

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

    /// Names the block a holder process tries first, and makes the holder run.
    const HOLDER_BLOCK: &str = "NORN_TEST_PORT_HOLDER_BLOCK";
    /// More ports than one block issues, so a holder claims a second block.
    const HELD_PORTS: usize = BLOCK as usize + 20;

    /// Not a case: the body of the process [`Holder`] starts. It takes its
    /// ports through the public door, starts a child of its own as a case starts
    /// a host, prints its ports and claims, and lives until its input ends. The
    /// child lives that long too, even when this process is killed.
    #[test]
    #[ignore = "run by the cases that start a second process"]
    #[allow(clippy::disallowed_macros)] // The report the starting case reads.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)]
    fn hold_ports_for_another_process() {
        let Ok(block) = std::env::var(HOLDER_BLOCK) else {
            return;
        };
        with_claims(|claims| *claims = Claims::starting_at(block.parse().unwrap()));
        let ports: Vec<String> = (0..HELD_PORTS).map(|_| free_port().to_string()).collect();
        let claimed: Vec<String> = with_claims(|claims| {
            let held = claims.held.iter();
            held.map(|claim| claim.local_addr().unwrap().port().to_string())
                .collect()
        });
        let mut host = std::process::Command::new("cat")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        println!("claimed {} issued {}", claimed.join(","), ports.join(","));
        let _ = host.wait();
    }

    /// A second live process holding ports. It is killed when dropped.
    #[allow(clippy::disallowed_types)] // Harness scaffolding: a second process.
    struct Holder {
        child: std::process::Child,
        /// The input of the holder and of its child, which end when it closes.
        _input: std::process::ChildStdin,
        claimed: Vec<u16>,
        issued: Vec<u16>,
    }

    impl Holder {
        /// This test binary again, running only the holder body. Returns once
        /// it holds its ports.
        #[allow(clippy::disallowed_methods, clippy::disallowed_types)]
        fn starting_at(block: u16) -> Holder {
            use std::process::{Command, Stdio};
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "ports::tests::hold_ports_for_another_process"])
                .args(["--ignored", "--nocapture"])
                .env(HOLDER_BLOCK, block.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let lines = BufReader::new(child.stdout.take().unwrap()).lines();
            let report = lines
                .map(Result::unwrap)
                .find_map(|line| Some(line.split_once("claimed ")?.1.to_owned()))
                .expect("the holder ended before it reported its ports");
            let (claimed, issued) = report.split_once(" issued ").unwrap();
            let ports = |list: &str| list.split(',').map(|port| port.parse().unwrap()).collect();
            Holder {
                _input: child.stdin.take().unwrap(),
                child,
                claimed: ports(claimed),
                issued: ports(issued),
            }
        }

        fn kill(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    impl Drop for Holder {
        fn drop(&mut self) {
            self.kill();
        }
    }

    /// Whether a wildcard bind of `port`, which is what a claim is, succeeds.
    fn claimable(port: u16) -> bool {
        TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok()
    }

    /// **Two live processes that start at one block are issued different
    /// ports**, past the end of their first blocks too, and neither is issued a
    /// claimed port.
    #[test]
    fn two_processes_starting_at_one_block_are_issued_different_ports() {
        let block = (std::process::id() % u32::from(BLOCKS)) as u16;
        let one = Holder::starting_at(block);
        let other = Holder::starting_at(block);
        let issued: HashSet<u16> = one.issued.iter().chain(&other.issued).copied().collect();
        assert_eq!(issued.len(), 2 * HELD_PORTS, "a port was issued twice");
        for claim in one.claimed.iter().chain(&other.claimed) {
            assert!(!issued.contains(claim), "claimed port {claim} was issued");
        }
    }

    /// **A claim lasts as long as its process and no longer**: another process
    /// is refused it while the owner lives, and takes it once the owner is
    /// killed, though a child it started is still running.
    ///
    /// Any test process may claim a freed block before this one looks, so a
    /// block found held says nothing by itself. A claim that did outlive its
    /// owner would be held every time.
    #[test]
    fn a_killed_processs_blocks_can_be_claimed_again() {
        let block = (std::process::id() % u32::from(BLOCKS)) as u16 + BLOCKS / 2;
        let freed = (0..10).any(|_| {
            let mut owner = Holder::starting_at(block);
            assert!(owner.claimed.len() >= 2, "{:?}", owner.claimed);
            for &claim in &owner.claimed {
                assert!(!claimable(claim), "{claim} was claimed twice");
            }
            owner.kill();
            owner.claimed.iter().all(|&claim| claimable(claim))
        });
        assert!(freed, "the claims of every owner outlived it");
    }
}
