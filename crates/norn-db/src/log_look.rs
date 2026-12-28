//! Whether a write-ahead log still holds every entry that was committed to it,
//! read from its own bytes.
//!
//! SQLite reads a log up to the first frame that does not hold and takes what
//! follows for the rest of an unfinished commit. Where a file was cut or
//! damaged, that passes over committed entries without a word. Two things
//! still tell:
//!
//! - **the log itself**: a commit of the same run of the log that stands after
//!   a frame that does not hold, or content under a header that is none;
//! - **the log's index**, the shared-memory file (`-shm`): it counts the frames
//!   committed, so a log that holds fewer has lost some. Only this tells of a
//!   log cut between two frames.
//!
//! **A sign, never a verdict.** A power cut can keep the last part of a commit
//! nobody was told of and lose its first, which reads the same. Without
//! either file nothing can tell.
//!
//! The layouts are SQLite's published file format ("The Write-Ahead Log" and
//! "WAL-Index Format").

use std::collections::BTreeSet;
use std::io::{ErrorKind, Read};
use std::path::Path;

/// The length of the log's own header.
const HEADER: usize = 32;

/// The length of the header before each frame's page.
const FRAME_HEADER: usize = 24;

/// The first word of a log, whose last bit says how its checksums read words.
const MAGIC: u32 = 0x377f_0682;

/// How far a log was written, as its index counts.
#[derive(Clone, Copy)]
struct Written {
    /// Frames committed to the log since it last began again.
    frames: u32,
    /// How many of them are in the database file too.
    folded: u32,
}

/// What the bytes of a log hold.
#[derive(Default)]
struct Held {
    /// What marks this run of the log, where its header holds.
    salts: Option<[u8; 8]>,
    /// Content stands under a header that is no log's.
    unreadable: bool,
    /// Frames up to the last commit SQLite reads.
    frames: u32,
    /// A commit of this run stands after a frame that does not hold.
    commit_beyond: bool,
    /// The pages those frames hold.
    pages: BTreeSet<u32>,
    /// How many pages the last of those commits leaves the database.
    size: u32,
}

impl Held {
    fn lacks_entries(&self, written: Option<Written>) -> bool {
        self.commit_beyond
            || match written {
                None => self.unreadable,
                // Nothing is read from the log, so the database file is what
                // the last folding left.
                Some(written) if self.frames == 0 => written.frames > written.folded,
                // The frames left are read over the database file. Where the
                // log was cut after it was folded in, they put older pages
                // back.
                Some(written) => written.frames > self.frames,
            }
    }
}

/// Whether the log at `log` may have lost committed entries, by its own bytes
/// and by its index at `index`, which no connection of this process may hold:
/// closing any descriptor of a file drops every lock the process holds on it.
pub(crate) fn lacks_entries(log: &Path, index: &Path) -> std::io::Result<bool> {
    // The index first: a frame it counts is in the log by then.
    let index = indexed(index)?;
    let Some(held) = held(log)? else {
        return Ok(false);
    };
    // An index of another run of the log counts other frames. A power cut can
    // leave one beside a sound log.
    let written = index
        .filter(|(salts, _)| held.salts.is_none_or(|own| own == *salts))
        .map(|(_, written)| written);
    Ok(held.lacks_entries(written))
}

/// Whether the log at `log` holds every page of the database it leaves, so
/// that nothing is read from the main file.
pub(crate) fn holds_every_page(log: &Path) -> std::io::Result<bool> {
    Ok(held(log)?.is_some_and(|held| {
        held.size > 0 && (1..=held.size).all(|page| held.pages.contains(&page))
    }))
}

/// Whether the log at `log` has content and no frame in it: the header of a
/// log whose first commit was cut off, or a header that is no log's. SQLite
/// holds such a log empty, and a look that writes nothing waits in vain for a
/// writer to finish it.
pub(crate) fn holds_no_frame(log: &Path) -> std::io::Result<bool> {
    let Some(mut file) = open(log)? else {
        return Ok(false);
    };
    let length = file.metadata()?.len();
    let mut header = [0; HEADER];
    if !read_whole(&mut file, &mut header)? {
        return Ok(length > 0);
    }
    Ok(Run::of(&header).is_none_or(|run| length < (HEADER + FRAME_HEADER + run.page) as u64))
}

/// One run of a log: what its header says of every frame that follows.
struct Run {
    big_endian: bool,
    page: usize,
    salts: [u8; 8],
    sum: [u32; 2],
}

impl Run {
    fn of(header: &[u8; HEADER]) -> Option<Self> {
        let magic = word(header, 0);
        let page = word(header, 8) as usize;
        if magic & !1 != MAGIC || !page.is_power_of_two() || !(512..=65536).contains(&page) {
            return None;
        }
        let big_endian = magic & 1 == 1;
        let sum = summed(big_endian, [0, 0], &header[..24]);
        (sum == [word(header, 24), word(header, 28)]).then(|| Run {
            big_endian,
            page,
            salts: eight(header, 16),
            sum,
        })
    }
}

fn held(log: &Path) -> std::io::Result<Option<Held>> {
    let Some(file) = open(log)? else {
        return Ok(None);
    };
    let mut file = std::io::BufReader::with_capacity(1 << 18, file);
    let mut header = [0; HEADER];
    if !read_whole(&mut file, &mut header)? {
        return Ok(Some(Held::default()));
    }
    let Some(run) = Run::of(&header) else {
        return Ok(Some(Held {
            unreadable: read_whole(&mut file, &mut [0])?,
            ..Held::default()
        }));
    };
    let mut found = Held {
        salts: Some(run.salts),
        ..Held::default()
    };
    let mut frame = vec![0; FRAME_HEADER + run.page];
    let mut sum = run.sum;
    let mut at = 0;
    let mut holds = true;
    let mut unfinished = Vec::new();
    while read_whole(&mut file, &mut frame)? {
        at += 1;
        let commits = word(&frame, 4) != 0;
        let of_this_run = eight(&frame, 8) == run.salts;
        if holds {
            sum = summed(run.big_endian, sum, &frame[..8]);
            sum = summed(run.big_endian, sum, &frame[FRAME_HEADER..]);
            holds =
                of_this_run && word(&frame, 0) != 0 && sum == [word(&frame, 16), word(&frame, 20)];
            if holds {
                unfinished.push(word(&frame, 0));
            }
            if holds && commits {
                found.frames = at;
                found.size = word(&frame, 4);
                found.pages.extend(unfinished.drain(..));
            }
        } else if of_this_run && commits {
            found.commit_beyond = true;
            break;
        }
    }
    Ok(Some(found))
}

/// What the index of a log says was written, with the salts of the run it
/// counts, or `None` where it is no whole index.
fn indexed(index: &Path) -> std::io::Result<Option<([u8; 8], Written)>> {
    let Some(mut file) = open(index)? else {
        return Ok(None);
    };
    // Two copies of a header of 48 bytes, then how far the log is folded in.
    let mut bytes = [0; 100];
    if !read_whole(&mut file, &mut bytes)? {
        return Ok(None);
    }
    let native = |at: usize| {
        let [a, b, c, d, ..] = eight(&bytes, at);
        u32::from_ne_bytes([a, b, c, d])
    };
    let sum = summed(cfg!(target_endian = "big"), [0, 0], &bytes[..40]);
    let whole = bytes[..48] == bytes[48..96] && bytes[12] != 0 && sum == [native(40), native(44)];
    Ok(whole.then(|| {
        let written = Written {
            frames: native(16),
            folded: native(96),
        };
        (eight(&bytes, 32), written)
    }))
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The database's own files; this crate owns the file lifecycle.
fn open(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    match std::fs::File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Fill `into`, or answer that the file ends first.
fn read_whole(file: &mut impl Read, into: &mut [u8]) -> std::io::Result<bool> {
    match file.read_exact(into) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

fn word(bytes: &[u8], at: usize) -> u32 {
    let [a, b, c, d, ..] = eight(bytes, at);
    u32::from_be_bytes([a, b, c, d])
}

/// Up to eight bytes from `at`, and zero past the end.
fn eight(bytes: &[u8], at: usize) -> [u8; 8] {
    let mut found = [0; 8];
    for (into, from) in found.iter_mut().zip(&bytes[at..]) {
        *into = *from;
    }
    found
}

/// SQLite's checksum of `bytes`, whose length is a multiple of eight, carried
/// on from `sum`.
fn summed(big_endian: bool, [mut one, mut two]: [u32; 2], bytes: &[u8]) -> [u32; 2] {
    let read = |bytes: [u8; 4]| match big_endian {
        true => u32::from_be_bytes(bytes),
        false => u32::from_le_bytes(bytes),
    };
    for pair in bytes.chunks_exact(8) {
        let [a, b, c, d, e, f, g, h] = eight(pair, 0);
        one = one.wrapping_add(read([a, b, c, d])).wrapping_add(two);
        two = two.wrapping_add(read([e, f, g, h])).wrapping_add(one);
    }
    [one, two]
}
