//! Incremental inventory for a disk-ordered background walk.

use super::*;

/// An inventoried name, keyed by the vault's path ordering. The payload is
/// re-observed through the anchored vault before its content is derived.
pub struct InventoryRecord {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
    /// True when enumeration saw a non-normal entry (unreadable, skipped, or
    /// error) that `RollingHeal`'s revisit pass must re-check. Normal files
    /// leave this false unless the caller's path grammar refuses their name.
    pub needs_revisit: bool,
}

/// One bounded preparation step. Empty directories consume work too.
pub struct InventoryPage {
    /// Listed names, excluding dot entries.
    pub visited: u64,
    pub records: Vec<InventoryRecord>,
    pub complete: bool,
}

struct Scan {
    fd: Arc<OwnedFd>,
    relative: PathBuf,
    entries: Dir,
}

/// An unsorted, incremental inventory whose ordering is supplied on disk by
/// its caller. A directory stream is retained between claims, so each listed
/// name costs one visit rather than one visit per sorted page.
pub struct InventoryWalk {
    vault: Vault,
    stack: Vec<Scan>,
    faults: WalkFaults,
}

impl InventoryWalk {
    pub fn new(root: &Path, exclusions: &[PathBuf]) -> Result<Self, WalkError> {
        Self::from_vault(&Vault::open(root, exclusions)?)
    }

    /// Reuse an attachment's proven root instead of probing it per slice.
    pub fn from_vault(vault: &Vault) -> Result<Self, WalkError> {
        let vault = vault.clone();
        let root = vault.root.as_path();
        let faults = WalkFaults::entry();
        let entries = match faults.listing(Path::new(""), false) {
            Some(errno) => Err(errno),
            None => Dir::read_from(&vault.root_fd),
        }
        .map_err(|error| environment_errno("reading directory", root, error))?;
        let stack = vec![Scan {
            fd: vault.root_fd.clone(),
            relative: PathBuf::new(),
            entries,
        }];
        Ok(Self {
            vault,
            stack,
            faults,
        })
    }

    pub fn case_sensitivity(&self) -> CaseSensitivity {
        self.vault.case_sensitivity()
    }

    /// Spend at most `work` enumeration acts. Directory ends and dot entries
    /// consume an act, keeping a chain of empty folders bounded as well.
    /// After an error, discard this incomplete inventory and start afresh
    /// after recovery: resuming its consumed stream would omit the failed page.
    pub fn advance(&mut self, work: usize) -> Result<InventoryPage, WalkError> {
        let mut records = Vec::new();
        let mut visited = 0;
        for _ in 0..work {
            let Some(scan) = self.stack.last_mut() else {
                break;
            };
            let Some(entry) = scan.entries.next() else {
                self.stack.pop();
                continue;
            };
            let entry = match self.faults.listing(&scan.relative, true) {
                Some(errno) => Err(errno),
                None => entry,
            };
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    let cause = io::Error::from_raw_os_error(error.raw_os_error());
                    if scan.relative.as_os_str().is_empty()
                        || PathOrEnvironment::of(&cause) == PathOrEnvironment::Environment
                    {
                        return Err(environment("reading entry in", &scan.relative, cause));
                    }
                    records.push(record(&self.vault.traversed(&scan.relative), true));
                    self.stack.pop();
                    continue;
                }
            };
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            crate::reads::count_dirents(1);
            visited += 1;
            let name = OsString::from_vec(name.to_vec());
            let relative = scan.relative.join(&name);
            let path = self.vault.normalize(&relative)?;
            let listed = if entry.file_type() == FileType::Unknown {
                match stat_listed(&scan.fd, &name, &relative, Paged::default())? {
                    Opened::Read(stat) => Some(classify_file_type(FileType::from_raw_mode(
                        stat.st_mode as _,
                    ))),
                    Opened::Nothing => None,
                    Opened::UnreadableFolder { .. } => {
                        unreachable!("a single-name stat does not descend")
                    }
                    Opened::Unreadable { .. } => {
                        records.push(record(&path, true));
                        continue;
                    }
                }
            } else {
                Some(classify_file_type(entry.file_type()))
            };
            let observed = observe_listed(
                &self.vault.root_fd,
                &scan.fd,
                &name,
                &relative,
                &path,
                listed,
                &self.vault.normalizer,
                &self.vault.exclusions,
                // Replay re-observes inventoried names. Page arms belong to the
                // canonical walk and must remain unspent until it lists them.
                &WalkFaults::default(),
            )?;
            match observed {
                Observed::Directory => {
                    let opened = match self.faults.listing(&relative, false) {
                        Some(errno) => Err(errno),
                        None => openat(&scan.fd, &name, directory_flags(), Mode::empty()),
                    };
                    match opened {
                        Ok(fd) => {
                            let entries = match Dir::read_from(&fd) {
                                Ok(entries) => entries,
                                Err(error) => {
                                    let cause = io::Error::from_raw_os_error(error.raw_os_error());
                                    if PathOrEnvironment::of(&cause)
                                        == PathOrEnvironment::Environment
                                    {
                                        return Err(environment(
                                            "reading directory",
                                            &relative,
                                            cause,
                                        ));
                                    }
                                    records.push(record(&path, true));
                                    continue;
                                }
                            };
                            self.stack.push(Scan {
                                fd: Arc::new(fd),
                                relative,
                                entries,
                            });
                        }
                        Err(
                            rustix::io::Errno::NOENT
                            | rustix::io::Errno::NOTDIR
                            | rustix::io::Errno::LOOP,
                        ) => records.push(record(&path, true)),
                        Err(error) => {
                            let cause = io::Error::from_raw_os_error(error.raw_os_error());
                            if PathOrEnvironment::of(&cause) == PathOrEnvironment::Environment {
                                return Err(environment("opening directory", &relative, cause));
                            }
                            records.push(record(&path, true));
                        }
                    }
                }
                Observed::File(_) => records.push(record(&path, false)),
                Observed::Unreadable(_) | Observed::Skipped(_) => {
                    records.push(record(&path, true));
                }
            }
        }
        Ok(InventoryPage {
            visited,
            records,
            complete: self.stack.is_empty(),
        })
    }

    /// Re-observe one inventoried name before deriving it. The inventory can
    /// span watcher turns, so replaying an old kind could otherwise undo a
    /// change those turns have already derived.
    pub fn replay(&self, value: &[u8]) -> Result<WalkFact, WalkError> {
        self.vault.fact(Path::new(OsStr::from_bytes(value)))
    }
}

fn record(path: &NormalizedPath, needs_revisit: bool) -> InventoryRecord {
    InventoryRecord {
        key: path.comparison_key().as_bytes().to_vec(),
        value: path.as_path().as_os_str().as_bytes().to_vec(),
        needs_revisit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ReadFile, WalkFact, reads::ReadWindow, scratch::Scratch, walk};

    fn bounded_inventory(
        inventory: &mut InventoryWalk,
        budget: usize,
        expected_names: usize,
    ) -> Vec<InventoryRecord> {
        let mut records = Vec::new();
        let mut visited = 0;
        for _ in 0..4 * (expected_names + 1) {
            let window = ReadWindow::open();
            let page = inventory.advance(budget).unwrap();
            let tally = window.finish();
            assert!(tally.walk_dirents <= budget as u64, "{tally:?}");
            assert!(page.records.len() <= budget);
            assert_eq!(tally.document_opens, 0);
            assert_eq!(tally.document_bytes, 0);
            visited += tally.walk_dirents;
            records.extend(page.records);
            if page.complete {
                assert_eq!(visited, expected_names as u64);
                let window = ReadWindow::open();
                let ended = inventory.advance(budget).unwrap();
                let tally = window.finish();
                assert!(ended.complete && ended.records.is_empty());
                assert_eq!(tally.walk_dirents, 0);
                return records;
            }
        }
        panic!("inventory did not finish inside its one-visit work bound");
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn inventory_bounded_enumeration_across_tree_shapes_zero_work_and_replay_parity() {
        // Tree shapes (empty, single, wide, deep) + zero-work advance.
        for (width, depth) in [(0, 0), (1, 0), (300, 0), (1, 32), (0, 32)] {
            let scratch = Scratch::new("inventory-tree-shapes");
            let mut relative = PathBuf::new();
            for _ in 0..depth {
                relative.push("nested");
                fs::create_dir(scratch.at("").join(&relative)).unwrap();
            }
            let mut expected = Vec::new();
            for index in 0..width {
                let path = relative.join(format!("{index:04}.md"));
                fs::write(scratch.at("").join(&path), b"body").unwrap();
                expected.push(path.as_os_str().as_bytes().to_vec());
            }
            let mut inventory = InventoryWalk::new(&scratch.at(""), &[]).unwrap();
            if width == 1 && depth == 0 {
                let window = ReadWindow::open();
                let zero = inventory.advance(0).unwrap();
                let tally = window.finish();
                assert!(!zero.complete && zero.records.is_empty());
                assert_eq!((tally.walk_dirents, tally.document_bytes), (0, 0));
            }
            let mut records = bounded_inventory(&mut inventory, 1, width + depth);
            records.sort_by(|a, b| a.key.cmp(&b.key));
            let actual: Vec<_> = records.into_iter().map(|r| r.value).collect();
            assert_eq!(actual, expected, "width {width}, depth {depth}");
        }

        // Parity with canonical walk and readable replay.
        let scratch = Scratch::new("incremental-inventory");
        scratch.directory("vault/nested");
        for index in 0..100 {
            scratch.place(&format!("{index:04}.md"), b"body");
        }
        scratch.place("nested/leaf.md", b"nested");
        std::os::unix::fs::symlink("missing", scratch.at("link")).unwrap();
        let root = scratch.path("vault");
        let expected: Vec<_> = walk(&root, &[])
            .unwrap()
            .map(|fact| fact.unwrap().path().as_path().to_owned())
            .collect();
        let mut inventory = InventoryWalk::new(&root, &[]).unwrap();
        let mut records = bounded_inventory(&mut inventory, 7, 103);
        records.sort_by(|a, b| a.key.cmp(&b.key));
        let actual: Vec<_> = records
            .iter()
            .map(|record| {
                let fact = inventory.replay(&record.value).unwrap();
                if let WalkFact::File(file) = &fact {
                    assert_eq!(
                        file.stat().len,
                        if file.path().as_path() == Path::new("nested/leaf.md") {
                            6
                        } else {
                            4
                        }
                    );
                }
                fact.path().as_path().to_owned()
            })
            .collect();
        assert_eq!(actual, expected);
        let file = records
            .iter()
            .find_map(|r| match inventory.replay(&r.value).unwrap() {
                WalkFact::File(file) => Some(file),
                _ => None,
            })
            .unwrap();
        let read: ReadFile = crate::scratch::read(file.read_optional().unwrap());
        assert_eq!(read.bytes(), b"body");
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn excluded_link_and_special_file_roots_yield_single_standing_records() {
        let scratch = Scratch::new("inventory-skipped-roots");
        scratch.directory("vault/excluded/hidden");
        scratch.place("excluded/hidden/note.md", b"excluded");
        scratch.directory("vault/.norn/tmp");
        scratch.place(".norn/tmp/residue.md", b"mechanism");
        scratch.directory("vault/visible");
        scratch.place("visible/note.md", b"visible");
        let outside = scratch.directory("outside");
        fs::write(outside.join("note.md"), b"outside").unwrap();
        std::os::unix::fs::symlink(&outside, scratch.at("outbound")).unwrap();
        std::os::unix::fs::symlink("visible", scratch.at("inside")).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(scratch.at("pipe.md"))
                .status()
                .unwrap()
                .success()
        );

        let mut inventory =
            InventoryWalk::new(&scratch.at(""), &[PathBuf::from("excluded")]).unwrap();
        let mut records = bounded_inventory(&mut inventory, 2, 7);
        records.sort_by(|a, b| a.key.cmp(&b.key));
        let paths: Vec<_> = records.iter().map(|r| r.value.as_slice()).collect();
        assert_eq!(
            paths,
            [
                b".norn".as_slice(),
                b"excluded",
                b"inside",
                b"outbound",
                b"pipe.md",
                b"visible/note.md",
            ]
        );
        let window = ReadWindow::open();
        for record in &records {
            let fact = inventory.replay(&record.value).unwrap();
            match record.value.as_slice() {
                b".norn" => assert!(
                    matches!(fact, WalkFact::Skipped(s) if s.reason() == SkipReason::DotLed)
                ),
                b"excluded" => assert!(
                    matches!(fact, WalkFact::Skipped(s) if s.reason() == SkipReason::HostExclusion)
                ),
                b"inside" | b"outbound" => assert!(
                    matches!(fact, WalkFact::Skipped(s) if matches!(s.reason(), SkipReason::SymbolicLink(_)))
                ),
                b"pipe.md" => assert!(matches!(fact, WalkFact::Skipped(s)
                    if s.reason() == SkipReason::SpecialFile(crate::FileKind::Fifo) && s.reason().stands())),
                b"visible/note.md" => assert!(matches!(fact, WalkFact::File(_))),
                _ => unreachable!(),
            }
        }
        let tally = window.finish();
        assert_eq!((tally.document_opens, tally.document_bytes), (0, 0));
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn replay_reobserves_deleted_files_and_outbound_symlink_replacements() {
        let scratch = Scratch::new("inventory-replay-mutations");
        scratch.place("gone.md", b"before");
        scratch.place("swapped.md", b"before");
        scratch.directory("vault/nested");
        scratch.place("nested/note.md", b"before");
        let outside = scratch.directory("outside");
        fs::write(outside.join("note.md"), b"outside").unwrap();
        let outside_file = scratch.path("outside.md");
        fs::write(&outside_file, b"outside").unwrap();

        let mut inventory = InventoryWalk::new(&scratch.at(""), &[]).unwrap();
        let records = bounded_inventory(&mut inventory, 1, 4);

        fs::remove_file(scratch.at("gone.md")).unwrap();
        fs::remove_file(scratch.at("swapped.md")).unwrap();
        std::os::unix::fs::symlink(&outside_file, scratch.at("swapped.md")).unwrap();
        fs::remove_file(scratch.at("nested/note.md")).unwrap();
        fs::remove_dir(scratch.at("nested")).unwrap();
        std::os::unix::fs::symlink(&outside, scratch.at("nested")).unwrap();

        let window = ReadWindow::open();
        for record in &records {
            let fact = inventory.replay(&record.value).unwrap();
            match record.value.as_slice() {
                b"gone.md" => assert!(matches!(fact, WalkFact::Skipped(s)
                    if s.reason() == SkipReason::Vanished && s.path().as_path() == Path::new("gone.md"))),
                b"swapped.md" => assert!(matches!(fact, WalkFact::Skipped(s)
                    if s.reason() == SkipReason::SymbolicLink(LinkKind::Outbound) && s.path().as_path() == Path::new("swapped.md"))),
                b"nested/note.md" => assert!(matches!(fact, WalkFact::Skipped(s)
                    if s.reason() == SkipReason::SymbolicLink(LinkKind::Outbound) && s.path().as_path() == Path::new("nested"))),
                other => panic!("unexpected record {other:?}"),
            }
        }
        let tally = window.finish();
        assert_eq!((tally.document_opens, tally.document_bytes), (0, 0));
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn inventory_preserves_and_orders_non_utf8_names_without_reading_content() {
        let scratch = Scratch::new("inventory-raw-names");
        let expected: &[&[u8]] = &[b"a.md", b"n\x80.md", b"n\xff.md", b"z.md"];
        for name in expected.iter().rev() {
            match fs::write(scratch.at("").join(OsStr::from_bytes(name)), b"raw") {
                Ok(()) => {}
                Err(error)
                    if std::str::from_utf8(name).is_err()
                        && error.raw_os_error() == Some(libc::EILSEQ) =>
                {
                    eprintln!("skipped: scratch filesystem refuses non-UTF-8 names: {error}");
                    return;
                }
                Err(error) => panic!("could not create inventory fixture {name:?}: {error}"),
            }
        }
        let mut inventory = InventoryWalk::new(&scratch.at(""), &[]).unwrap();
        let mut records = bounded_inventory(&mut inventory, 1, 4);
        records.sort_by(|a, b| a.key.cmp(&b.key));
        let actual: Vec<_> = records.iter().map(|r| r.value.as_slice()).collect();
        assert_eq!(actual, expected);
        let window = ReadWindow::open();
        for record in &records {
            let WalkFact::File(file) = inventory.replay(&record.value).unwrap() else {
                panic!("raw file name was lost in replay");
            };
            assert_eq!(file.path().as_path().as_os_str().as_bytes(), record.value);
            assert_eq!(
                crate::scratch::read(file.read_optional().unwrap()).bytes(),
                b"raw"
            );
        }
        let tally = window.finish();
        assert_eq!((tally.document_opens, tally.document_bytes), (4, 12));
    }
}
