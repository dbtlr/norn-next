//! **The mutation pins.** Every field the comparator projects, changed on its
//! own, makes two stores unequal.
//!
//! A comparator is only worth what it would catch, and the failure that costs
//! most is the silent one: a field the projection stopped reading still compares
//! equal, so every store passes and the suites built on it certify nothing. So
//! each case here changes exactly one projected field in one of two otherwise
//! identical stores and asserts that the comparison reports **that** field.
//! Naming the field is the point — a case that only asserted inequality would
//! pass while a different field diverged.
//!
//! The mirror image is here too. The three values the projection deliberately
//! drops — row identifiers, write generations, timestamps — are changed in one
//! store and the two stay equal, because a comparator that reported those would
//! fail every honest pair. The tombstone pillar is pinned the same way round: a
//! death one store recorded leaves the two equal, and each store answers for
//! its own deaths through the operational leg instead.
//!
//! Most mutations go through the store's own writer, which is what a caller can
//! really do. Seven fields have no writer that reaches them alone — the
//! full-text index, which is only ever written through `documents.body`; the
//! recorded size and body offset, which the store refuses to accept unless they
//! add up with the body; the frontmatter projection, which the store refuses
//! beside field rows another value derives; the two sub-fingerprints, which are
//! stamped from the columns they hash; and the timestamp, which the store reads
//! off the clock itself. Those seven reach the database through
//! `induced_failure`, the store's own fenced seam, and each case says why where
//! it does.

use crate::find::failure_of;
use norn_store::{Provenance, Store, induced_failure};
use norn_testkit::equivalence::{
    DerivedRows, Divergence, PAGE, Population, StoreProjection, assert_operationally_valid,
    tombstones,
};

use super::common::{
    Scratch, document, document_with_every_fact, keyed_by_paths, path, record_death, unread_block,
    violation, write_document, write_documents,
};

/// The documents both stores in a pin start from.
///
/// One carries every fact shape the store holds — links, headings, blocks, tags,
/// a frontmatter projection and a diagnostic count — so a pin on any of them has
/// something to change. The second is what keeps a pin about one document from
/// being a pin about the only document.
fn populate(store: &mut Store) {
    let mut request = store.begin_request();
    write_documents(
        &mut request,
        &[
            document_with_every_fact("one/glossary.md", "hash-1"),
            document("two/notes.md", "hash-2", "a second body\n"),
        ],
    );
    request
        .pin_vault_schema(b"version: 1\n", "schema-fingerprint")
        .expect("pinning the vault schema");
}

/// Two stores holding the same facts, and the label the assertions carry.
struct Pair {
    left: Store,
    right: Store,
    // Held for the length of the pair: dropping a scratch removes the directory
    // its store's file sits in.
    _scratch: (Scratch, Scratch),
}

impl Pair {
    fn new(label: &str) -> Self {
        let left_scratch = Scratch::new(&format!("{label}-left"));
        let right_scratch = Scratch::new(&format!("{label}-right"));
        let mut left = left_scratch.open();
        let mut right = right_scratch.open();
        populate(&mut left);
        populate(&mut right);
        let mut pair = Pair {
            left,
            right,
            _scratch: (left_scratch, right_scratch),
        };
        pair.assert_equivalent();
        pair
    }

    fn projections(&mut self) -> (StoreProjection, StoreProjection) {
        (
            StoreProjection::read(&mut self.left).expect("projecting the first store"),
            StoreProjection::read(&mut self.right).expect("projecting the second store"),
        )
    }

    fn assert_equivalent(&mut self) {
        let (left, right) = self.projections();
        left.assert_equivalent(&right, "two stores written the same way");
    }

    /// Change one field in the second store and report the field the comparison
    /// names.
    fn diverged(&mut self, mutate: impl FnOnce(&mut Store)) -> Divergence {
        mutate(&mut self.right);
        let (left, right) = self.projections();
        let comparison = left.compare(&right);
        assert!(
            !comparison.left.is_empty(),
            "a pin over an empty projection would pass however the comparator was neutered"
        );
        comparison.divergence.expect(
            "a projected field changed in one store and the comparison found the two equal, \
             which is what a comparator that stopped projecting that field reports",
        )
    }
}

/// One populated baseline projection, read once and compared against mutated
/// stores without re-creating or re-projecting the baseline for each pin.
fn baseline_projection(label: &str) -> StoreProjection {
    let scratch = Scratch::new(&format!("{label}-baseline"));
    let mut store = scratch.open();
    populate(&mut store);
    StoreProjection::read(&mut store).expect("projecting the baseline store")
}

/// Compare `baseline` against `store` and return the reported divergence.
fn divergence_against(baseline: &StoreProjection, store: &mut Store) -> Divergence {
    let right = StoreProjection::read(store).expect("projecting the mutated store");
    let comparison = baseline.compare(&right);
    assert!(
        !comparison.left.is_empty(),
        "a pin over an empty projection would pass however the comparator was neutered"
    );
    comparison.divergence.expect(
        "a projected field changed in one store and the comparison found the two equal, \
         which is what a comparator that stopped projecting that field reports",
    )
}

/// Open one populated store, apply `mutate`, and return its divergence against
/// `baseline`.
fn diverged_from(
    baseline: &StoreProjection,
    label: &str,
    mutate: impl FnOnce(&mut Store),
) -> Divergence {
    let scratch = Scratch::new(label);
    let mut store = scratch.open();
    populate(&mut store);
    mutate(&mut store);
    divergence_against(baseline, &mut store)
}

/// The field a divergence names, asserted against what the case changed.
fn assert_names(divergence: &Divergence, field: &str) {
    assert!(
        divergence.field.starts_with(field),
        "the comparison named `{}` and the case changed `{field}`: {divergence}",
        divergence.field
    );
}

/// **Document presence, content hash, size/offset arithmetic, and
/// sub-fingerprints are each projected.** Size, body offset, body hash and
/// frontmatter projection hash are moved out of band because the store's
/// writer keeps them coupled to the columns they summarise.
#[test]
fn document_metadata_and_hash_mutations_are_divergences() {
    let baseline = baseline_projection("pin-doc-meta");
    // Sanity check: an untouched populated store matches the baseline.
    {
        let scratch = Scratch::new("pin-doc-meta-equal");
        let mut store = scratch.open();
        populate(&mut store);
        let right = StoreProjection::read(&mut store).expect("projecting the second store");
        baseline.assert_equivalent(&right, "two stores written the same way");
    }

    type StoreMutation = (&'static str, &'static str, fn(&mut Store));
    let pins: &[StoreMutation] = &[
        ("pin-path", "document[three/new.md]", |store| {
            let mut request = store.begin_request();
            write_document(&mut request, &document("three/new.md", "hash-3", "third\n"));
        }),
        (
            "pin-content-hash",
            "document[one/glossary.md].content_hash",
            |store| {
                let mut facts = document_with_every_fact("one/glossary.md", "hash-changed");
                facts.byte_length = facts.body_offset + facts.body.len() as u64;
                let mut request = store.begin_request();
                write_document(&mut request, &facts);
            },
        ),
        (
            "pin-byte-length",
            "document[one/glossary.md].byte_length",
            |store| {
                induced_failure::execute_out_of_band(
                    store,
                    "UPDATE documents SET byte_length = byte_length + 8",
                )
                .expect("moving the recorded document size alone");
            },
        ),
        (
            "pin-body-offset",
            "document[one/glossary.md].body_offset",
            |store| {
                induced_failure::execute_out_of_band(
                    store,
                    "UPDATE documents SET body_offset = body_offset + 8",
                )
                .expect("moving the recorded body offset alone");
            },
        ),
        (
            "pin-body-hash",
            "document[one/glossary.md].body_hash",
            |store| {
                induced_failure::execute_out_of_band(
                    store,
                    "UPDATE documents SET body_hash = 'a hash of nothing stored here'",
                )
                .expect("moving the recorded body hash alone");
            },
        ),
        (
            "pin-frontmatter-hash",
            "document[one/glossary.md].frontmatter_projection_hash",
            |store| {
                induced_failure::execute_out_of_band(
                    store,
                    "UPDATE documents SET frontmatter_projection_hash = 'a hash of nothing stored here'
                     WHERE frontmatter IS NOT NULL",
                )
                .expect("moving the recorded frontmatter projection hash alone");
            },
        ),
    ];

    for &(label, field, mutate) in pins {
        let divergence = diverged_from(&baseline, label, mutate);
        assert_names(&divergence, field);
    }
}

/// **Frontmatter projection, typed field values, and frontmatter diagnostic
/// counts are each projected.**
#[test]
fn document_frontmatter_and_field_mutations_are_divergences() {
    let baseline = baseline_projection("pin-doc-fm");
    let scratch = Scratch::new("pin-doc-fm-mut");
    let mut store = scratch.open();
    populate(&mut store);

    // Typed field value via the writer.
    {
        let facts = document_with_every_fact("one/glossary.md", "hash-1");
        let typed = norn_store::ContentModel::under("schema-fingerprint").declare_field(
            "draft",
            norn_store::FieldDeclaration::number(norn_store::TypedOrder::new(|raw| {
                Some(format!("typed {raw}"))
            })),
        );
        let frontmatter = facts.frontmatter().cloned();
        let facts = facts.with_frontmatter(frontmatter, &typed);
        write_document(&mut store.begin_request(), &facts);
        assert_names(
            &divergence_against(&baseline, &mut store),
            "document[one/glossary.md].field[",
        );
    }

    // Frontmatter diagnostic count via the writer (replacing the typed rewrite).
    {
        let mut facts = document_with_every_fact("one/glossary.md", "hash-1");
        facts.frontmatter_diagnostic_count += 1;
        write_document(&mut store.begin_request(), &facts);
        assert_names(
            &divergence_against(&baseline, &mut store),
            "document[one/glossary.md].frontmatter_diagnostic_count",
        );
    }

    // Frontmatter projection column moved alone out of band after restoring.
    write_document(
        &mut store.begin_request(),
        &document_with_every_fact("one/glossary.md", "hash-1"),
    );
    induced_failure::execute_out_of_band(
        &mut store,
        "UPDATE documents SET frontmatter = '{\"draft\":false,\"title\":\"Another\"}'
         WHERE frontmatter IS NOT NULL",
    )
    .expect("moving the frontmatter projection alone");
    assert_names(
        &divergence_against(&baseline, &mut store),
        "document[one/glossary.md].frontmatter",
    );
}

/// **Document body, links, headings, block ids, and tags are each projected.**
#[test]
fn document_body_and_derived_fact_mutations_are_divergences() {
    let baseline = baseline_projection("pin-doc-facts");
    let scratch = Scratch::new("pin-doc-facts-mut");
    let mut store = scratch.open();
    populate(&mut store);

    type FactMutation = (&'static str, fn(&mut norn_store::DocumentFacts));
    let cases: &[FactMutation] = &[
        ("document[one/glossary.md].body", |facts| {
            // Same byte length so size and offset stay unchanged.
            facts.body = facts.body.replace("body", "BODY");
        }),
        ("document[one/glossary.md].link", |facts| {
            facts.links[0].target = "another-target".to_string();
        }),
        ("document[one/glossary.md].heading", |facts| {
            facts.headings[1].slug = "another-slug".to_string();
        }),
        ("document[one/glossary.md].block", |facts| {
            facts.blocks.pop();
        }),
        ("document[one/glossary.md].tag", |facts| {
            facts.tags[0].name = "area/Other".to_string();
        }),
    ];

    for &(field, edit) in cases {
        let mut facts = document_with_every_fact("one/glossary.md", "hash-1");
        edit(&mut facts);
        write_document(&mut store.begin_request(), &facts);
        assert_names(&divergence_against(&baseline, &mut store), field);
    }
}

/// **The full-text index, vault schema bytes, and vault schema fingerprint are
/// each projected independently.**
#[test]
fn full_text_index_and_vault_schema_mutations_are_divergences() {
    let baseline = baseline_projection("pin-fts-schema");

    // Full-text index mutated out of band (triggers dropped / index drift).
    let fts = diverged_from(&baseline, "pin-full-text", |store| {
        induced_failure::execute_out_of_band(
            store,
            "INSERT INTO documents_fts(rowid, body) VALUES (1, 'interloper')",
        )
        .expect("writing a term into the index alone");
    });
    assert_names(&fts, "indexed term[interloper]");

    // Vault schema bytes changed under the same fingerprint.
    let bytes = diverged_from(&baseline, "pin-vault-schema-bytes", |store| {
        store
            .begin_request()
            .pin_vault_schema(b"version: 2\n", "schema-fingerprint")
            .expect("pinning other bytes under the fingerprint already recorded");
    });
    assert_names(&bytes, "vault schema.bytes");

    // Vault schema fingerprint changed over the same bytes.
    let fp = diverged_from(&baseline, "pin-vault-schema-fingerprint", |store| {
        store
            .begin_request()
            .pin_vault_schema(b"version: 1\n", "another-fingerprint")
            .expect("pinning the same bytes under another fingerprint");
    });
    assert_names(&fp, "vault schema.fingerprint");
}

/// **A finding only one store holds — whether at a live document path or at a
/// path without a document row — is a divergence.**
#[test]
fn standing_finding_presence_and_orphan_path_mutations_are_divergences() {
    let baseline = baseline_projection("pin-findings-presence");

    let live = diverged_from(&baseline, "pin-findings", |store| {
        store
            .begin_request()
            .record_finding(&unread_block("one/glossary.md"))
            .expect("recording a finding");
    });
    assert_names(&live, "finding[one/glossary.md][0]");

    let orphan = diverged_from(&baseline, "pin-findings-without-rows", |store| {
        store
            .begin_request()
            .record_finding(&violation("nowhere/absent.md"))
            .expect("recording a finding about a path nothing derived");
    });
    assert_names(&orphan, "finding[nowhere/absent.md][0]");
}

/// **A finding's link ordinal and path keys are each projected.**
#[test]
fn finding_ordinal_and_path_key_mutations_are_divergences() {
    // Link ordinal pin.
    {
        let mut pair = Pair::new("pin-finding-ordinal");
        let about_link = |ordinal: u64| {
            let mut finding = unread_block("one/glossary.md");
            finding.ordinal = Some(ordinal);
            finding
        };
        induced_failure::record_finding_out_of_band(&mut pair.left, &about_link(1))
            .expect("recording a finding");
        let divergence = pair.diverged(|store| {
            induced_failure::record_finding_out_of_band(store, &about_link(2))
                .expect("recording a finding");
        });
        assert_names(&divergence, "finding[one/glossary.md][0].ordinal");
    }

    // Path key pin.
    {
        let mut pair = Pair::new("pin-finding-path-key");
        pair.left
            .begin_request()
            .record_finding(&keyed_by_paths("one/glossary.md", &["dir/t.md"]))
            .expect("recording a finding");
        let divergence = pair.diverged(|store| {
            store
                .begin_request()
                .record_finding(&keyed_by_paths("one/glossary.md", &["dir/u.md"]))
                .expect("recording a finding");
        });
        assert_names(&divergence, "finding[one/glossary.md][0].path_key");
    }
}

/// A finding judged against the schema rules at `at`, citing `rules` and
/// judging `value`.
fn ruled(at: &str, rules: &[&str], value: Option<&str>) -> norn_store::FindingFacts {
    let mut finding = unread_block(at);
    finding.kind = norn_wire::FindingKind::NotOneOf;
    finding.severity = norn_wire::Severity::Warning;
    finding.target = Some("status".to_string());
    finding.rules = rules.iter().map(|rule| rule.to_string()).collect();
    finding.value = value.map(str::to_string);
    finding
}

/// **A finding's cited rules and judged value — including length and hash past
/// `VALUE_HEAD_BYTES` — are projected.**
#[test]
fn finding_rule_and_value_mutations_are_divergences() {
    let shared = "x".repeat(norn_wire::VALUE_HEAD_BYTES);
    let cases = [
        (
            "pin-finding-rule",
            ruled("one/glossary.md", &["tasks"], Some("someday")),
            ruled("one/glossary.md", &["open"], Some("someday")),
            "finding[one/glossary.md][0].rule",
        ),
        (
            "pin-finding-value",
            ruled("one/glossary.md", &["tasks"], Some("someday")),
            ruled("one/glossary.md", &["tasks"], Some("later")),
            "finding[one/glossary.md][0].value_",
        ),
        (
            "pin-finding-value-bytes",
            ruled("one/glossary.md", &["tasks"], Some(&format!("{shared}a"))),
            ruled("one/glossary.md", &["tasks"], Some(&format!("{shared}ab"))),
            "finding[one/glossary.md][0].value_bytes",
        ),
        (
            "pin-finding-value-hash",
            ruled("one/glossary.md", &["tasks"], Some(&format!("{shared}a"))),
            ruled("one/glossary.md", &["tasks"], Some(&format!("{shared}b"))),
            "finding[one/glossary.md][0].value_hash",
        ),
    ];
    for (label, left_finding, right_finding, field) in cases {
        let mut pair = Pair::new(label);
        pair.left
            .begin_request()
            .record_finding(&left_finding)
            .expect("recording a finding");
        let divergence = pair.diverged(|store| {
            store
                .begin_request()
                .record_finding(&right_finding)
                .expect("recording a finding");
        });
        assert_names(&divergence, field);
    }
}

/// **Rule set identity is not projected, citing another rule set diverges and
/// fails integrity verification, and an uncited orphan rule set diverges.**
#[test]
fn rule_set_identity_citation_and_orphan_pins() {
    // Different rule_set row identities for the same rule names stay equal.
    {
        let mut pair = Pair::new("pin-rule-set-identity");
        {
            let mut request = pair.left.begin_request();
            for finding in [
                ruled("two/notes.md", &["stale"], None),
                ruled("one/glossary.md", &["tasks"], Some("someday")),
            ] {
                request
                    .record_finding(&finding)
                    .expect("recording a finding");
            }
            request
                .discard_findings_about(
                    &path("two/notes.md"),
                    norn_store::DiscardScope::Kinds(&[norn_wire::FindingKind::NotOneOf]),
                )
                .expect("discarding the finding");
        }
        pair.right
            .begin_request()
            .record_finding(&ruled("one/glossary.md", &["tasks"], Some("someday")))
            .expect("recording a finding");
        pair.assert_equivalent();
    }

    // Repointing a finding's rule_set out of band diverges on rule[0] and fails integrity.
    {
        let mut pair = Pair::new("pin-finding-rule-set");
        for store in [&mut pair.left, &mut pair.right] {
            let mut request = store.begin_request();
            for finding in [
                ruled("one/glossary.md", &["tasks"], Some("someday")),
                ruled("two/notes.md", &["open"], Some("later")),
            ] {
                request
                    .record_finding(&finding)
                    .expect("recording a finding");
            }
        }
        pair.assert_equivalent();
        let divergence = pair.diverged(|store| {
            induced_failure::execute_out_of_band(
                store,
                "UPDATE findings SET rule_set = (SELECT rule_set FROM findings WHERE path = 'two/notes.md')
                 WHERE path = 'one/glossary.md'",
            )
            .expect("moving a citation out of band");
        });
        assert_names(&divergence, "finding[one/glossary.md][0].rule[0]");
        assert!(
            matches!(
                pair.right.verify_integrity(),
                Err(norn_store::StoreError::Damaged { .. })
            ),
            "a finding cited a set its rule rows disagree with and the store verified healthy"
        );
    }

    // Discarding cleans up its rule set; leaving an uncited rule set behind diverges.
    {
        let mut pair = Pair::new("pin-rule-set-garbage");
        {
            let mut request = pair.left.begin_request();
            request
                .record_finding(&ruled("two/notes.md", &["stale"], None))
                .expect("recording a finding");
            request
                .discard_findings_about(
                    &path("two/notes.md"),
                    norn_store::DiscardScope::Kinds(&[norn_wire::FindingKind::NotOneOf]),
                )
                .expect("discarding the finding");
        }
        pair.assert_equivalent();
        let divergence = pair.diverged(|store| {
            induced_failure::execute_out_of_band(
                store,
                "INSERT INTO rule_sets (vault_schema_fingerprint, rules) VALUES ('', '[\"stale\"]')",
            )
            .expect("leaving a set behind out of band");
        });
        assert_names(&divergence, "rule set[]");
    }
}

/// **A store whose finding is keyed by a path, after that path dies, equals
/// the store built from zero over what is left.** The incremental store holds
/// a finding about a link to `dir/t.md` and then records that path's death;
/// the rebuilt store never saw `dir/t.md` or the finding. The path discard is
/// what takes the finding, so the two agree.
#[test]
fn a_path_keyed_finding_discarded_by_its_paths_death_equals_a_rebuild() {
    let incremental_scratch = Scratch::new("path-death-incremental");
    let rebuilt_scratch = Scratch::new("path-death-rebuilt");
    let mut incremental = incremental_scratch.open();
    let mut rebuilt = rebuilt_scratch.open();
    populate(&mut incremental);
    populate(&mut rebuilt);
    {
        let mut request = incremental.begin_request();
        write_document(
            &mut request,
            &document("dir/t.md", "hash-3", "the link's target\n"),
        );
        request
            .record_finding(&keyed_by_paths("two/notes.md", &["dir/t.md"]))
            .expect("recording a finding");
        record_death(&mut request, &path("dir/t.md"), Provenance::WatcherRemoval);
    }

    let incremental = StoreProjection::read(&mut incremental).expect("projecting a store");
    let rebuilt = StoreProjection::read(&mut rebuilt).expect("projecting a store");
    incremental.assert_equivalent(&rebuilt, "a path's death against a rebuild without it");
}

/// **Findings about links or about a document compare equal whatever order they
/// were filed in, with link findings ordered by ordinal.**
#[test]
fn finding_filing_order_independence_leaves_two_stores_equal() {
    // Link findings filed in two orders render in link order.
    {
        let mut pair = Pair::new("pin-link-finding-order");
        let about_link = |ordinal: u64| {
            let mut finding = unread_block("one/glossary.md");
            finding.ordinal = Some(ordinal);
            finding
        };
        for (store, ordinals) in [(&mut pair.left, [1, 2]), (&mut pair.right, [2, 1])] {
            for ordinal in ordinals {
                induced_failure::record_finding_out_of_band(store, &about_link(ordinal))
                    .expect("recording a finding");
            }
        }
        pair.assert_equivalent();
        let derived = |store: &mut Store| {
            DerivedRows::read(store)
                .expect("reading the derived rows")
                .fields()
                .clone()
        };
        let (left, right) = (derived(&mut pair.left), derived(&mut pair.right));
        assert_eq!(
            left.get("finding[one/glossary.md][0].ordinal")
                .map(String::as_str),
            Some("1"),
            "the finding about link 1 renders first"
        );
        assert_eq!(left, right, "the derived rows of the two stores");
    }

    // Document findings filed in two orders compare equal by content.
    {
        let mut pair = Pair::new("pin-document-finding-order");
        let about_document = |target: &str| {
            let mut finding = unread_block("one/glossary.md");
            finding.target = Some(target.to_string());
            finding
        };
        for (store, targets) in [(&mut pair.left, ["x", "y"]), (&mut pair.right, ["y", "x"])] {
            let mut request = store.begin_request();
            for target in targets {
                request
                    .record_finding(&about_document(target))
                    .expect("recording a finding");
            }
        }
        pair.assert_equivalent();
    }
}

/// **The exclusions: row identifiers, write generations, timestamps, and
/// tombstones leave two stores equal while each remains operationally valid.**
#[test]
fn exclusions_row_id_generation_timestamp_and_tombstones_leave_two_stores_equal() {
    let left_scratch = Scratch::new("pin-exclusions-left");
    let right_scratch = Scratch::new("pin-exclusions-right");
    let mut left = left_scratch.open();
    let mut right = right_scratch.open();

    let one = document_with_every_fact("one/glossary.md", "hash-1");
    let two = document("two/notes.md", "hash-2", "a second body\n");
    for store in [&mut left, &mut right] {
        store
            .begin_request()
            .pin_vault_schema(b"version: 1\n", "schema-fingerprint")
            .expect("pinning the vault schema");
    }
    write_documents(&mut left.begin_request(), &[one.clone(), two.clone()]);
    write_documents(&mut right.begin_request(), &[two, one.clone()]);
    write_document(&mut right.begin_request(), &one);
    induced_failure::execute_out_of_band(
        &mut right,
        "UPDATE documents SET derived_at = derived_at + 86400",
    )
    .expect("moving the timestamps a person reads");

    let left_proj = StoreProjection::read(&mut left).expect("projecting the first store");
    let right_proj = StoreProjection::read(&mut right).expect("projecting the second store");
    left_proj.assert_equivalent(
        &right_proj,
        "one vault derived twice, at two sets of identifiers, generations and instants",
    );

    // Tombstone exclusion: one store watched a third document leave; the other never saw it.
    {
        let mut request = right.begin_request();
        write_document(
            &mut request,
            &document("three/gone.md", "hash-3", "a departed body\n"),
        );
        record_death(&mut request, &path("three/gone.md"), Provenance::HealPrune);
    }
    assert_eq!(
        tombstones(&mut left)
            .expect("draining the first store's tombstones")
            .len(),
        0
    );
    assert_eq!(
        tombstones(&mut right)
            .expect("draining the second store's tombstones")
            .len(),
        1
    );
    let left_proj = StoreProjection::read(&mut left).expect("projecting the first store");
    let right_proj = StoreProjection::read(&mut right).expect("projecting the second store");
    left_proj.assert_equivalent(&right_proj, "a death one store recorded");
    assert_operationally_valid(&mut left, "the store that never saw the document");
    assert_operationally_valid(&mut right, "the store that watched it leave");
}

/// **Drifted suffix keys and path keys are caught by the operational leg's
/// recomputation at rest.**
#[test]
fn drifted_suffix_key_and_path_key_fail_the_operational_leg() {
    for (label, sql, expected) in [
        (
            "operational-leg-suffix-key",
            "UPDATE documents SET suffix_key = 'drift/'",
            "holds a suffix key its own path does not produce",
        ),
        (
            "operational-leg-path-key",
            "UPDATE documents SET path_key = 'drift.md'",
            "holds a path key its own path does not produce",
        ),
    ] {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        populate(&mut store);
        induced_failure::execute_out_of_band(&mut store, sql).expect("moving the stored key alone");
        let message = failure_of(label, || {
            assert_operationally_valid(&mut store, label);
        });
        assert!(
            message.contains(expected),
            "{label}: expected `{expected}`, got `{message}`"
        );
    }
}

/// The path of the `ordinal`-th document of a numbered vault, counting from one.
///
/// The zero padding is what makes the numbering the byte order: `doc-0002.md`
/// sorts ahead of `doc-0010.md`, so a case can name the row a page ends on.
fn numbered(ordinal: usize) -> String {
    format!("doc-{ordinal:04}.md")
}

/// A vault of `count` documents at those paths.
fn many_documents(store: &mut Store, count: usize) {
    let facts: Vec<_> = (1..=count)
        .map(|ordinal| document(&numbered(ordinal), "hash-1", "a body\n"))
        .collect();
    write_documents(&mut store.begin_request(), &facts);
}

/// Move one row's stored suffix key off the path that produced it.
fn drift_one_key(store: &mut Store, at: &str) {
    induced_failure::execute_out_of_band(
        store,
        &format!("UPDATE documents SET suffix_key = 'drift/' WHERE path = '{at}'"),
    )
    .expect("moving one stored suffix key");
}

/// **The operational leg's paged key recomputation reaches both the row a page
/// ends on and the final row of the short last page.**
#[test]
fn drifted_suffix_key_at_page_boundaries_fails_the_operational_leg() {
    let scratch = Scratch::new("operational-leg-suffix-key-pages");
    let mut store = scratch.open();
    let rows = PAGE * 2 + 1;
    many_documents(&mut store, rows);

    // Drift on the exact row where the first page ends.
    let page_end = numbered(PAGE);
    drift_one_key(&mut store, &page_end);
    let message = failure_of("suffix key drifted where a page ends", || {
        assert_operationally_valid(&mut store, "a store whose key drifted where a page ends");
    });
    assert!(
        message.contains("holds a suffix key its own path does not produce"),
        "unexpected panic message: {message}"
    );

    // Restore that row cleanly via the writer, verify valid, then drift the final row.
    write_document(
        &mut store.begin_request(),
        &document(&page_end, "hash-1", "a body\n"),
    );
    assert_operationally_valid(&mut store, "restored page-end row");

    drift_one_key(&mut store, &numbered(rows));
    let message = failure_of("suffix key drifted on the last page", || {
        assert_operationally_valid(&mut store, "a store whose key drifted on the last page");
    });
    assert!(
        message.contains("holds a suffix key its own path does not produce"),
        "unexpected panic message: {message}"
    );
}

/// **The operational leg, and what it is separate from.** A store answers for
/// its own soundness whatever another store says, and the leg reads the pillars
/// no equivalence claim covers: the recorded store schema against the schema
/// actually held, the deaths against the vocabulary and the generations that
/// order them, and the migration ledger the pre-release build keeps empty.
#[test]
fn a_store_written_through_its_own_api_is_operationally_valid() {
    let scratch = Scratch::new("operational-leg");
    let mut store = scratch.open();
    populate(&mut store);
    record_death(
        &mut store.begin_request(),
        &path("two/notes.md"),
        Provenance::HealPrune,
    );
    assert_operationally_valid(&mut store, "a store written through its own API");

    let projection = StoreProjection::read(&mut store).expect("projecting the store");
    projection.assert_holds(
        "a store written through its own API",
        &[(
            "one/glossary.md",
            "the body of the document\n\nwith two paragraphs\n",
        )],
    );
    projection.assert_population_at_least(
        "a store written through its own API",
        Population {
            documents: 1,
            facts: 8,
            findings: 0,
            indexed_terms: 1,
            indexed_trigrams: 1,
            vault_schema_pinned: true,
        },
    );
}
