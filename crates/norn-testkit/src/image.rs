//! The running executable's own mapped pages: making them all resident, and
//! reading how much of them is.
//!
//! **Why a measured child prefaults its executable.** A child's peak resident
//! set carries the executable's file-backed pages, and how many of them are
//! resident depends on which code the child ran: the kernel maps a page the
//! child touches and, through fault-around, the cached pages in a window
//! around it. Two children of one binary that run different code therefore
//! hold different parts of it, and a difference between their peaks keeps a
//! term that grows with the codebase. [`prefault`] makes **every
//! executable-file mapping** wholly resident, so that term is the whole
//! file's mapped size in every child, by construction.
//!
//! An executable-file mapping is a readable mapping of the executable's own
//! file, whatever its other permissions: code, read-only data such as
//! `.rodata`, `.eh_frame` and `.gcc_except_table`, and the file-backed part of
//! the writable data. Naming them by file rather than by segment is what keeps
//! a linker layout that splits or merges segments covered.
//!
//! On Linux the mappings are read from `/proc/self/maps`, made resident with
//! `madvise(MADV_POPULATE_READ)`, or one byte read per page where the kernel
//! refuses that advice (before 5.14), and their residency is read from
//! `/proc/self/smaps`. On macOS the main image's readable segments are walked
//! from its Mach-O load commands and one byte is read per page of each
//! segment's file-backed part. A subject that runs no harness of its own, such
//! as a real server, is prefaulted by its ancestor through `/proc/<pid>/mem`
//! with [`prefault_process`], on Linux only. **Residency is read on Linux
//! only**: macOS reports no per-mapping resident size a process can read about
//! itself without a task port, and its readings gate nothing.

use std::io;

/// How much of the executable's mapped file is resident, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Residency {
    /// The summed size of every executable-file mapping.
    pub mapped: u64,
    /// The summed resident size of those mappings.
    pub resident: u64,
}

/// A child's two residency readings: one taken just after [`prefault`], and
/// one taken as the child ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResidencyReport {
    pub after_prefault: Residency,
    pub at_end: Residency,
}

/// The prefix of the line a child prints its [`ResidencyReport`] on.
const REPORT_PREFIX: &str = "executable residency";

impl ResidencyReport {
    /// The line a child prints, which [`ResidencyReport::from_stdout`] reads.
    pub fn line(&self) -> String {
        format!(
            "{REPORT_PREFIX} mapped {} after-prefault {} mapped-at-end {} at-end {}",
            self.after_prefault.mapped,
            self.after_prefault.resident,
            self.at_end.mapped,
            self.at_end.resident
        )
    }

    /// The report a child printed in `stdout`, or `None` when it printed none.
    /// A line that starts like a report and does not parse is an error, and so
    /// is a second report.
    pub fn from_stdout(stdout: &str) -> Result<Option<ResidencyReport>, String> {
        let mut found = None;
        for line in stdout
            .lines()
            .filter(|line| line.starts_with(REPORT_PREFIX))
        {
            let tokens: Vec<&str> = line[REPORT_PREFIX.len()..].split_whitespace().collect();
            let number = |text: &str| {
                text.parse::<u64>()
                    .map_err(|problem| format!("the child reported `{line}`: {problem}"))
            };
            let report = match tokens.as_slice() {
                [
                    "mapped",
                    mapped,
                    "after-prefault",
                    after,
                    "mapped-at-end",
                    mapped_end,
                    "at-end",
                    end,
                ] => ResidencyReport {
                    after_prefault: Residency {
                        mapped: number(mapped)?,
                        resident: number(after)?,
                    },
                    at_end: Residency {
                        mapped: number(mapped_end)?,
                        resident: number(end)?,
                    },
                },
                _ => {
                    return Err(format!(
                        "the child reported `{line}`, which is no residency"
                    ));
                }
            };
            if found.replace(report).is_some() {
                return Err(format!("the child reported its residency twice: {stdout}"));
            }
        }
        Ok(found)
    }

    /// The executable's resident bytes, when every executable-file mapping
    /// was wholly resident both after the prefault and at the end.
    ///
    /// **A partial residency is a failed instrument**, not a cheaper child:
    /// the code term a difference between two children cancels is the whole
    /// file only when both hold all of it. So a mapping that the prefault
    /// left short, or that lost pages before the child ended, fails here and
    /// names the readings, as does a mapping that changed size or reads empty.
    pub fn wholly_resident(&self) -> Result<u64, String> {
        let ResidencyReport {
            after_prefault,
            at_end,
        } = *self;
        let named = || {
            format!(
                "{} of {} bytes resident after the prefault, {} of {} at the end",
                after_prefault.resident, after_prefault.mapped, at_end.resident, at_end.mapped
            )
        };
        if after_prefault.mapped == 0 {
            return Err(format!(
                "the child found no executable-file mapping to measure: {}",
                named()
            ));
        }
        if after_prefault.mapped != at_end.mapped {
            return Err(format!(
                "the executable's mappings changed size while the child ran: {}",
                named()
            ));
        }
        if after_prefault.resident != after_prefault.mapped || at_end.resident != at_end.mapped {
            return Err(format!(
                "the executable was not wholly resident, so the code term does not cancel: {}",
                named()
            ));
        }
        Ok(at_end.resident)
    }
}

/// Make every executable-file mapping of this process wholly resident.
///
/// Call it only while no other thread of the process writes to the
/// executable's data segment, as at a measured child's harness entry: where
/// the advice is unavailable (macOS, or Linux before 5.14) it reads one byte
/// of every page, writable ones included, and a concurrent write there would
/// race that read.
pub fn prefault() -> io::Result<()> {
    platform::prefault()
}

/// Make every executable-file mapping of another process, `pid`, wholly
/// resident, and read how much of them is then, or `None` on a platform that
/// does not report it.
///
/// **This is [`prefault`] for a subject the suite does not build**, such as
/// the real `norn serve`, which runs no harness of its own. On Linux this
/// process reads every page of those mappings through `/proc/<pid>/mem`. The
/// kernel faults each page into the target's own page tables, so the pages
/// count in the target's resident set and in its peak, as if it had touched
/// them itself. Reading another process's memory needs the right to trace it,
/// which an ancestor of the target holds under Yama's default scope. Elsewhere
/// this does nothing and reports `None`: a macOS reading gates nothing.
///
/// **Call it only once the target's own code has answered**, as by a byte on
/// a pipe or a first reply. `/proc/<pid>/exe` names a new image before the
/// `exec` has mapped its segments, so an earlier call finds no mapping of the
/// executable, or prefaults only the ones mapped so far.
pub fn prefault_process(pid: libc::pid_t) -> io::Result<Option<Residency>> {
    platform::prefault_process(pid)
}

/// How much of another process's executable-file mappings is resident, or
/// `None` on a platform that does not report it.
pub fn residency_of(pid: libc::pid_t) -> io::Result<Option<Residency>> {
    platform::residency_of(pid)
}

/// How much of this process's executable-file mappings is resident, or
/// `None` on a platform that does not report it.
pub fn residency() -> io::Result<Option<Residency>> {
    platform::residency()
}

/// A file's identity as `/proc/<pid>/maps` states it: the device's major and
/// minor numbers and the inode.
///
/// **Mappings are matched by identity, not by pathname.** The kernel escapes a
/// newline in a mapped path, and `/proc/<pid>/exe` does not, so a path
/// comparison would reject every mapping of an executable under such a
/// directory. The device and inode name the file whatever its path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
    major: u32,
    minor: u32,
    inode: u64,
}

/// The executable-file mappings in `maps`, the bytes of `/proc/self/maps`, as
/// `(start, end)` address pairs: the readable mappings of the file `exe`.
///
/// A mapping that cannot be read cannot be resident, so a `---p` guard mapping
/// of the file, which some layouts carry, is neither prefaulted nor counted.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn executable_mappings(maps: &[u8], exe: FileIdentity) -> Vec<(usize, usize)> {
    maps.split(|&byte| byte == b'\n')
        .filter_map(|line| {
            let mapping = Mapping::parse(line)?;
            (mapping.file == exe && mapping.readable).then_some((mapping.start, mapping.end))
        })
        .collect()
}

/// The residency `smaps`, the bytes of `/proc/self/smaps`, gives the readable
/// mappings of the file `exe`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn executable_residency(smaps: &[u8], exe: FileIdentity) -> Residency {
    let mut residency = Residency {
        mapped: 0,
        resident: 0,
    };
    let mut counting = false;
    for line in smaps.split(|&byte| byte == b'\n') {
        if let Some(mapping) = Mapping::parse(line) {
            counting = mapping.file == exe && mapping.readable;
            if counting {
                residency.mapped += (mapping.end - mapping.start) as u64;
            }
        } else if counting && let Some(field) = line.strip_prefix(b"Rss:") {
            let field = String::from_utf8_lossy(field);
            let kib = field.trim().trim_end_matches("kB").trim();
            residency.resident += kib.parse::<u64>().unwrap_or(0) * 1024;
        }
    }
    residency
}

/// One mapping line of `/proc/self/maps` or `/proc/self/smaps`.
struct Mapping {
    start: usize,
    end: usize,
    readable: bool,
    file: FileIdentity,
}

impl Mapping {
    /// The mapping `line` states, or `None` for a line that states none, such
    /// as an `smaps` field line.
    ///
    /// The first five fields are address range, permissions, offset, device
    /// and inode; the path after them is not read, so a filename that is not
    /// UTF-8 cannot fail the parse.
    fn parse(line: &[u8]) -> Option<Mapping> {
        let mut fields = line
            .split(|&byte| byte == b' ')
            .filter(|field| !field.is_empty());
        let range = std::str::from_utf8(fields.next()?).ok()?;
        let permissions = fields.next()?;
        let _offset = fields.next()?;
        let device = std::str::from_utf8(fields.next()?).ok()?;
        let inode = std::str::from_utf8(fields.next()?).ok()?;
        let (start, end) = range.split_once('-')?;
        let start = usize::from_str_radix(start, 16).ok()?;
        let end = usize::from_str_radix(end, 16).ok()?;
        if permissions.len() != 4 || end < start {
            return None;
        }
        let (major, minor) = device.split_once(':')?;
        Some(Mapping {
            start,
            end,
            readable: permissions[0] == b'r',
            file: FileIdentity {
                major: u32::from_str_radix(major, 16).ok()?,
                minor: u32::from_str_radix(minor, 16).ok()?,
                inode: inode.parse().ok()?,
            },
        })
    }
}

/// Read one byte of every page of `[start, end)`, which makes each page
/// resident.
///
/// # Safety
///
/// Every page of the range must be mapped readable for as long as this runs,
/// and no other thread may write to the range while it runs: a volatile read
/// is a non-atomic access, so a concurrent write to a writable page of the
/// image (its data segment) would be a data race.
unsafe fn touch(start: usize, end: usize, page: usize) {
    let mut address = start;
    while address < end {
        // SAFETY: the caller guarantees the page is mapped readable and that
        // no other thread writes to it while this runs.
        unsafe { std::ptr::read_volatile(address as *const u8) };
        address += page;
    }
}

/// The system's page size.
fn page_size() -> usize {
    // SAFETY: `sysconf` reads a system constant and has no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(page).unwrap_or(4096)
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{
        FileIdentity, Residency, executable_mappings, executable_residency, page_size, touch,
    };
    use std::io;
    use std::os::unix::fs::MetadataExt;

    /// The identity of the file `/proc/<who>/exe` names, as the maps state it.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: a process's own executable.
    fn exe_identity(who: &str) -> io::Result<FileIdentity> {
        let metadata = std::fs::metadata(format!("/proc/{who}/exe"))?;
        Ok(FileIdentity {
            major: libc::major(metadata.dev()),
            minor: libc::minor(metadata.dev()),
            inode: metadata.ino(),
        })
    }

    #[allow(clippy::disallowed_methods)] // Harness scaffolding: this process's own memory map.
    pub(super) fn prefault() -> io::Result<()> {
        let maps = std::fs::read("/proc/self/maps")?;
        let mappings = executable_mappings(&maps, exe_identity("self")?);
        if mappings.is_empty() {
            return Err(io::Error::other(
                "no readable mapping of this process's executable in /proc/self/maps",
            ));
        }
        let page = page_size();
        for (start, end) in mappings {
            // SAFETY: the range is a mapping this process holds, read from its
            // own map, and the advice only populates page tables for it.
            let advised = unsafe {
                libc::madvise(
                    start as *mut libc::c_void,
                    end - start,
                    libc::MADV_POPULATE_READ,
                )
            };
            if advised != 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::EINVAL) {
                    return Err(error);
                }
                // A kernel before 5.14 does not know the advice: read the
                // range one page at a time instead.
                // SAFETY: the range is a readable mapping of the executable,
                // which stays mapped for the life of the process. `prefault`
                // runs at harness entry, before the child starts any thread
                // of its own, while the test harness's other thread only waits
                // for this one, so nothing writes to the image meanwhile.
                unsafe { touch(start, end, page) };
            }
        }
        Ok(())
    }

    #[allow(clippy::disallowed_methods)] // Harness scaffolding: this process's own memory map.
    pub(super) fn residency() -> io::Result<Option<Residency>> {
        let smaps = std::fs::read("/proc/self/smaps")?;
        Ok(Some(executable_residency(&smaps, exe_identity("self")?)))
    }

    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Harness scaffolding: a measured child's memory.
    pub(super) fn prefault_process(pid: libc::pid_t) -> io::Result<Option<Residency>> {
        use std::os::unix::fs::FileExt;
        let maps = std::fs::read(format!("/proc/{pid}/maps"))?;
        let mappings = executable_mappings(&maps, exe_identity(&pid.to_string())?);
        if mappings.is_empty() {
            return Err(io::Error::other(format!(
                "no readable mapping of process {pid}'s executable in its maps"
            )));
        }
        let memory = std::fs::File::open(format!("/proc/{pid}/mem"))?;
        let mut buffer = vec![0u8; 1 << 20];
        for (start, end) in mappings {
            let mut address = start;
            while address < end {
                let length = (end - address).min(buffer.len());
                memory.read_exact_at(&mut buffer[..length], address as u64)?;
                address += length;
            }
        }
        residency_of(pid)
    }

    /// The target must keep its executable image stable while this reads: an
    /// `exec` between the identity and the `smaps` reading would describe
    /// neither image. A reading that finds no mapping of the executable is an
    /// error for that reason, never zero residency.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: a measured child's memory map.
    pub(super) fn residency_of(pid: libc::pid_t) -> io::Result<Option<Residency>> {
        let smaps = std::fs::read(format!("/proc/{pid}/smaps"))?;
        let residency = executable_residency(&smaps, exe_identity(&pid.to_string())?);
        if residency.mapped == 0 {
            return Err(io::Error::other(format!(
                "no readable mapping of process {pid}'s executable in its smaps"
            )));
        }
        Ok(Some(residency))
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{Residency, page_size, touch};
    use std::io;

    /// The leading fields of a 64-bit Mach-O header, which are all a walk of
    /// its load commands needs.
    #[repr(C)]
    struct MachHeader64 {
        magic: u32,
        cputype: i32,
        cpusubtype: i32,
        filetype: u32,
        ncmds: u32,
        sizeofcmds: u32,
        flags: u32,
        reserved: u32,
    }

    const MH_MAGIC_64: u32 = 0xfeed_facf;

    // dyld's image queries, declared here because libc marks its own
    // declarations deprecated in favour of a crate this workspace does not
    // carry.
    unsafe extern "C" {
        fn _dyld_get_image_header(image_index: u32) -> *const MachHeader64;
        fn _dyld_get_image_vmaddr_slide(image_index: u32) -> isize;
    }

    pub(super) fn prefault() -> io::Result<()> {
        // SAFETY: image 0 is the main executable, which dyld keeps loaded for
        // the life of the process; its header and load commands are mapped
        // readable, and `sizeofcmds` bounds the walk. `touch`'s no-writer
        // condition holds because `prefault` runs at harness entry, before
        // the child starts any thread of its own, while the test harness's
        // other thread only waits for this one.
        unsafe {
            let header = _dyld_get_image_header(0);
            if header.is_null() || (*header).magic != MH_MAGIC_64 {
                return Err(io::Error::other("the main image is not a 64-bit Mach-O"));
            }
            let slide = _dyld_get_image_vmaddr_slide(0);
            let page = page_size();
            let mut command = header.add(1).cast::<u8>();
            let end = command.add((*header).sizeofcmds as usize);
            for _ in 0..(*header).ncmds {
                if command >= end {
                    break;
                }
                let load = command.cast::<libc::load_command>().read_unaligned();
                if load.cmd == libc::LC_SEGMENT_64 {
                    let segment = command.cast::<libc::segment_command_64>().read_unaligned();
                    if segment.initprot & libc::VM_PROT_READ != 0 && segment.filesize > 0 {
                        let start = (segment.vmaddr as isize + slide) as usize;
                        // Only the file-backed part: a segment's zero-filled
                        // tail is not the executable's file.
                        touch(start, start + segment.filesize as usize, page);
                    }
                }
                command = command.add(load.cmdsize as usize);
            }
        }
        Ok(())
    }

    pub(super) fn residency() -> io::Result<Option<Residency>> {
        Ok(None)
    }

    pub(super) fn prefault_process(_pid: libc::pid_t) -> io::Result<Option<Residency>> {
        Ok(None)
    }

    pub(super) fn residency_of(_pid: libc::pid_t) -> io::Result<Option<Residency>> {
        Ok(None)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform {
    use super::Residency;
    use std::io;

    pub(super) fn prefault() -> io::Result<()> {
        Err(io::Error::other(
            "prefaulting the executable is implemented for Linux and macOS only",
        ))
    }

    pub(super) fn residency() -> io::Result<Option<Residency>> {
        Ok(None)
    }

    pub(super) fn prefault_process(_pid: libc::pid_t) -> io::Result<Option<Residency>> {
        Ok(None)
    }

    pub(super) fn residency_of(_pid: libc::pid_t) -> io::Result<Option<Residency>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: FileIdentity = FileIdentity {
        major: 8,
        minor: 1,
        inode: 42,
    };

    /// A map with the executable split over four mappings, one of them a
    /// guard, beside a library and an anonymous mapping.
    const MAPS: &str = "\
00400000-00401000 r--p 00000000 08:01 42   /sandbox/bin/memory-0123
00401000-00405000 r-xp 00001000 08:01 42   /sandbox/bin/memory-0123
00405000-00406000 ---p 00005000 08:01 42   /sandbox/bin/memory-0123
00406000-00408000 rw-p 00005000 08:01 42   /sandbox/bin/memory-0123
7f0000000000-7f0000002000 r-xp 00000000 08:01 7   /usr/lib/libc.so.6
7f0000100000-7f0000101000 rw-p 00000000 00:00 0
";

    #[test]
    fn mappings_and_residency_match_by_executable_identity_only() {
        assert_eq!(
            executable_mappings(MAPS.as_bytes(), EXE),
            vec![
                (0x0040_0000, 0x0040_1000),
                (0x0040_1000, 0x0040_5000),
                (0x0040_6000, 0x0040_8000)
            ]
        );
        let non_utf8 = b"00400000-00401000 r-xp 00000000 08:01 42   /a\\012b/mem\xff\n\
00500000-00501000 r-xp 00000000 08:01 43   /a b/other\n\
00600000-00601000 r-xp 00000000 08:02 42   /a b/other\n";
        assert_eq!(
            executable_mappings(non_utf8, EXE),
            vec![(0x0040_0000, 0x0040_1000)]
        );

        let smaps = "\
00400000-00401000 r--p 00000000 08:01 42   /sandbox/bin/memory-0123
Size:                  4 kB
Rss:                   4 kB
00401000-00405000 r-xp 00001000 08:01 42   /sandbox/bin/memory-0123
Size:                 16 kB
Rss:                  12 kB
00405000-00406000 ---p 00005000 08:01 42   /sandbox/bin/memory-0123
Rss:                   0 kB
7f0000000000-7f0000002000 r-xp 00000000 08:01 7   /usr/lib/libc.so.6
Rss:                   8 kB
";
        assert_eq!(
            executable_residency(smaps.as_bytes(), EXE),
            Residency {
                mapped: 20 * 1024,
                resident: 16 * 1024
            }
        );
    }

    fn report(mapped: u64, after: u64, end: u64) -> ResidencyReport {
        ResidencyReport {
            after_prefault: Residency {
                mapped,
                resident: after,
            },
            at_end: Residency {
                mapped,
                resident: end,
            },
        }
    }

    #[test]
    fn residency_report_validates_wholly_resident_and_roundtrips() {
        assert_eq!(report(8192, 8192, 8192).wholly_resident(), Ok(8192));
        for short in [report(8192, 4096, 8192), report(8192, 8192, 4096)] {
            let err = short.wholly_resident().unwrap_err();
            assert!(err.contains("not wholly resident") && err.contains("4096 of 8192"));
        }
        assert!(report(0, 0, 0).wholly_resident().is_err());
        let mut resized = report(8192, 8192, 8192);
        resized.at_end = Residency {
            mapped: 4096,
            resident: 4096,
        };
        assert!(resized.wholly_resident().is_err());

        let printed = report(8192, 8192, 4096);
        let stdout = format!("attached 3 documents\n{}\n", printed.line());
        assert_eq!(ResidencyReport::from_stdout(&stdout), Ok(Some(printed)));
        assert_eq!(
            ResidencyReport::from_stdout("attached 3 documents\n"),
            Ok(None)
        );
        assert!(
            ResidencyReport::from_stdout(&format!("{}\n{}\n", printed.line(), printed.line()))
                .is_err()
        );
        assert!(ResidencyReport::from_stdout("executable residency mapped x").is_err());
    }

    /// Set in the child [`prefaulting_self_and_child_makes_executable_wholly_resident`]
    /// starts, which is this test again.
    #[cfg(target_os = "linux")]
    const CHILD_ANSWERS: &str = "NORN_IMAGE_CASE_CHILD_ANSWERS";

    /// Wait until the child behind `answers` has written its byte there, which
    /// only its own code can do.
    ///
    /// **`/proc/<pid>/exe` naming the new image is no such sign.** An `exec`
    /// installs that name before it maps the image's segments, one at a time,
    /// so a reading taken on it can meet none of them, or only the ones mapped
    /// so far.
    #[cfg(target_os = "linux")]
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Harness scaffolding: a child's pipe and memory map.
    fn wait_for_answer(
        pid: libc::pid_t,
        answers: &mut std::process::ChildStderr,
    ) -> Result<(), String> {
        use crate::wait::{Budget, Observed, wait_until};
        use std::io::Read;
        use std::os::fd::AsRawFd;
        use std::time::Duration;

        let budget = Budget::new(Duration::from_secs(30), Duration::from_secs(5));
        wait_until("the child to answer from its own code", budget, || {
            let mut ready = libc::pollfd {
                fd: answers.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `ready` is one live `pollfd`, and a zero timeout only
            // asks whether a read of the pipe would return at once.
            if unsafe { libc::poll(&mut ready, 1, 0) } == 1 {
                return Observed::Met(());
            }
            let exe = std::fs::read_link(format!("/proc/{pid}/exe"));
            let maps = std::fs::read(format!("/proc/{pid}/maps")).unwrap_or_default();
            Observed::pending(format!(
                "no answer; its executable is {exe:?} and its maps are:\n{}",
                String::from_utf8_lossy(&maps)
            ))
        })
        .map_err(|failure| failure.to_string())?;
        let mut answer = [0u8; 1];
        answers
            .read_exact(&mut answer)
            .map_err(|error| format!("the child ended before it answered: {error}"))?;
        if answer != *b"x" {
            return Err(format!("the child answered {answer:?}, not its byte"));
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)]
    fn prefaulting_self_and_child_makes_executable_wholly_resident() {
        use std::io::{Read, Write};
        use std::process::Stdio;

        if std::env::var_os(CHILD_ANSWERS).is_some() {
            // Stand still until the parent closes the pipe or kills this child.
            std::io::stderr().write_all(b"x").unwrap();
            let _ = std::io::stdin().read(&mut [0u8; 1]);
            return;
        }

        prefault().unwrap();
        let own_residency = residency().unwrap().unwrap();
        assert!(own_residency.mapped > 0 && own_residency.resident == own_residency.mapped);

        // The child runs this binary because it is far larger than what
        // starting it touches: a small system tool is wholly resident once it
        // runs, and a prefault that did nothing would pass over it. It runs a
        // copy because mappings are matched by device and inode: this process
        // is wholly resident already, so if both ran one file, a reading of
        // this process would pass for a reading of the child. The sandbox
        // holds the copy until the child is reaped.
        let sandbox = crate::process::Sandbox::new(&std::env::temp_dir(), "image-child").unwrap();
        let copy = sandbox
            .install_binary(&std::env::current_exe().unwrap())
            .unwrap();
        let mut child = std::process::Command::new(&copy)
            .args([
                "--exact",
                "image::tests::prefaulting_self_and_child_makes_executable_wholly_resident",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_ANSWERS, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = libc::pid_t::try_from(child.id()).unwrap();
        let _held_open = child.stdin.take().unwrap();
        let mut answers = child.stderr.take().unwrap();
        let readings =
            wait_for_answer(pid, &mut answers).map(|()| (prefault_process(pid), residency_of(pid)));
        child.kill().unwrap();
        child.wait().unwrap();
        let (after_prefault, at_end) = readings.unwrap_or_else(|problem| panic!("{problem}"));
        let after_prefault = after_prefault.unwrap().unwrap();
        let at_end = at_end.unwrap().unwrap();
        assert_eq!(
            ResidencyReport {
                after_prefault,
                at_end
            }
            .wholly_resident(),
            Ok(at_end.resident)
        );
    }
}
