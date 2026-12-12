//! The segment-aware path encoding, rendering fallback, and suffix probes.

use std::path::Path;

use norn_store::{
    ClassKey, DirectoryPrefix, DocumentPath, RENDERED_MARKER, StoreError, rendered_folder_name,
    suffix_probe,
};

fn only_range(target: &str) -> (String, String) {
    let probe = suffix_probe(target).expect("a suffix target");
    assert_eq!(
        probe.range_count(),
        1,
        "`{target}` opens more than one range"
    );
    let (lower, upper) = probe.ranges().next().expect("a range");
    (lower.to_string(), upper.to_string())
}

fn prefixes(target: &str) -> Vec<String> {
    suffix_probe(target)
        .expect("a suffix target")
        .ranges()
        .map(|(lower, _)| lower.to_string())
        .collect()
}

fn raw_class_key(stem: &str) -> ClassKey {
    ClassKey::new(&format!("{stem}/")).expect("a class key")
}

fn class_keys(target: &str) -> Vec<String> {
    suffix_probe(target)
        .expect("a suffix target")
        .class_keys()
        .iter()
        .map(|key| key.as_str().to_string())
        .collect()
}

const UNNORMALIZED: &[(&str, &str)] = &[
    ("", "empty"),
    ("/docs/glossary.md", "absolute"),
    ("docs\\glossary.md", "backslash"),
    ("docs//glossary.md", "empty segment"),
    ("docs/glossary.md/", "empty segment"),
    ("docs/./glossary.md", "`.` or `..`"),
    ("../glossary.md", "`.` or `..`"),
    ("..alpha", "`.` or `..` stem"),
    ("docs/..alpha", "`.` or `..` stem"),
    ("...md", "`.` or `..` stem"),
    ("docs/glossary\0.md", "control"),
    ("docs/gloss\u{7}ary.md", "control"),
];

/// Suffix keys reverse segments, strip only `.md`, fold Unicode case/NFC, and
/// preserve leading dots as part of the stem.
#[test]
fn suffix_keys_normalize_segments_extensions_dotfiles_and_unicode() {
    for (path, suffix_key, stem, depth) in [
        ("glossary.md", "glossary/", "glossary", 1),
        (
            "docs/norn/glossary.md",
            "glossary/norn/docs/",
            "glossary",
            3,
        ),
        ("docs/norn/index.md", "index/norn/docs/", "index", 3),
        ("a.b.md", "a.b/", "a.b", 1),
        ("notes/README", "readme/notes/", "README", 2),
        ("notes/v1.2.md", "v1.2/notes/", "v1.2", 2),
        ("notes.tar.gz", "notes.tar.gz/", "notes.tar.gz", 1),
        ("docs/.gitignore", ".gitignore/docs/", ".gitignore", 2),
    ] {
        let read = DocumentPath::new(path).expect("a document path");
        assert_eq!(read.as_str(), path);
        assert_eq!(read.suffix_key(), suffix_key, "the suffix key of `{path}`");
        assert_eq!(read.stem(), stem, "the stem of `{path}`");
        assert_eq!(read.depth(), depth, "the depth of `{path}`");
    }

    for (path, key) in [
        ("Docs/Norn/Glossary.MD", "glossary/norn/docs/"),
        ("notes/v1.2.md", "v1.2/notes/"),
        ("Écoles/Été.md", "été/écoles/"),
        ("ÄRGER/Straße.md", "straße/ärger/"),
        ("re\u{301}sume\u{301}.md", "résumé/"),
    ] {
        let read = DocumentPath::new(path).expect("a document path");
        assert_eq!(read.suffix_key(), key, "{path}");
    }
}

/// Dot-led files and folders are not vault files; ordinary paths are.
#[test]
fn dot_led_files_and_folders_are_not_vault_files() {
    for path in [
        ".git/index.lock",
        ".git/objects/pack/pack-1.pack",
        ".obsidian/app.json",
        ".trash/photo.png",
        "notes/.drafts/photo.png",
        "notes/.photo.png",
    ] {
        assert!(
            !DocumentPath::new(path).expect("a path").is_vault_file(),
            "`{path}`"
        );
    }
    for path in ["photo.png", "assets/photo.png", "notes/v1.2"] {
        assert!(
            DocumentPath::new(path).expect("a path").is_vault_file(),
            "`{path}`"
        );
    }
}

/// Unnormalized spellings are refused with reasons; DirectoryPrefix admits
/// leaf-stem-only refusals and shares every other refusal.
#[test]
fn path_and_directory_prefix_refusals_align() {
    for (path, needle) in UNNORMALIZED.iter().copied() {
        let error = DocumentPath::new(path).expect_err("an unnormalized path");
        let StoreError::Path { problem, .. } = &error else {
            panic!("`{path}` was refused as {error:?}");
        };
        assert!(
            problem.contains(needle),
            "`{path}` -> `{problem}` missing {needle}"
        );

        match DirectoryPrefix::new(path) {
            Ok(_) => assert!(
                needle.contains("stem"),
                "`{path}` admitted despite `{needle}`"
            ),
            Err(StoreError::Path { problem, .. }) => {
                assert!(
                    problem.contains(needle),
                    "`{path}` prefix -> `{problem}` missing {needle}"
                );
            }
            Err(other) => panic!("`{path}` prefix refused as {other:?}"),
        }
    }
    for path in ["..md", "docs/..alpha", "docs", "...md", ".env"] {
        assert_eq!(
            DirectoryPrefix::new(path)
                .expect("a directory prefix")
                .as_str(),
            path
        );
    }
}

/// Rendering is total over refused spellings, preserves depth and folder/leaf
/// composition, marks replaced bytes, exposes valid unrendered ancestors, and
/// leaves admitted spellings unchanged.
#[test]
fn rendered_paths_are_total_compositional_and_preserve_ancestors() {
    for path in ["glossary.md", "docs/norn/glossary.md", ".gitignore"] {
        let read = DocumentPath::new(path).expect("a document path");
        assert!(!read.carries_marker());
        assert_eq!(read.unrendered_ancestor(), path);
        assert_eq!(DocumentPath::rendered(Path::new(path)).as_str(), path);
    }

    for (path, _) in UNNORMALIZED.iter().copied() {
        let rendered = DocumentPath::rendered(Path::new(path));
        assert!(
            DocumentPath::new(rendered.as_str()).is_ok(),
            "`{path}` -> `{}`",
            rendered.as_str()
        );
        assert_eq!(rendered.depth(), path.split('/').count(), "`{path}`");
        assert!(
            rendered.carries_marker(),
            "`{path}` -> `{}`",
            rendered.as_str()
        );

        let ancestor = rendered.unrendered_ancestor();
        assert!(!ancestor.contains(RENDERED_MARKER));
        assert!(ancestor.is_empty() || rendered.as_str().starts_with(&format!("{ancestor}/")));
        let depth = ancestor.split('/').count();
        let spelled: String = path.split('/').take(depth).collect::<Vec<_>>().join("/");
        assert!(ancestor.is_empty() || ancestor == spelled);
    }

    let admitted = ["glossary.md", "docs/norn/glossary.md", "..md/note.md"];
    for path in admitted
        .into_iter()
        .chain(UNNORMALIZED.iter().map(|(p, _)| *p))
    {
        let (mut composed, leaf) = match path.rsplit_once('/') {
            Some((folders, leaf)) => (
                folders
                    .split('/')
                    .map(|folder| rendered_folder_name(std::ffi::OsStr::new(folder)))
                    .collect::<Vec<String>>(),
                leaf,
            ),
            None => (Vec::new(), path),
        };
        composed.push(DocumentPath::rendered(Path::new(leaf)).as_str().to_string());
        assert_eq!(
            DocumentPath::rendered(Path::new(path)).as_str(),
            composed.join("/")
        );
    }

    for (path, expected) in [
        ("docs\\glossary.md", "docs\u{fffd}glossary.md"),
        ("docs/gloss\u{7}ary.md", "docs/gloss\u{fffd}ary.md"),
        ("docs/glossary\0.md", "docs/glossary\u{fffd}.md"),
        ("docs//glossary.md", "docs/\u{fffd}/glossary.md"),
        ("/docs/glossary.md", "\u{fffd}/docs/glossary.md"),
        ("docs/./glossary.md", "docs/\u{fffd}./glossary.md"),
        ("../glossary.md", "\u{fffd}../glossary.md"),
        ("..alpha", "\u{fffd}..alpha"),
        ("docs/..alpha", "docs/\u{fffd}..alpha"),
        ("", "\u{fffd}"),
    ] {
        assert_eq!(DocumentPath::rendered(Path::new(path)).as_str(), expected);
    }

    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(OsStr::from_bytes(b"docs/bad-\xff.md"));
        assert_eq!(
            DocumentPath::rendered(path).as_str(),
            "docs/bad-\u{fffd}.md"
        );
    }
}

/// Suffix probes open separator-bounded segment-aligned ranges, dual ranges
/// only for trailing `.md`, and refuse non-suffix targets.
#[test]
fn suffix_probes_open_segment_aligned_ranges_and_refuse_non_suffix_targets() {
    for (target, lower) in [
        ("glossary", "glossary/"),
        ("norn/glossary", "glossary/norn/"),
        ("docs/norn/glossary", "glossary/norn/docs/"),
    ] {
        let (read_lower, read_upper) = only_range(target);
        assert_eq!(read_lower, lower);
        assert_eq!(read_upper, format!("{}0", &lower[..lower.len() - 1]));
    }

    assert_eq!(prefixes("v1.2"), vec!["v1.2/"]);
    assert_eq!(prefixes("notes.tar"), vec!["notes.tar/"]);
    assert_eq!(prefixes("glossary.md"), vec!["glossary/", "glossary.md/"]);
    assert_eq!(
        prefixes("norn/glossary.md"),
        vec!["glossary/norn/", "glossary.md/norn/"]
    );
    assert_eq!(prefixes(".env"), vec![".env/"]);
    assert_eq!(prefixes(".env.local"), vec![".env.local/"]);
    for (lower, upper) in suffix_probe("v1.2").expect("a suffix target").ranges() {
        assert_eq!(upper, format!("{}0", &lower[..lower.len() - 1]));
    }

    let probe = suffix_probe("norn/glossary").expect("a suffix target");
    let in_range = |path: &str| {
        let key = DocumentPath::new(path)
            .expect("a document path")
            .suffix_key()
            .to_string();
        probe
            .ranges()
            .any(|(lower, upper)| key.as_str() >= lower && key.as_str() < upper)
    };
    assert!(in_range("docs/norn/glossary.md"));
    assert!(in_range("archive/docs/norn/glossary.md"));
    assert!(in_range("norn/glossary.md"));
    assert!(!in_range("docs/norntest/glossary.md"));
    assert!(!in_range("docs/norn/glossary-old.md"));
    assert!(!in_range("docs/other/glossary.md"));
    assert!(!in_range("norn/docs/glossary.md"));

    for (target, needle) in [
        ("./note.md", "relative"),
        ("../note.md", "relative"),
        ("docs/./note.md", "relative"),
        ("/norn/glossary", "absolute"),
        ("", "empty"),
        ("docs//note", "empty segment"),
        ("..md", "`.` or `..` stem"),
        ("note\0.md", "NUL"),
    ] {
        let error = suffix_probe(target).expect_err("not a suffix address");
        let StoreError::Path { problem, .. } = &error else {
            panic!("`{target}` refused as {error:?}");
        };
        assert!(
            problem.contains(needle),
            "`{target}` -> `{problem}` missing {needle}"
        );
    }
}

/// Class keys carry terminating separators, reject unopenable forms, cover
/// dual `.md` classes, and invert back to addresses opening the same class.
#[test]
fn class_keys_validate_cover_suffix_probes_and_round_trip_to_addresses() {
    let document = DocumentPath::new("docs/norn/glossary.md").expect("a document path");
    assert_eq!(raw_class_key(document.stem()).as_str(), "glossary/");

    let class = suffix_probe("glossary").expect("a class stem");
    assert_eq!(class.range_count(), 1);
    assert_eq!(class.ranges().next(), Some(("glossary/", "glossary0")));

    for target in ["glossary", "norn/glossary", "docs/norn/glossary"] {
        for (lower, _) in suffix_probe(target).expect("a suffix target").ranges() {
            assert!(lower.starts_with("glossary/"));
        }
    }

    assert_eq!(class_keys("glossary"), vec!["glossary/"]);
    assert_eq!(class_keys("glossary.md"), vec!["glossary.md/", "glossary/"]);
    assert_eq!(class_keys("v1.2"), vec!["v1.2/"]);
    assert_eq!(class_keys("notes.tar"), vec!["notes.tar/"]);
    assert!("notes.tar/" < "notes/" && !"notes.tar/".starts_with("notes/"));

    for (target, at) in [
        ("glossary.md", "docs/glossary.md"),
        ("v1.2", "notes/v1.2.md"),
        ("notes.tar", "archive/notes.tar.md"),
    ] {
        let doc = DocumentPath::new(at).expect("a document path");
        assert!(
            suffix_probe(target)
                .unwrap()
                .class_keys()
                .contains(&raw_class_key(doc.stem()))
        );
    }

    for text in ["glossary/", "glossary/norn/", ".env/"] {
        assert_eq!(ClassKey::new(text).expect("a class key").as_str(), text);
    }
    for (text, needle) in [
        ("", "empty"),
        ("glossary", "separator-terminated"),
        ("glossary/norn", "separator-terminated"),
        ("glossary//", "empty segment"),
        ("glossary/./", "`.` or `..`"),
        ("../", "`.` or `..`"),
        ("glossary\0/", "NUL"),
    ] {
        let error = ClassKey::new(text).expect_err("not a class key");
        let StoreError::Path { problem, .. } = &error else {
            panic!("`{text}` refused as {error:?}");
        };
        assert!(
            problem.contains(needle),
            "`{text}` -> `{problem}` missing {needle}"
        );
    }

    for (key, address) in [
        ("glossary/", "glossary"),
        ("glossary/norn/", "norn/glossary"),
        ("v1.md/a/", "a/v1.md"),
    ] {
        let class = ClassKey::new(key).expect("a class key");
        assert_eq!(class.address(), address);
        assert!(
            suffix_probe(&class.address())
                .unwrap()
                .class_keys()
                .contains(&class)
        );
    }
    let dotted = suffix_probe("a/v1.md").unwrap().class_keys();
    let longest = dotted.iter().max_by_key(|c| c.as_str().len()).unwrap();
    assert_eq!(
        suffix_probe(&longest.address()).unwrap().class_keys(),
        dotted
    );
}
