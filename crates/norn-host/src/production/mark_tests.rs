use super::*;
use std::os::unix::fs::PermissionsExt;

/// Folders a case took search permission from, given back when the case ends
/// however it ends, so the fixture's own cleanup can remove them.
struct Denied(Vec<PathBuf>);

impl Denied {
    /// Take search permission from `folder`, answering `None` where this
    /// account still stats `probe` beneath it (as root does), in which case the
    /// folder is given back at once and the case proves nothing.
    fn search(folder: &Path, probe: &Path) -> Option<Self> {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o400)).unwrap();
        let denied = Denied(vec![folder.to_owned()]);
        if fs::metadata(probe).is_ok() {
            eprintln!("skipped: this account stats beneath a mode-400 directory");
            return None;
        }
        Some(denied)
    }

    /// Give `folder` back as well, where a case moved the denied one there.
    fn also(&mut self, folder: &Path) {
        self.0.push(folder.to_owned());
    }

    /// Give every folder back now.
    fn restore(&self) {
        for folder in &self.0 {
            let _ = fs::set_permissions(folder, fs::Permissions::from_mode(0o755));
        }
    }
}

impl Drop for Denied {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Build a watcherless store over `folders` (created in order) and `files`,
/// answering `None` where this filesystem refuses one of the names.
fn store_over(f: &Fixture, folders: &[&str], files: &[&str]) -> Option<Store> {
    for folder in folders {
        if fs::create_dir(f.vault().join(folder)).is_err() {
            eprintln!("skipped: this filesystem does not create `{folder:?}`");
            return None;
        }
    }
    for file in files {
        if !write_or_report(&f.vault().join(file), b"body [[kept]]\n") {
            return None;
        }
    }
    fs::write(f.vault().join("kept.md"), "kept\n").unwrap();
    let mut store = Store::open(
        f.root.join("marks.sqlite3"),
        proven_order(f),
        crate::DERIVATION_VERSION,
    )
    .unwrap();
    heal_from_zero(&mut store, f.vault().as_path(), &vec![PathBuf::from(".norn")].into()).unwrap();
    Some(store)
}

/// Run a scoped increment over `relatives`, matching what a watcher leg does.
fn scoped_leg(store: &mut Store, root: &Path, relatives: &[&str]) {
    let batch = dirty_batch(root, relatives);
    let progress = ProgressReporter::<ProductionAttachment>::disconnected();
    scoped_increment(
        store,
        root,
        batch.vault_roots(),
        ProductionPolicy::new(2, 2).unwrap(),
        &progress.healing(),
        &vec![PathBuf::from(".norn")].into(),
    )
    .unwrap();
}

/// Assert `store` holds the exact rows and findings a build from zero of the
/// same vault tree holds.
fn assert_store_agrees_with_from_zero(f: &Fixture, store: &mut Store) {
    let database = f.root.join("from-zero.sqlite3");
    let _ = fs::remove_file(&database);
    let mut built = Store::open(&database, proven_order(f), crate::DERIVATION_VERSION).unwrap();
    heal_from_zero(&mut built, f.vault().as_path(), &vec![PathBuf::from(".norn")].into()).unwrap();
    assert_eq!(
        stored_paths(store),
        stored_paths(&mut built),
        "the maintained store holds rows a build from zero does not"
    );
    assert_eq!(
        every_finding(store),
        every_finding(&mut built),
        "the maintained store holds findings a build from zero does not"
    );
}

/// How a folder holding a mark leaves the tree.
#[derive(Clone, Copy, Debug)]
enum Leaves {
    /// Its search permission comes back.
    Relisted,
    /// It is deleted with everything under it.
    Deleted,
    /// It is renamed, mark and all, to a sibling name.
    Moved,
    /// It is deleted and a file takes its name.
    BecameAFile,
}

struct MarkCase<'a> {
    label: &'a str,
    folders: &'a [&'a str],
    files: &'a [&'a str],
    top: &'a str,
    denied: &'a str,
    place: &'a str,
    moved: &'a str,
    leaves: Leaves,
}

/// Mark a denied folder beneath `top` through a scoped report on `top`, then
/// let `top` leave the way `leaves` says, and hold the store to a build from
/// zero over the tree that results.
fn run_mark_case(case: &MarkCase<'_>) {
    let f = Fixture::watcherless(case.label);
    let Some(mut store) = store_over(&f, case.folders, case.files) else {
        return;
    };
    let vault = f.vault();
    let denied_at = vault.join(case.denied);
    let probe = fs::read_dir(&denied_at)
        .unwrap()
        .next()
        .expect("the denied folder holds an entry")
        .unwrap()
        .path();
    let Some(mut denial) = Denied::search(&denied_at, &probe) else {
        return;
    };
    scoped_leg(&mut store, vault.as_path(), &[case.top]);
    assert_eq!(
        sorted_kinds(&mut store, case.place),
        ["directory/unreadable"],
        "{}: the scoped leg did not mark the folder, so this proves nothing",
        case.label
    );

    let mut reported = vec![case.top];
    match case.leaves {
        Leaves::Relisted => denial.restore(),
        Leaves::Deleted => {
            denial.restore();
            fs::remove_dir_all(vault.join(case.top)).unwrap();
        }
        Leaves::Moved => {
            fs::rename(vault.join(case.top), vault.join(case.moved)).unwrap();
            let relative = Path::new(case.denied).strip_prefix(case.top).unwrap();
            denial.also(&vault.join(case.moved).join(relative));
            reported.push(case.moved);
        }
        Leaves::BecameAFile => {
            denial.restore();
            fs::remove_dir_all(vault.join(case.top)).unwrap();
            fs::write(vault.join(case.top), "now a file\n").unwrap();
        }
    }
    scoped_leg(&mut store, vault.as_path(), &reported);
    let marked = sorted_kinds(&mut store, case.place);
    let agreed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_store_agrees_with_from_zero(&f, &mut store)
    }));
    denial.restore();
    assert!(
        marked.is_empty(),
        "{} ({:?}): the mark outlived its folder: {marked:?}",
        case.label,
        case.leaves
    );
    if let Err(disagreement) = agreed {
        std::panic::resume_unwind(disagreement);
    }
}

/// **A refused folder ends its own mark and takes any marks beneath it when it
/// relists, deletes, moves, or becomes a file.**
#[test]
fn refused_folder_marks_follow_folder_lifecycle() {
    const REFUSED: &[&str] = &["bad\u{1}dir", "bad\u{1}dir/lk"];
    const REFUSED_FILES: &[&str] = &["bad\u{1}dir/lk/a.md"];
    const CASES: &[MarkCase<'_>] = &[
        MarkCase {
            label: "refused-folder-relisted",
            folders: REFUSED,
            files: REFUSED_FILES,
            top: "bad\u{1}dir",
            denied: "bad\u{1}dir/lk",
            place: "bad\u{fffd}dir/lk",
            moved: "",
            leaves: Leaves::Relisted,
        },
        MarkCase {
            label: "refused-folder-deleted",
            folders: REFUSED,
            files: REFUSED_FILES,
            top: "bad\u{1}dir",
            denied: "bad\u{1}dir/lk",
            place: "bad\u{fffd}dir/lk",
            moved: "",
            leaves: Leaves::Deleted,
        },
        MarkCase {
            label: "refused-folder-moved",
            folders: REFUSED,
            files: REFUSED_FILES,
            top: "bad\u{1}dir",
            denied: "bad\u{1}dir/lk",
            place: "bad\u{fffd}dir/lk",
            moved: "bad\u{1}moved",
            leaves: Leaves::Moved,
        },
        MarkCase {
            label: "refused-folder-file",
            folders: REFUSED,
            files: REFUSED_FILES,
            top: "bad\u{1}dir",
            denied: "bad\u{1}dir/lk",
            place: "bad\u{fffd}dir/lk",
            moved: "",
            leaves: Leaves::BecameAFile,
        },
        MarkCase {
            label: "refused-own-relisted",
            folders: &["bad\u{1}top"],
            files: &["bad\u{1}top/a.md"],
            top: "bad\u{1}top",
            denied: "bad\u{1}top",
            place: "bad\u{fffd}top",
            moved: "",
            leaves: Leaves::Relisted,
        },
        MarkCase {
            label: "refused-own-deleted",
            folders: &["bad\u{1}top"],
            files: &["bad\u{1}top/a.md"],
            top: "bad\u{1}top",
            denied: "bad\u{1}top",
            place: "bad\u{fffd}top",
            moved: "",
            leaves: Leaves::Deleted,
        },
    ];
    for case in CASES {
        run_mark_case(case);
    }
}

/// **Folders at rendered places, plain folders, and `.md`-named folders each
/// end their own marks and marks beneath them when they leave the tree.**
#[test]
fn rendered_place_and_plain_folder_marks_follow_folder_lifecycle() {
    const MARKER_NAMED: &[&str] = &["q\u{fffd}"];
    const MARKER_NAMED_FILES: &[&str] = &["q\u{fffd}/a.md"];
    const CASES: &[MarkCase<'_>] = &[
        MarkCase {
            label: "rendered-place-relisted",
            folders: MARKER_NAMED,
            files: MARKER_NAMED_FILES,
            top: "q\u{fffd}",
            denied: "q\u{fffd}",
            place: "q\u{fffd}",
            moved: "",
            leaves: Leaves::Relisted,
        },
        MarkCase {
            label: "rendered-place-deleted",
            folders: MARKER_NAMED,
            files: MARKER_NAMED_FILES,
            top: "q\u{fffd}",
            denied: "q\u{fffd}",
            place: "q\u{fffd}",
            moved: "",
            leaves: Leaves::Deleted,
        },
        MarkCase {
            label: "rendered-place-file",
            folders: MARKER_NAMED,
            files: MARKER_NAMED_FILES,
            top: "q\u{fffd}",
            denied: "q\u{fffd}",
            place: "q\u{fffd}",
            moved: "",
            leaves: Leaves::BecameAFile,
        },
        MarkCase {
            label: "rendered-place-beneath-deleted",
            folders: &["q\u{fffd}", "q\u{fffd}/lk"],
            files: &["q\u{fffd}/lk/a.md"],
            top: "q\u{fffd}",
            denied: "q\u{fffd}/lk",
            place: "q\u{fffd}/lk",
            moved: "",
            leaves: Leaves::Deleted,
        },
        MarkCase {
            label: "rendered-place-beneath-moved",
            folders: &["q\u{fffd}", "q\u{fffd}/lk"],
            files: &["q\u{fffd}/lk/a.md"],
            top: "q\u{fffd}",
            denied: "q\u{fffd}/lk",
            place: "q\u{fffd}/lk",
            moved: "r\u{fffd}",
            leaves: Leaves::Moved,
        },
        MarkCase {
            label: "plain-folder-file",
            folders: &["d"],
            files: &["d/a.md"],
            top: "d",
            denied: "d",
            place: "d",
            moved: "",
            leaves: Leaves::BecameAFile,
        },
        MarkCase {
            label: "plain-folder-deleted",
            folders: &["d"],
            files: &["d/a.md"],
            top: "d",
            denied: "d",
            place: "d",
            moved: "",
            leaves: Leaves::Deleted,
        },
        MarkCase {
            label: "markdown-folder-file",
            folders: &["n.md"],
            files: &["n.md/a.md"],
            top: "n.md",
            denied: "n.md",
            place: "n.md",
            moved: "",
            leaves: Leaves::BecameAFile,
        },
    ];
    for case in CASES {
        run_mark_case(case);
    }
}

#[test]
fn a_hidden_rendering_keeps_a_relisted_folders_mark() {
    let f = Fixture::watcherless("mark-hidden-rendering");
    let Some(mut store) = store_over(
        &f,
        &["q\u{fffd}", "q\u{fffd}/lk", "q\\"],
        &["q\u{fffd}/lk/a.md", "q\\/probe.md"],
    ) else {
        return;
    };
    let root = f.vault();
    let folder = root.join("q\u{fffd}/lk");
    let Some(denial) = Denied::search(&folder, &folder.join("a.md")) else {
        return;
    };
    scoped_leg(&mut store, &root, &["q\u{fffd}"]);
    assert_eq!(
        sorted_kinds(&mut store, "q\u{fffd}/lk"),
        ["directory/unreadable"]
    );
    denial.restore();
    let hidden = root.join("q\\");
    let Some(_hidden) = Denied::search(&hidden, &hidden.join("probe.md")) else {
        return;
    };
    scoped_leg(&mut store, &root, &["q\\", "q\u{fffd}"]);
    // The visible folder lists again, but the refused, unlistable sibling
    // hides another rendering. This job cannot conclude what stands there.
    assert_eq!(
        sorted_kinds(&mut store, "q\u{fffd}/lk"),
        ["directory/unreadable"]
    );
}

#[test]
fn a_place_reading_keeps_the_mark_its_job_just_filed() {
    let f = Fixture::watcherless("mark-filed-this-job");
    let Some(mut store) = store_over(&f, &["q\u{fffd}"], &["q\u{fffd}/a.md"]) else {
        return;
    };
    let root = f.vault();
    let folder = root.join("q\u{fffd}");
    let Some(denial) = Denied::search(&folder, &folder.join("a.md")) else {
        return;
    };
    let vault = norn_fs::Vault::open(&root, &[]).unwrap();
    let norn_fs::WalkFact::Unreadable(fact) = vault.fact(Path::new("q\u{fffd}")).unwrap() else {
        panic!("the walk must see the unlistable folder");
    };
    let mut account = Account::default();
    {
        let unexcluded = norn_fs::ExclusionSpec::default();
        let mut pending = Pending::new(&mut store, 2, &root, &unexcluded, &mut account).unwrap();
        pending.unreadable_fact(&fact, None).unwrap();
        pending.flush().unwrap();
        // Deterministically stage the window between the walk's mark and its
        // place reading: permissions return, but this job's reading stands.
        denial.restore();
        pending
            .read_place(&vault, &DocumentPath::new("q\u{fffd}").unwrap())
            .unwrap();
        pending.flush().unwrap();
    }
    assert_eq!(sorted_kinds(&mut store, "q\u{fffd}"), ["directory/unreadable"]);
}

#[cfg(feature = "induced-failure")]
#[test]
fn a_place_reading_keeps_an_unknown_stat_names_directory_mark() {
    let f = Fixture::watcherless("mark-unknown-stat");
    let Some(mut store) = store_over(&f, &["q\u{fffd}"], &[]) else {
        return;
    };
    let root = f.vault();
    let failing = norn_fs::fail_document_stats(&root.join("q\u{fffd}"));
    scoped_leg(&mut store, &root, &["q\u{fffd}"]);
    assert_eq!(sorted_kinds(&mut store, "q\u{fffd}"), ["directory/unreadable"]);
    // A report about a different spelling of the place reads the standing
    // mark without walking (and re-filing) the stat-denied name itself.
    scoped_leg(&mut store, &root, &["q\\"]);
    assert_eq!(sorted_kinds(&mut store, "q\u{fffd}"), ["directory/unreadable"]);
    drop(failing);
    scoped_leg(&mut store, &root, &["q\u{fffd}"]);
    assert!(sorted_kinds(&mut store, "q\u{fffd}").is_empty());
    assert_store_agrees_with_from_zero(&f, &mut store);
}

/// A refused directory renders onto a readable document's subject, but its
/// place-scoped mark is withheld there even though the directory cannot list.
#[test]
fn a_document_row_withholds_a_colliding_refused_directorys_mark() {
    let f = Fixture::watcherless("mark-row-exclusive");
    let Some(mut store) = store_over(&f, &["n\u{1}.md"], &["n\u{1}.md/a.md", "n\u{fffd}.md"])
    else {
        return;
    };
    let root = f.vault();
    let folder = root.join("n\u{1}.md");
    let Some(denial) = Denied::search(&folder, &folder.join("a.md")) else {
        return;
    };
    let vault = norn_fs::Vault::open(&root, &[]).unwrap();
    let norn_fs::WalkFact::Unreadable(fact) = vault.fact(Path::new("n\u{1}.md")).unwrap() else {
        panic!("the walk must see the unlistable directory");
    };
    assert_eq!(fact.kind(), norn_fs::UnreadKind::Directory);
    assert!(
        store
            .begin_request()
            .stored_document(&DocumentPath::new("n\u{fffd}.md").unwrap())
            .unwrap()
            .is_some(),
        "the colliding document must stand before the mark is attempted"
    );
    let mut account = Account::default();
    {
        let unexcluded = norn_fs::ExclusionSpec::default();
        let mut pending = Pending::new(&mut store, 2, &root, &unexcluded, &mut account).unwrap();
        assert!(pending.unreadable_fact(&fact, None).unwrap());
        pending.flush().unwrap();
    }
    assert!(sorted_kinds(&mut store, "n\u{fffd}.md").is_empty());
    denial.restore();
    fs::remove_dir_all(&folder).unwrap();
    scoped_leg(&mut store, &root, &["n\u{1}.md"]);
    assert!(sorted_kinds(&mut store, "n\u{fffd}.md").is_empty());
    assert_store_agrees_with_from_zero(&f, &mut store);
}
