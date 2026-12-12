//! Non-Markdown files and the directories that hold nothing at all.

use crate::profile::Clutter;
use crate::rng::Rng;
use crate::words::{BINARY_CLUTTER, CLUTTER_LINES, CLUTTER_STEMS, EMPTY_DIRS, TEXT_CLUTTER};

/// One clutter file: where it goes and what is in it.
pub struct ClutterFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// Bytes that are deliberately not valid UTF-8: a plausible magic prefix
/// followed by seeded noise. A tree whose every file decodes as text does not
/// exercise the branch a walk takes when one does not.
fn binary_bytes(rng: &mut Rng, magic: &[u8], size: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(size.max(magic.len()));
    bytes.extend_from_slice(magic);
    while bytes.len() < size {
        bytes.extend_from_slice(&rng.next_u64().to_le_bytes());
    }
    bytes.truncate(size.max(magic.len()));
    bytes
}

fn text_bytes(rng: &mut Rng, size: usize) -> Vec<u8> {
    let mut text = String::with_capacity(size + 64);
    while text.len() < size {
        text.push_str(rng.pick(CLUTTER_LINES));
        text.push('\n');
    }
    text.into_bytes()
}

/// How many clutter files a profile asks for at `docs` documents.
pub fn count(clutter: &Clutter, docs: usize) -> usize {
    docs * clutter.files_per_thousand_docs as usize / 1000
}

/// Draw clutter file number `index`, placed across `dirs`.
///
/// **One file at a time, because the caller writes each one before drawing the
/// next.** A profile's clutter runs to tens of megabytes, and a draw that
/// handed back the whole set at once would make the generator's peak memory a
/// function of the tree's total bytes rather than of its largest single file.
/// Drawing in index order consumes the same values in the same sequence, so
/// the emitted tree is the one the determinism contract names.
pub fn draw(rng: &mut Rng, clutter: &Clutter, index: usize, dirs: &[String]) -> ClutterFile {
    let stem = format!("{}-{index:04}", rng.pick(CLUTTER_STEMS));
    let size = rng.between(200, clutter.max_file_bytes.max(200));
    let (extension, bytes) = if rng.per_mille(clutter.binary_per_mille) {
        let (extension, magic) = *rng.pick(BINARY_CLUTTER);
        (extension, binary_bytes(rng, magic, size))
    } else {
        (*rng.pick(TEXT_CLUTTER), text_bytes(rng, size))
    };
    let path = if dirs.is_empty() {
        format!("{stem}.{extension}")
    } else {
        format!("{}/{stem}.{extension}", rng.pick(dirs))
    };
    ClutterFile { path, bytes }
}

/// The directories a profile asks for that hold no documents. Position
/// determines identity, so the set is the same for every seed.
pub fn empty_directories(clutter: &Clutter) -> Vec<&'static str> {
    EMPTY_DIRS[..clutter.empty_dirs.min(EMPTY_DIRS.len())].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: Clutter = Clutter {
        files_per_thousand_docs: 200,
        binary_per_mille: 500,
        max_file_bytes: 4_000,
        empty_dirs: 5,
    };

    fn dirs() -> Vec<String> {
        vec!["notes".to_string(), "notes/drafts".to_string()]
    }

    /// The whole set a profile asks for, drawn the way the generator draws it.
    /// A test holding every file at once is fine; the generator does not.
    fn files(rng: &mut Rng, clutter: &Clutter, docs: usize, dirs: &[String]) -> Vec<ClutterFile> {
        (0..count(clutter, docs))
            .map(|index| draw(rng, clutter, index, dirs))
            .collect()
    }

    #[test]
    fn clutter_count_distinct_non_md_paths_encodings_and_size_cap() {
        let dirs = dirs();
        assert_eq!(files(&mut Rng::new(3), &SAMPLE, 1000, &dirs).len(), 200);
        assert_eq!(files(&mut Rng::new(3), &SAMPLE, 50, &dirs).len(), 10);

        let emitted = files(&mut Rng::new(5), &SAMPLE, 2000, &dirs);
        let mut paths: Vec<&str> = emitted.iter().map(|f| f.path.as_str()).collect();
        paths.sort_unstable();
        let total = paths.len();
        paths.dedup();
        assert_eq!(paths.len(), total, "a clutter path repeats");
        for path in paths {
            assert!(!path.ends_with(".md"), "clutter emitted a document: {path}");
        }

        let binary = emitted
            .iter()
            .filter(|f| String::from_utf8(f.bytes.clone()).is_err())
            .count();
        assert!(binary > 0 && binary < emitted.len());

        let largest = emitted.iter().map(|f| f.bytes.len()).max().unwrap_or(0);
        let smallest = emitted.iter().map(|f| f.bytes.len()).min().unwrap_or(0);
        assert!(largest > SAMPLE.max_file_bytes / 2 && largest <= SAMPLE.max_file_bytes + 64);
        assert!(smallest < SAMPLE.max_file_bytes / 4);
    }

    #[test]
    fn empty_directories_are_capped_at_the_pool() {
        let mut clutter = SAMPLE;
        clutter.empty_dirs = 999;
        assert_eq!(empty_directories(&clutter).len(), EMPTY_DIRS.len());
    }
}
