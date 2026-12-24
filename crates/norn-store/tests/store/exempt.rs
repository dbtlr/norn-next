//! A validation exemption keeps a document's own links out of link health:
//! the store files no link-health finding about a link an exempt document
//! holds, judges every link a judged document holds as ever — one naming an
//! exempt document included — and lands, through a changeset and through an
//! in-database reload that moves the exemption, the findings a store built
//! from zero under the same declaration lands.

use std::collections::BTreeSet;

use norn_store::{
    Change, ContentModel, DocumentFacts, IncrementProvenance, Provenance, SchemaReloadPlan, Store,
    StoredPathOrder,
};
use norn_wire::Pattern;

use crate::common::{Scratch, path};
use crate::health::derived;

use StoredPathOrder::{AsciiCaseInsensitive as Folding, Sensitive};

const UNEXEMPT: &str = "unexempt";
const EXEMPT: &str = "exempt";

/// The declaration pinned under `fingerprint`, exempting `exempt`.
fn declared(fingerprint: &str, exempt: &[&str]) -> ContentModel {
    exempt
        .iter()
        .fold(ContentModel::under(fingerprint), |model, glob| {
            model.declare_validation_exempt(Pattern::parse(glob).expect("a glob"))
        })
}

/// A template holding a placeholder link, an ordinary note with the same
/// links, a judged linker naming the template and a template that is not
/// there, and a note in a folder whose name only starts like the template
/// folder's.
fn documents() -> Vec<DocumentFacts> {
    vec![
        derived(
            "Templates/meeting.md",
            "# {{title}}\n\n[[{{project}}]] [[nowhere]]\n",
        ),
        derived(
            "notes/meeting.md",
            "# {{title}}\n\n[[{{project}}]] [[nowhere]]\n",
        ),
        derived(
            "notes/hub.md",
            "# Hub\n\n[[Templates/meeting]] [[Templates/gone]]\n",
        ),
        derived("templates-old/kept.md", "# Kept\n\n[[nowhere]]\n"),
    ]
}

/// Every finding the store holds, as `(path, kind, target)`.
fn findings(store: &mut Store) -> BTreeSet<(String, String, Option<String>)> {
    let request = store.begin_request();
    let mut all = BTreeSet::new();
    for at in [
        "Templates/meeting.md",
        "notes/meeting.md",
        "notes/hub.md",
        "templates-old/kept.md",
        "out/meeting.md",
    ] {
        for finding in request.stored_findings(&path(at)).expect("the findings") {
            all.insert((at.to_string(), finding.kind, finding.target));
        }
    }
    all
}

/// A store over `order` holding [`documents`], built from zero under
/// `model`, pinned under its fingerprint.
fn built(label: &str, order: StoredPathOrder, model: &ContentModel) -> (Scratch, Store) {
    let scratch = Scratch::new(label);
    let mut store = scratch.open_under(order);
    store.finish_construction().expect("finishing construction");
    let fingerprint = model.schema().expect("a pinned declaration").to_string();
    store
        .begin_request()
        .pin_vault_schema(fingerprint.as_bytes(), &fingerprint)
        .expect("pinning");
    store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            documents().into_iter().map(Change::Upsert),
            &[],
            model,
        )
        .expect("writing the documents");
    (scratch, store)
}

fn broken(at: &str, target: &str) -> (String, String, Option<String>) {
    (
        at.to_string(),
        "link/broken".to_string(),
        Some(target.to_string()),
    )
}

/// Reload `store` from `old` to `new` in the database, as the host does.
fn reload(store: &mut Store, old: &ContentModel, new: &ContentModel) {
    let fingerprint = new.schema().expect("a pinned declaration").to_string();
    let pin = store
        .begin_request()
        .pin_vault_schema_for_reload(&SchemaReloadPlan {
            bytes: fingerprint.as_bytes(),
            fingerprint: &fingerprint,
            old_model: Some(old),
            new_model: new,
        })
        .expect("pinning for the reload");
    store
        .begin_request()
        .apply_schema_reload::<std::convert::Infallible>(
            new,
            &pin,
            false,
            false,
            |_| Ok(norn_store::ReloadJudgment::default()),
            |_| {},
        )
        .expect("the reload");
}

#[test]
fn an_exempt_documents_links_file_no_finding_and_links_to_it_are_judged() {
    for order in [Sensitive, Folding] {
        let model = declared(EXEMPT, &["templates/**"]);
        let (_scratch, mut store) = built("exempt-links", order, &model);
        let folds = order == Folding;
        let mut expected = BTreeSet::from([
            broken("notes/meeting.md", "{{project}}"),
            broken("notes/meeting.md", "nowhere"),
            broken("notes/hub.md", "Templates/gone"),
            broken("templates-old/kept.md", "nowhere"),
        ]);
        if !folds {
            // On a root that tells case apart, `templates/**` does not name
            // `Templates`, so the template is judged as any note is.
            expected.insert(broken("Templates/meeting.md", "{{project}}"));
            expected.insert(broken("Templates/meeting.md", "nowhere"));
        }
        assert_eq!(findings(&mut store), expected, "{order:?}");

        // No exemption declared is no exemption.
        let (_bare, mut bare) = built("exempt-none", order, &declared(UNEXEMPT, &[]));
        let all = findings(&mut bare);
        assert!(
            all.contains(&broken("Templates/meeting.md", "nowhere")),
            "{all:?}"
        );
        assert_eq!(all.len(), 6, "{all:?}");
    }
}

/// An in-database reload that adds or removes an exemption lands the link
/// findings a from-zero build under the new declaration lands, both ways,
/// and a changeset moving a document out of an exempt place judges its
/// links where it lands.
#[test]
fn a_reload_or_a_move_that_moves_the_exemption_equals_a_build_from_zero() {
    let exempting = declared(EXEMPT, &["Templates/**"]);
    let unexempting = declared(UNEXEMPT, &[]);
    let (_scratch, mut store) = built("exempt-reload", Sensitive, &unexempting);
    let (_a, mut from_zero_exempt) = built("exempt-zero-a", Sensitive, &exempting);
    let (_b, mut from_zero_unexempt) = built("exempt-zero-b", Sensitive, &unexempting);
    let exempt_findings = findings(&mut from_zero_exempt);
    let unexempt_findings = findings(&mut from_zero_unexempt);
    assert_ne!(exempt_findings, unexempt_findings);

    reload(&mut store, &unexempting, &exempting);
    assert_eq!(
        findings(&mut store),
        exempt_findings,
        "adding the exemption"
    );
    reload(&mut store, &exempting, &unexempting);
    assert_eq!(
        findings(&mut store),
        unexempt_findings,
        "removing the exemption"
    );
    reload(&mut store, &unexempting, &exempting);
    assert_eq!(findings(&mut store), exempt_findings, "adding it again");

    // The template moves out of its exempt place byte for byte: its links
    // are judged where it lands.
    let mut moved = documents().remove(0);
    moved.path = path("out/meeting.md");
    store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            [
                Change::Death {
                    path: path("Templates/meeting.md"),
                    provenance: Provenance::WatcherRemoval,
                },
                Change::Upsert(moved),
            ],
            &[],
            &exempting,
        )
        .expect("the move");
    let after = findings(&mut store);
    assert!(
        after.contains(&broken("out/meeting.md", "{{project}}")),
        "{after:?}"
    );
    assert!(after.contains(&broken("out/meeting.md", "nowhere")));
    assert!(after.contains(&broken("notes/hub.md", "Templates/meeting")));
}

/// **Measurement probe, run by hand in release**: what the exemption costs a
/// warm edit and a reload, each clock paired with its link counters, over a
/// known-answer vault of 10,000 notes, 100 of them templates, each holding a
/// resolving link, a broken one and a link to a template.
///
/// `cargo test --release -p norn-store --test store exemption_cost -- --ignored --nocapture`
#[test]
#[ignore = "a measurement probe, run by hand in release"]
#[allow(clippy::disallowed_macros)] // The probe's report is read by a person.
fn exemption_cost() {
    use std::time::{Duration, Instant};

    const NOTES: usize = 10_000;
    const TEMPLATES: usize = 100;
    let stem = |i: usize| {
        if i < TEMPLATES {
            format!("t-{i}")
        } else {
            format!("n-{i}")
        }
    };
    let note = |i: usize| {
        let at = if i < TEMPLATES {
            format!("templates/{}.md", stem(i))
        } else {
            format!("notes/{}.md", stem(i))
        };
        let body = format!(
            "# {i}\n\n[[{}]] [[nowhere-{i}]] [[t-{}]]\n",
            stem((i + 1) % NOTES),
            i % TEMPLATES
        );
        derived(&at, &body)
    };
    let exempting = declared(EXEMPT, &["templates/**"]);
    let judging = declared(UNEXEMPT, &[]);
    let ignoring =
        declared("ignoring", &[]).declare_ambiguity_ignore(Pattern::parse("x/**").unwrap());
    let broken_findings = |store: &mut Store| -> u64 {
        let request = store.begin_request();
        let mut cursor = None;
        let mut total = 0;
        loop {
            let page = request
                .stored_findings_after(cursor, 500)
                .expect("findings");
            let Some((last, _)) = page.last() else { break };
            cursor = Some(*last);
            total += page.len() as u64;
        }
        total
    };
    let counted = |counters: &norn_store::DerivationCounters| {
        format!(
            "links_judged={} links_redecided={} findings_written={} findings_discarded={}",
            counters.get("links_judged").unwrap_or(0),
            counters.get("links_redecided").unwrap_or(0),
            counters.get("findings_written").unwrap_or(0),
            counters.get("findings_discarded").unwrap_or(0),
        )
    };
    for (label, model) in [("no exemption", &judging), ("exemption", &exempting)] {
        let scratch = Scratch::new("exemption-cost");
        let mut store = scratch.open_under(Sensitive);
        store.finish_construction().unwrap();
        let fingerprint = model.schema().unwrap().to_string();
        store
            .begin_request()
            .pin_vault_schema(fingerprint.as_bytes(), &fingerprint)
            .unwrap();
        for chunk in (0..NOTES).collect::<Vec<_>>().chunks(1000) {
            store
                .begin_request()
                .apply_increment(
                    IncrementProvenance::Derived,
                    chunk.iter().map(|&i| Change::Upsert(note(i))),
                    &[],
                    model,
                )
                .unwrap();
        }
        // Known answer: one broken link per judged note.
        let expected = if label == "exemption" {
            NOTES - TEMPLATES
        } else {
            NOTES
        } as u64;
        assert_eq!(broken_findings(&mut store), expected, "{label}");
        for (what, i) in [("note edit", TEMPLATES + 7), ("template edit", 7)] {
            let mut best = Duration::MAX;
            let mut counters = String::new();
            for round in 0..7 {
                let mut facts = note(i);
                facts.body = format!("{}\nround {round}\n", facts.body);
                facts.byte_length = facts.body.len() as u64;
                facts.content_hash = format!("hash-{i}-{round}");
                let started = Instant::now();
                let mut request = store.begin_request();
                request
                    .apply_increment(
                        IncrementProvenance::Derived,
                        [Change::Upsert(facts)],
                        &[],
                        model,
                    )
                    .unwrap();
                let elapsed = started.elapsed();
                if elapsed < best {
                    best = elapsed;
                    counters = counted(&request.finish());
                }
            }
            println!("{label}: warm {what}: best {best:?} [{counters}]");
        }
        assert_eq!(broken_findings(&mut store), expected, "{label} after edits");
        if label == "exemption" {
            // Reloads that move the exemption, and one that moves the
            // ambiguity-ignore set, which re-judges every link.
            let mut old = exempting.clone();
            let same = declared("same-exemption", &["templates/**"]);
            for (what, new) in [
                ("reload moving nothing the store reads", &same),
                ("reload removing the exemption", &judging),
                ("reload adding the exemption", &exempting),
                ("reload moving ambiguity_ignore", &ignoring),
            ] {
                let fingerprint = new.schema().unwrap().to_string();
                let started = Instant::now();
                let pin = store
                    .begin_request()
                    .pin_vault_schema_for_reload(&SchemaReloadPlan {
                        bytes: fingerprint.as_bytes(),
                        fingerprint: &fingerprint,
                        old_model: Some(&old),
                        new_model: new,
                    })
                    .unwrap();
                let mut request = store.begin_request();
                request
                    .apply_schema_reload::<std::convert::Infallible>(
                        new,
                        &pin,
                        false,
                        false,
                        |_| Ok(norn_store::ReloadJudgment::default()),
                        |_| {},
                    )
                    .unwrap();
                let elapsed = started.elapsed();
                println!("{what}: {elapsed:?} [{}]", counted(&request.finish()));
                old = new.clone();
            }
            assert_eq!(broken_findings(&mut store), NOTES as u64);
        }
    }
}
