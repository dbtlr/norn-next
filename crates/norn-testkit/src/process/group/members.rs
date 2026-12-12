//! Linux's view of who is still in a process group, read from `/proc`.
//!
//! [`super::OwnedProcessGroup::close`] asks one question here: is the exited,
//! unreaped leader the only process left in the group? `killpg` cannot answer
//! it, because on Linux signalling a group that holds only a zombie succeeds.
//! Recovery asks a second: how many processes are in a group
//! ([`process_group_count`]).
//!
//! The leader question's answer is "yes" only when it is proved. Every doubt
//! reads as "no", which keeps the full signal-delivery window: `/proc` was
//! mounted for another pid namespace (its `self` link does not name this
//! process), `/proc` cannot be listed or an entry of the listing cannot be
//! read, a member's `stat` cannot be read for a reason other than the process
//! having gone, a `stat` line does not parse, the leader is not in the listing
//! as a zombie of the group, or any other process is in the group in any state.
//!
//! A zombie that is not the leader counts as a member, conservatively: it may be
//! a member the group's `SIGKILL` did not reach, because `/proc` shows only its
//! main thread's state and says nothing of whether the signal was delivered to
//! it. The leader's own zombie state carries no such doubt only because the
//! caller also has `waitid` report the leader ended, which the kernel does only
//! once every thread of it has exited. A zombie non-leader is reaped by its
//! parent or by `init`, so counting it costs at most a few more poll gaps of the
//! window.

use std::ffi::OsString;
use std::io;

use crate::process::identity::LinuxStat;

/// Whether `/proc` shows the group `pgid` holding nothing but its own leader,
/// as a zombie. One pass over `/proc`: a directory listing and one `stat` read
/// per process on the machine.
pub(super) fn only_the_exited_leader_remains(pgid: libc::pid_t) -> bool {
    let own_pid = libc::pid_t::try_from(std::process::id()).ok();
    own_pid.is_some_and(|own_pid| scan(&KernelProcessTable, own_pid, pgid))
}

/// What the scan and the count read of the kernel's process table. [`KernelProcessTable`]
/// reads `/proc`; the tests stand in for each way that read can fail.
trait ProcessTable {
    /// The process ID `/proc/self` names, which is the reader's own only when
    /// `/proc` was mounted for the reader's pid namespace.
    fn self_pid(&self) -> io::Result<libc::pid_t>;
    /// The names of the entries in `/proc`, each of which may fail to read.
    fn entries(&self) -> io::Result<Vec<io::Result<OsString>>>;
    /// The bytes of `/proc/<pid>/stat`.
    fn stat(&self, pid: libc::pid_t) -> io::Result<Vec<u8>>;
    /// The process group of one process, as the kernel's `getpgid` answers it.
    fn process_group(&self, pid: libc::pid_t) -> io::Result<libc::pid_t>;
}

struct KernelProcessTable;

#[allow(clippy::disallowed_methods)] // Harness process cleanup: reading the kernel's process table.
impl ProcessTable for KernelProcessTable {
    fn self_pid(&self) -> io::Result<libc::pid_t> {
        std::fs::read_link("/proc/self")?
            .to_str()
            .and_then(|name| name.parse().ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "/proc/self does not name a process ID",
                )
            })
    }

    fn entries(&self) -> io::Result<Vec<io::Result<OsString>>> {
        Ok(std::fs::read_dir("/proc")?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect())
    }

    fn stat(&self, pid: libc::pid_t) -> io::Result<Vec<u8>> {
        std::fs::read(format!("/proc/{pid}/stat"))
    }

    fn process_group(&self, pid: libc::pid_t) -> io::Result<libc::pid_t> {
        // SAFETY: `getpgid` takes a plain integer and touches no memory.
        match unsafe { libc::getpgid(pid) } {
            -1 => Err(io::Error::last_os_error()),
            pgid => Ok(pgid),
        }
    }
}

/// Count members of `pgid` through the guarded kernel process table.
///
/// A process that vanishes between listing and stat (`NotFound` or `ESRCH`)
/// is skipped. A process whose `stat` the reader is refused (`EPERM` or
/// `EACCES`, as a `/proc` mounted with `hidepid=1` does for another user's
/// process) is placed by `getpgid` instead, which still answers there; a
/// process that vanishes during that call is skipped too. A pid-namespace
/// mismatch, failed listing or listing entry, any other stat-read failure, any
/// other `getpgid` failure, or an unparseable stat line returns `Err`.
///
/// A `/proc` that hides other users' processes from the listing (`hidepid=2`)
/// cannot show them, so such a process is not counted.
pub(in crate::process) fn process_group_count(pgid: libc::pid_t) -> io::Result<usize> {
    let own_pid = libc::pid_t::try_from(std::process::id())
        .map_err(|_| io::Error::other("this process ID does not fit pid_t"))?;
    count(&KernelProcessTable, own_pid, pgid)
}

fn count(table: &impl ProcessTable, own_pid: libc::pid_t, pgid: libc::pid_t) -> io::Result<usize> {
    let mut count = 0;
    walk_group(table, own_pid, pgid, true, |_, _| {
        count += 1;
        true
    })?;
    Ok(count)
}

fn scan(table: &impl ProcessTable, own_pid: libc::pid_t, pgid: libc::pid_t) -> bool {
    let mut leader_seen = false;
    // A refused stat stays unknown here: the leader's zombie state needs it.
    let complete = walk_group(table, own_pid, pgid, false, |pid, stat| {
        if pid != pgid || stat.is_none_or(|stat| stat.state().ok() != Some(b'Z')) {
            return false;
        }
        leader_seen = true;
        true
    });
    complete.unwrap_or(false) && leader_seen
}

// `own_pid` is the reader's ID in its own pid namespace. The visitor may stop
// early once a group member disproves the cleanup scan's claim. It receives no
// `stat` for a member placed by `getpgid` after a permission-refused read, which
// only happens when `getpgid_on_refusal` is set.
fn walk_group(
    table: &impl ProcessTable,
    own_pid: libc::pid_t,
    pgid: libc::pid_t,
    getpgid_on_refusal: bool,
    mut visit: impl FnMut(libc::pid_t, Option<LinuxStat<'_>>) -> bool,
) -> io::Result<bool> {
    if table.self_pid()? != own_pid {
        return Err(io::Error::other("/proc names another pid namespace"));
    }
    for entry in table.entries()? {
        let name = entry?;
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        let stat = match table.stat(pid) {
            Ok(stat) => stat,
            Err(error) if vanished(&error) => continue,
            Err(error) if getpgid_on_refusal && error.kind() == io::ErrorKind::PermissionDenied => {
                match table.process_group(pid) {
                    Ok(group) if group == pgid && !visit(pid, None) => return Ok(false),
                    Ok(_) => continue,
                    Err(error) if vanished(&error) => continue,
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        let stat = LinuxStat::parse(pid, &stat)?;
        if stat.pgrp()? == pgid && !visit(pid, Some(stat)) {
            return Ok(false);
        }
    }
    Ok(true)
}

// A process that ended between the listing and the read is gone, not unknown.
fn vanished(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN_PID: libc::pid_t = 10;
    const LEADER: libc::pid_t = 100;
    const OTHER: libc::pid_t = 200;

    // A process table that answers from fixed data, so each doubt the scan can
    // meet is set up on its own against a table that would otherwise prove the
    // leader alone.
    struct FixedTable {
        self_pid: io::Result<libc::pid_t>,
        listing: Option<Vec<Result<&'static str, libc::c_int>>>,
        stats: Vec<(libc::pid_t, Result<&'static [u8], libc::c_int>)>,
        // What `getpgid` answers per pid; an unscripted pid fails with EIO.
        groups: Vec<(libc::pid_t, Result<libc::pid_t, libc::c_int>)>,
    }

    impl FixedTable {
        // The leader as a zombie of its own group, and one unrelated process.
        fn proving() -> FixedTable {
            FixedTable {
                self_pid: Ok(OWN_PID),
                listing: Some(vec![Ok("self"), Ok("100"), Ok("200")]),
                stats: vec![
                    (LEADER, Ok(b"100 (sh) Z 1 100 100 0")),
                    (OTHER, Ok(b"200 (init) S 0 200 200 0")),
                ],
                groups: Vec::new(),
            }
        }

        fn with_other_stat(mut self, stat: Result<&'static [u8], libc::c_int>) -> FixedTable {
            self.stats.retain(|(pid, _)| *pid != OTHER);
            self.stats.push((OTHER, stat));
            self
        }

        // `OTHER`'s stat is refused for permission and `getpgid` answers `group`.
        fn with_other_refused(mut self, group: Result<libc::pid_t, libc::c_int>) -> FixedTable {
            self.groups.push((OTHER, group));
            self.with_other_stat(Err(libc::EPERM))
        }
    }

    impl ProcessTable for FixedTable {
        fn self_pid(&self) -> io::Result<libc::pid_t> {
            match &self.self_pid {
                Ok(pid) => Ok(*pid),
                Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
            }
        }

        fn entries(&self) -> io::Result<Vec<io::Result<OsString>>> {
            let listing = self
                .listing
                .as_ref()
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EACCES))?;
            Ok(listing
                .iter()
                .map(|entry| {
                    entry
                        .map(OsString::from)
                        .map_err(io::Error::from_raw_os_error)
                })
                .collect())
        }

        fn stat(&self, pid: libc::pid_t) -> io::Result<Vec<u8>> {
            match self.stats.iter().find(|(listed, _)| *listed == pid) {
                Some((_, Ok(stat))) => Ok(stat.to_vec()),
                Some((_, Err(errno))) => Err(io::Error::from_raw_os_error(*errno)),
                None => Err(io::Error::from_raw_os_error(libc::ENOENT)),
            }
        }

        fn process_group(&self, pid: libc::pid_t) -> io::Result<libc::pid_t> {
            match self.groups.iter().find(|(listed, _)| *listed == pid) {
                Some((_, Ok(group))) => Ok(*group),
                Some((_, Err(errno))) => Err(io::Error::from_raw_os_error(*errno)),
                None => Err(io::Error::from_raw_os_error(libc::EIO)),
            }
        }
    }

    #[test]
    fn counting_includes_group_members_and_skips_vanished() {
        assert_eq!(count(&FixedTable::proving(), OWN_PID, LEADER).unwrap(), 1);
        let table = FixedTable::proving().with_other_stat(Ok(b"200 (sleep) S 100 100 100 0"));
        assert_eq!(count(&table, OWN_PID, LEADER).unwrap(), 2);
        assert_eq!(count(&table, OWN_PID, OTHER).unwrap(), 0);
        for errno in [libc::ENOENT, libc::ESRCH] {
            let vanished = FixedTable::proving().with_other_stat(Err(errno));
            assert_eq!(count(&vanished, OWN_PID, LEADER).unwrap(), 1);
        }
    }

    #[test]
    fn counting_rejects_namespace_listing_entry_and_stat_errors() {
        let mut ns = FixedTable::proving();
        ns.self_pid = Ok(OWN_PID + 1);
        assert!(count(&ns, OWN_PID, LEADER).is_err());

        for stat in [&b"200 (init"[..], b"200 (init) S 0", b"200 (init) S 0 x"] {
            assert!(
                count(
                    &FixedTable::proving().with_other_stat(Ok(stat)),
                    OWN_PID,
                    LEADER
                )
                .is_err()
            );
        }

        let mut unlistable = FixedTable::proving();
        unlistable.listing = None;
        assert!(count(&unlistable, OWN_PID, LEADER).is_err());

        let mut bad_entry = FixedTable::proving();
        bad_entry.listing.as_mut().unwrap().push(Err(libc::EIO));
        assert!(count(&bad_entry, OWN_PID, LEADER).is_err());

        let mut io_stat = FixedTable::proving().with_other_stat(Err(libc::EIO));
        io_stat.groups.push((OTHER, Ok(LEADER)));
        assert!(count(&io_stat, OWN_PID, LEADER).is_err());
    }

    #[test]
    fn counting_handles_permission_refused_getpgid_fallback() {
        for refusal in [libc::EPERM, libc::EACCES] {
            let mut table = FixedTable::proving().with_other_refused(Ok(LEADER));
            table.stats.retain(|(pid, _)| *pid != OTHER);
            table.stats.push((OTHER, Err(refusal)));
            table.listing = Some(vec![Ok("self"), Ok("200"), Ok("100")]);
            assert_eq!(
                count(&table, OWN_PID, LEADER).unwrap(),
                2,
                "errno {refusal}"
            );
        }
        assert_eq!(
            count(
                &FixedTable::proving().with_other_refused(Ok(OTHER)),
                OWN_PID,
                LEADER
            )
            .unwrap(),
            1
        );
        for errno in [libc::ESRCH, libc::ENOENT] {
            assert_eq!(
                count(
                    &FixedTable::proving().with_other_refused(Err(errno)),
                    OWN_PID,
                    LEADER
                )
                .unwrap(),
                1
            );
        }
        assert!(
            count(
                &FixedTable::proving().with_other_refused(Err(libc::EIO)),
                OWN_PID,
                LEADER
            )
            .is_err()
        );
    }

    #[test]
    fn scan_proves_zombie_leader_alone_and_skips_vanished() {
        assert!(scan(&FixedTable::proving(), OWN_PID, LEADER));
        for errno in [libc::ENOENT, libc::ESRCH] {
            assert!(scan(
                &FixedTable::proving().with_other_stat(Err(errno)),
                OWN_PID,
                LEADER
            ));
        }
    }

    #[test]
    fn scan_fails_closed_on_refusals_namespace_errors_and_other_members() {
        for group in [Ok(LEADER), Ok(OTHER)] {
            assert!(!scan(
                &FixedTable::proving().with_other_refused(group),
                OWN_PID,
                LEADER
            ));
        }

        let mut wrong_ns = FixedTable::proving();
        wrong_ns.self_pid = Ok(OWN_PID + 1);
        assert!(!scan(&wrong_ns, OWN_PID, LEADER));

        let mut no_self = FixedTable::proving();
        no_self.self_pid = Err(io::Error::from_raw_os_error(libc::ENOENT));
        assert!(!scan(&no_self, OWN_PID, LEADER));

        let mut unlistable = FixedTable::proving();
        unlistable.listing = None;
        assert!(!scan(&unlistable, OWN_PID, LEADER));

        let mut bad_entry = FixedTable::proving();
        bad_entry.listing.as_mut().unwrap().push(Err(libc::EIO));
        assert!(!scan(&bad_entry, OWN_PID, LEADER));

        for errno in [libc::EACCES, libc::EIO] {
            assert!(!scan(
                &FixedTable::proving().with_other_stat(Err(errno)),
                OWN_PID,
                LEADER
            ));
        }
        for stat in [
            &b"200 (init"[..],
            b"200 (init) S 0 x",
            b"200 (\xff) S 0 200 \xff",
        ] {
            assert!(!scan(
                &FixedTable::proving().with_other_stat(Ok(stat)),
                OWN_PID,
                LEADER
            ));
        }
        for leader_stat in [&b"100 (sh) ZZ 1 100 100 0"[..], b"100 (sh) S 1 100 100 0"] {
            let mut t = FixedTable::proving();
            t.stats[0].1 = Ok(leader_stat);
            assert!(!scan(&t, OWN_PID, LEADER));
        }
        let mut missing_leader = FixedTable::proving();
        missing_leader.listing = Some(vec![Ok("self"), Ok("200")]);
        assert!(!scan(&missing_leader, OWN_PID, LEADER));

        for member_stat in [
            &b"200 (sleep) S 100 100 100 0"[..],
            b"200 (sleep) Z 100 100 100 0",
        ] {
            assert!(!scan(
                &FixedTable::proving().with_other_stat(Ok(member_stat)),
                OWN_PID,
                LEADER
            ));
        }
    }

    #[test]
    fn kernel_proc_table_reads_self_and_sees_live_group() {
        let own_pid = libc::pid_t::try_from(std::process::id()).unwrap();
        assert_eq!(KernelProcessTable.self_pid().unwrap(), own_pid);
        assert!(!only_the_exited_leader_remains(unsafe { libc::getpgrp() }));
    }
}
