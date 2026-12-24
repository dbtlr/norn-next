//! A key declared `link` is compared by the link its values are, not by their
//! text: an equality, an inequality and a membership part read the key the
//! host's reading hands the store, so two spellings of one link are one value.
//!
//! A request's value is read by the reading's request side, which takes the
//! bare spelling too. Both readings here are stand-ins for the host's: the
//! store reads no link syntax, so the cases hold only that it compares by
//! whatever key it is handed, which drops a `|alias` and keeps everything
//! else.

use std::sync::Arc;

use crate::common::{Scratch, document, write_documents};
use crate::find::{map, request, string};
use norn_store::{
    ContentModel, FieldDeclaration, Found, FrontmatterValue, LinkKey, PageRefusal, SnapshotReader,
    Store,
};
use norn_wire::{FieldShape, Predicate};

const SCHEMA: &str = "link-schema";

/// The key of a `[[…]]` link with its alias dropped; anything else is no link.
fn bracketed(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix("[[")?.strip_suffix("]]")?;
    Some(format!("[[{}]]", inner.split('|').next()?))
}

/// Stored values read as [`bracketed`] links alone; a request's value may
/// also be bare.
fn link_key() -> LinkKey {
    LinkKey::new(bracketed).reading_requests(|raw| {
        if raw.is_empty() {
            None
        } else if raw.contains(['[', ']']) {
            bracketed(raw)
        } else {
            bracketed(&format!("[[{raw}]]"))
        }
    })
}

fn declared() -> ContentModel {
    ContentModel::under(SCHEMA)
        .declare_field(
            "project",
            FieldDeclaration::link(link_key()).with_shape(Some(FieldShape::Single)),
        )
        .declare_field("related", FieldDeclaration::link(link_key()))
        .declare_field("label", FieldDeclaration::text())
}

/// Four documents holding a `project` link, and two holding a `related` list,
/// the second naming one link twice.
struct Vault {
    _scratch: Scratch,
    _store: Store,
    reader: Arc<SnapshotReader>,
}

impl Vault {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        store
            .begin_request()
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .expect("pinning the schema");
        let declared = declared();
        // `label` is declared text and `loose` is declared nowhere.
        let labelled = |path: &str, project: &str, label: &str| {
            document(path, path, "a body\n").with_frontmatter(
                Some(map(vec![
                    ("project", string(project)),
                    ("label", string(label)),
                    ("loose", string(label)),
                ])),
                &declared,
            )
        };
        let held = |path: &str, project: &str| {
            document(path, path, "a body\n")
                .with_frontmatter(Some(map(vec![("project", string(project))])), &declared)
        };
        let related = |path: &str, links: [&str; 2]| {
            let links = FrontmatterValue::Sequence(links.map(string).to_vec());
            document(path, path, "a body\n")
                .with_frontmatter(Some(map(vec![("related", links)])), &declared)
        };
        write_documents(
            &mut store.begin_request(),
            &[
                labelled("notes/a.md", "[[alpha]]", "alpha"),
                labelled("notes/b.md", "[[alpha|Alpha]]", "[[alpha]]"),
                held("notes/c.md", "[[alpha#Plan]]"),
                held("notes/d.md", "[[Alpha]]"),
                related("notes/e.md", ["[[alpha|A]]", "[[beta]]"]),
                related("notes/f.md", ["[[gamma]]", "[[gamma|G]]"]),
            ],
        );
        let reader = Arc::new(store.open_reader().reader.expect("a reader"));
        Vault {
            _scratch: scratch,
            _store: store,
            reader,
        }
    }

    fn find(&self, part: Predicate) -> Result<Found, PageRefusal> {
        self.reader
            .try_take()
            .expect("an idle reader")
            .establish()
            .expect("a snapshot")
            .find(&request().with_predicates([part]), &declared())
    }

    fn plans(&self, part: Predicate) -> String {
        let plans = self
            .reader
            .try_take()
            .expect("an idle reader")
            .establish()
            .expect("a snapshot")
            .find_plans(&request().with_predicates([part]), &declared())
            .expect("the plans of an answered find");
        assert!(!plans.is_empty());
        format!("{plans:#?}")
    }

    fn paths(&self, part: Predicate) -> Vec<String> {
        self.find(part)
            .expect("an answered find")
            .rows
            .into_iter()
            .map(|row| row.path.as_str().to_string())
            .collect()
    }
}

#[test]
fn equality_on_link_keys_matches_by_key_and_distinguishes_anchors_and_case() {
    let vault = Vault::new("find-link-eq");
    let both = ["notes/a.md", "notes/b.md"];
    assert_eq!(
        vault.paths(Predicate::equal_to("project", "[[alpha]]")),
        both
    );
    assert_eq!(
        vault.paths(Predicate::equal_to("project", "[[alpha|Other]]")),
        both
    );
    assert_eq!(
        vault.paths(Predicate::equal_to("project", "[[alpha#Plan]]")),
        ["notes/c.md"]
    );
    assert_eq!(
        vault.paths(Predicate::equal_to("project", "[[Alpha]]")),
        ["notes/d.md"]
    );
    assert_eq!(
        vault.paths(Predicate::equal_to("related", "[[beta|B]]")),
        ["notes/e.md"]
    );
    assert_eq!(
        vault.paths(Predicate::equal_to("related", "[[alpha]]")),
        ["notes/e.md"]
    );
}

#[test]
fn inequality_and_membership_on_a_link_key_compare_by_key() {
    let vault = Vault::new("find-link-ne-in");
    assert_eq!(
        vault.paths(Predicate::not_equal_to("project", "[[alpha|x]]")),
        ["notes/c.md", "notes/d.md", "notes/e.md", "notes/f.md"]
    );
    assert_eq!(
        vault.paths(Predicate::in_any(
            "project",
            ["[[alpha|x]]".to_string(), "[[Alpha]]".to_string()]
        )),
        ["notes/a.md", "notes/b.md", "notes/d.md"]
    );
}

/// A membership of one value has one seek to read, so nothing is merged; a
/// document whose list holds the value twice still stands once.
#[test]
fn a_membership_of_one_value_returns_a_document_holding_it_twice_once() {
    let vault = Vault::new("find-link-one-member");
    for values in [vec!["[[gamma]]"], vec!["gamma"], vec!["gamma", "beta"]] {
        let found = vault.paths(Predicate::in_any(
            "related",
            values.iter().map(ToString::to_string),
        ));
        let kept: Vec<_> = found.iter().filter(|path| *path == "notes/f.md").collect();
        assert_eq!(kept.len(), 1, "{values:?}: {found:?}");
    }
}

/// The equality, inequality and membership parts over `key` naming `value`.
fn comparing(key: &str, value: &str) -> [Predicate; 3] {
    [
        Predicate::equal_to(key, value),
        Predicate::not_equal_to(key, value),
        Predicate::in_any(key, [value.to_string()]),
    ]
}

#[test]
fn a_bare_value_selects_what_the_bracketed_one_does_on_scalar_and_list_link_keys() {
    let vault = Vault::new("find-link-bare");
    for (key, bare, written) in [
        ("project", "alpha", "[[alpha]]"),
        ("project", "alpha#Plan", "[[alpha#Plan]]"),
        ("project", "Alpha", "[[Alpha]]"),
        ("project", "alpha|x", "[[alpha]]"),
        ("related", "beta", "[[beta]]"),
        ("related", "projects/beta", "[[projects/beta]]"),
    ] {
        for (part, same) in comparing(key, bare)
            .into_iter()
            .zip(comparing(key, written))
        {
            assert_eq!(vault.paths(part.clone()), vault.paths(same), "{part:?}");
        }
    }
    assert_eq!(
        vault.paths(Predicate::equal_to("related", "beta")),
        ["notes/e.md"]
    );
    assert!(
        vault
            .paths(Predicate::equal_to("related", "projects/beta"))
            .is_empty()
    );
    assert_eq!(
        vault.paths(Predicate::in_any(
            "project",
            ["alpha".to_string(), "[[Alpha]]".to_string()]
        )),
        ["notes/a.md", "notes/b.md", "notes/d.md"]
    );
}

#[test]
fn a_text_key_and_an_undeclared_key_compare_a_bare_value_literally() {
    let vault = Vault::new("find-link-literal");
    for key in ["label", "loose"] {
        assert_eq!(
            vault.paths(Predicate::equal_to(key, "alpha")),
            ["notes/a.md"],
            "{key}"
        );
        assert_eq!(
            vault.paths(Predicate::in_any(key, ["[[alpha]]".to_string()])),
            ["notes/b.md"],
            "{key}"
        );
    }
}

#[test]
fn a_value_that_names_no_link_is_refused_on_a_link_key() {
    let vault = Vault::new("find-link-unreadable");
    for malformed in ["", "[[alpha", "alpha]]"] {
        for part in comparing("project", malformed) {
            assert_eq!(
                vault
                    .find(part.clone())
                    .expect_err("a bound that is no link"),
                PageRefusal::UnreadableBound {
                    key: "project".to_string(),
                    value: malformed.to_string(),
                },
                "{part:?}"
            );
        }
    }
}

/// The bare spelling binds the key the bracketed one does, so it runs the
/// same statements, on the same indexes, at the same cost.
#[test]
fn a_bare_value_runs_the_statements_the_bracketed_one_runs() {
    let vault = Vault::new("find-link-plans");
    for (bare, written) in comparing("project", "alpha")
        .into_iter()
        .zip(comparing("project", "[[alpha]]"))
    {
        assert_eq!(vault.plans(bare.clone()), vault.plans(written), "{bare:?}");
    }
}
