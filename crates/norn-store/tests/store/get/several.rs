//! A get of several targets: one result per target in the request's order,
//! each what a get of it alone answers, all read from one snapshot at a cost
//! that follows the documents named.

use norn_store::ReadBound;
use norn_wire::{GetResult, MAX_TARGETS};

use super::*;

fn several(texts: &[&str]) -> GetParams {
    GetParams::several(address(), texts.iter().map(|text| target(text)))
}

/// The results a get answered.
fn results(gotten: &Gotten) -> &[GetResult] {
    match &gotten.report {
        GetReport::Targets { results, .. } => results,
        other => panic!("a get answered {other:?}, not one result per target"),
    }
}

/// What a get of `params`' `at`th target alone answers, as that target's
/// place among several carries it, and the parts it left unsatisfied.
fn alone(vault: &Vault, params: &GetParams, at: usize) -> (GetResult, Vec<Unsatisfied>) {
    let asked = params.target.as_slice()[at].clone();
    let single = GetParams::new(address(), asked.clone()).with_columns(params.columns.clone());
    let gotten = match vault.snapshot().get(&single, &declared(), &Text) {
        Ok(gotten) => gotten,
        Err(PageRefusal::UnknownTarget { target }) => {
            return (
                GetResult::missing(target.clone()),
                vec![Unsatisfied::missing_target(target)],
            );
        }
        Err(PageRefusal::AmbiguousTarget(told)) => {
            return (
                GetResult::ambiguous(told.target.clone(), told.head, told.hint),
                vec![Unsatisfied::ambiguous_target(told.target)],
            );
        }
        Err(refusal) => panic!("a get of {asked}: {refusal}"),
    };
    let left = gotten
        .unsatisfied
        .into_iter()
        .map(|part| part.of_target(asked.clone()))
        .collect();
    let result = match gotten.report {
        GetReport::Record { document, .. } => GetResult::record(asked, document),
        GetReport::Section {
            path,
            heading,
            body,
            ..
        } => GetResult::section(asked, path, heading, body),
        GetReport::Block {
            path, block, body, ..
        } => GetResult::block(asked, path, block, body),
        other => panic!("{asked} answered {other:?}"),
    };
    (result, left)
}

/// Judge a get of `params`: every place holds what its target alone answers,
/// and the answer reports every part those left unsatisfied, in order.
fn judge_places(vault: &Vault, params: &GetParams) -> Gotten {
    let gotten = vault.get(params);
    let answered = results(&gotten);
    assert_eq!(answered.len(), params.target.as_slice().len());
    let mut left = Vec::new();
    for (at, result) in answered.iter().enumerate() {
        let (expected, unsatisfied) = alone(vault, params, at);
        assert_eq!(result, &expected, "place {at} of {params:?}");
        left.extend(unsatisfied);
    }
    assert_eq!(gotten.unsatisfied, left);
    gotten
}

/// **Order is the request's, a repeated target is answered each time, and a
/// target that names no one document takes only its own place.** Records,
/// sections and blocks stand beside each other, and each equals its own get.
#[test]
fn each_place_holds_what_its_target_alone_answers() {
    for order in [Sensitive, Folding] {
        let vault = paged_vault_under(&format!("several-places-{order:?}"), 0, order);
        let mixed = several(&[
            "other",
            "twin",
            "paged",
            "gone#Heading",
            "other",
            "paged#Heading 3",
            "paged#^b2",
            "paged#Nope",
            "a/twin",
            "paged#^nope",
            "paged#",
            "twin",
            "target-1#Heading",
        ]);
        let gotten = judge_places(&vault, &mixed);
        assert_eq!(results(&gotten)[0], results(&gotten)[4]);
        // Four failing places and the two missing parts, each named.
        assert_eq!(gotten.unsatisfied.len(), 5, "{:?}", gotten.unsatisfied);
        assert!(
            matches!(&results(&gotten)[1], GetResult::Ambiguous { head, .. }
            if head.total() == 2 && head.candidates().len() == 2)
        );
        assert!(
            gotten
                .unsatisfied
                .contains(&Unsatisfied::missing_section("Nope").of_target(target("paged#Nope")))
        );
        // The rule sets are cited once for the whole answer.
        let GetReport::Targets { rule_sets, .. } = &gotten.report else {
            unreachable!()
        };
        assert!(rule_sets.is_empty());

        let none = judge_places(&vault, &several(&["gone", "twin#x", "gone"]));
        assert_eq!(none.unsatisfied.len(), 3);
        let one = judge_places(&vault, &several(&["other"]));
        assert!(one.unsatisfied.is_empty());
    }
}

/// **A shared column selection projects each record as its own get does**: a
/// readable document without the field says it is absent, an unreadable one
/// says why it is unknown, and an unknown key is reported once.
#[test]
fn columns_are_shared_and_an_unreadable_note_is_told_from_one_without_the_field() {
    let mut vault = broken_vault("several-columns", true);
    vault
        .store
        .begin_request()
        .apply_increment(
            norn_store::IncrementProvenance::Derived,
            [
                norn_store::Change::Upsert(
                    document("with.md", &"a".repeat(64), "w\n")
                        .with_frontmatter(Some(map(vec![("status", string("open"))])), &declared()),
                ),
                norn_store::Change::Upsert(document("without.md", &"b".repeat(64), "w\n")),
            ],
            &[],
            &declared(),
        )
        .expect("adding readable documents");
    let texts = ["with", "without", "broken", "gone", "with"];
    let by_status = several(&texts).with_columns([Column::field("status")]);
    let gotten = judge_places(&vault, &by_status);
    let rows: Vec<serde_json::Value> = results(&gotten)
        .iter()
        .map(|result| serde_json::to_value(result).unwrap()["document"]["fields"].clone())
        .collect();
    assert_eq!(rows[0]["value"]["status"]["raw"], "open");
    assert_eq!(rows[1]["state"], "known");
    assert_eq!(rows[1]["value"]["status"]["kind"], "absent");
    assert_eq!(
        rows[2],
        serde_json::json!({"state":"unknown","reason":"unreadable"})
    );
    // Every column, then the whole record.
    for columns in [
        vec![Column::path()],
        vec![
            Column::body(),
            Column::tags(),
            Column::findings(),
            Column::content_hash(),
        ],
        vec![],
    ] {
        judge_places(&vault, &several(&texts).with_columns(columns));
    }
    let unknown = vault.get(
        &several(&["with", "gone", "without"])
            .with_columns([Column::field("statsu"), Column::path()]),
    );
    assert!(
        matches!(
            unknown.unsatisfied.as_slice(),
            [
                Unsatisfied::UnknownProjectionKey { key, .. },
                Unsatisfied::MissingTarget { .. }
            ] if key == "statsu"
        ),
        "{:?}",
        unknown.unsatisfied
    );
}

/// **Anchored places on one document read it once and answer as their own
/// gets do**, the first of two headings of one text included, an unreadable
/// document's place unknown.
#[test]
fn anchored_places_share_one_reading_of_their_document() {
    let body = "# Log\none ^x\n\n## Day\nfirst\n\n## Day\nsecond ^y\n";
    let vault = Vault::holding(
        "several-anchors",
        Sensitive,
        &[parsed("log.md", body), parsed("other.md", body)],
    );
    let params = several(&[
        "log#Day",
        "other#Day",
        "log#^y",
        "log#Log",
        "log#Gone",
        "log#^x",
        "log#^gone",
        "log",
    ]);
    let gotten = judge_places(&vault, &params);
    let GetResult::Section { body, .. } = &results(&gotten)[0] else {
        panic!("a section")
    };
    assert_eq!(known(body).text(), "first\n\n");
    let plans = vault.plans(&params);
    let ran = |statement| {
        plans
            .iter()
            .filter(|plan| plan.statement == ReadStatement::Get(statement))
            .count()
    };
    assert_eq!(ran(GetStatement::DocumentBody), 2, "one body a document");
    assert_eq!(ran(GetStatement::DocumentHeadings), 2);
    assert_eq!(ran(GetStatement::BlockDefinition), 3, "one seek an anchor");
    assert_eq!(planned_get_work(&plans), gotten.work);
    // Three headings handed over for each of four section lookups.
    assert_eq!(gotten.work.anchor_headings, 12);

    let broken = broken_vault("several-anchors-broken", true);
    judge_places(
        &broken,
        &several(&["broken#Heading", "broken#^block", "broken"]),
    );
}

/// **The list holds 1 to 100 targets and takes no part of a collection
/// page**; a column with an anchored target is refused as its own get refuses
/// it, whatever stands beside it. Each refusal reads no document.
#[test]
fn a_list_is_bounded_and_takes_no_collection_limit_or_cursor() {
    let vault = Vault::at("several-refusals", Sensitive, &["a.md"]);
    let hundred = vault.get(&several(&["a"; MAX_TARGETS]));
    assert_eq!(results(&hundred).len(), 100);
    assert!(hundred.unsatisfied.is_empty());
    let cursor = Cursor::new(
        norn_wire::Snapshot::new("epoch", 1, None, None),
        CursorKey::ordinal("a.md", CollectionSelector::Tags, 1),
    );
    let not_taken = |part| PageRefusal::PartNotTaken {
        part,
        answer: AnswerShape::Targets,
    };
    let bound = |given| PageRefusal::OutOfBound {
        bound: ReadBound::Targets,
        given,
    };
    for (params, refusal) in [
        (several(&[]), bound(0)),
        (several(&["a"; MAX_TARGETS + 1]), bound(101)),
        (
            several(&["a"]).with_collection(CollectionSelector::Tags),
            not_taken(RequestPart::Collection),
        ),
        (several(&["a"]).with_limit(1), not_taken(RequestPart::Limit)),
        (
            several(&["a"]).with_after(cursor),
            not_taken(RequestPart::Cursor),
        ),
        (
            several(&["a", "a#H"]).with_columns([Column::path()]),
            PageRefusal::PartNotTaken {
                part: RequestPart::Column,
                answer: AnswerShape::Section,
            },
        ),
        (
            several(&["gone", "a#^b"]).with_columns([Column::path()]),
            PageRefusal::PartNotTaken {
                part: RequestPart::Column,
                answer: AnswerShape::Block,
            },
        ),
    ] {
        let snapshot = vault.snapshot();
        let before = snapshot.counters().statements_executed();
        assert_eq!(
            snapshot.get(&params, &declared(), &Text).unwrap_err(),
            refusal
        );
        assert_eq!(snapshot.counters().statements_executed(), before);
    }
}

/// **The largest request keeps every body at the row's own cut**: 100 long
/// bodies hold less than the answer's budget, so each is cut at 64 KiB and
/// says how long it is.
#[test]
fn a_hundred_long_bodies_are_each_cut_only_at_the_row_ceiling() {
    let text = "x".repeat(BODY_ROW_CEILING + 100);
    let vault = Vault::holding(
        "several-bodies",
        Sensitive,
        &[document("long.md", "hash-long", &text)],
    );
    let gotten = vault.get(&several(&["long"; MAX_TARGETS]).with_columns([Column::body()]));
    let mut held = 0;
    for result in results(&gotten) {
        let GetResult::Record { document, .. } = result else {
            panic!("a record")
        };
        let body = known(document.body.as_ref().expect("a body"));
        assert_eq!(body.text().len(), BODY_ROW_CEILING);
        assert_eq!(body.byte_length(), text.len() as u64);
        held += body.text().len();
    }
    assert!(held <= norn_store::ANSWER_BODY_CEILING);
}

/// A reader that rewrites two documents of the vault the first time a get
/// hands it one.
pub(super) struct Rewriting<'v> {
    pub(super) store: RefCell<Option<&'v mut Store>>,
}

impl Rewriting<'_> {
    fn commit_once(&self) {
        if let Some(store) = self.store.borrow_mut().take() {
            store
                .begin_request()
                .apply_increment(
                    norn_store::IncrementProvenance::Derived,
                    ["one.md", "two.md"]
                        .map(|at| norn_store::Change::Upsert(parsed(at, "# Head\nnew\n"))),
                    &[],
                    &declared(),
                )
                .expect("a commit while a get runs");
        }
    }
}

impl DocumentText for Rewriting<'_> {
    fn section(
        &self,
        headings: &[HeadingFact],
        body: &str,
        body_offset: usize,
        anchor: &str,
    ) -> Option<SectionAt> {
        self.commit_once();
        Text.section(headings, body, body_offset, anchor)
    }

    fn sections(
        &self,
        headings: &[HeadingFact],
        body: &str,
        body_offset: usize,
        names: &[String],
    ) -> Vec<NamedSection> {
        self.commit_once();
        Text.sections(headings, body, body_offset, names)
    }

    fn blocks(&self, body: &str, body_offset: usize, markers: &[u64]) -> Vec<Range<usize>> {
        Text.blocks(body, body_offset, markers)
    }
}

/// **Every place is read from the one snapshot**: a commit landing between
/// two places of a running get changes neither, and the next get reads both
/// changed.
#[test]
fn a_commit_during_a_get_reaches_no_place_of_it() {
    let mut vault = Vault::holding(
        "several-one-snapshot",
        Sensitive,
        &[
            parsed("one.md", "# Head\nold\n"),
            parsed("two.md", "# Head\nold\n"),
        ],
    );
    let params = several(&["one#Head", "two#Head"]);
    let bodies = |gotten: &Gotten| -> Vec<String> {
        results(gotten)
            .iter()
            .map(|result| match result {
                GetResult::Section { body, .. } => known(body).text().to_owned(),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let snapshot = vault.snapshot();
    let reader = Rewriting {
        store: RefCell::new(Some(&mut vault.store)),
    };
    let during = snapshot.get(&params, &declared(), &reader).expect("a get");
    assert!(reader.store.borrow().is_none(), "the edit landed mid-get");
    drop(snapshot);
    assert_eq!(bodies(&during), ["old\n", "old\n"]);
    assert_eq!(bodies(&vault.get(&params)), ["new\n", "new\n"]);
}

/// **A document's body is parsed once for all its blocks**, however many
/// targets name one and in whatever order, and not at all where none of them
/// is defined; each still answers what its own get answers.
#[test]
fn the_blocks_of_one_document_are_read_in_one_pass_of_its_body() {
    let vault = Vault::holding(
        "several-blocks",
        Sensitive,
        &[
            parsed("one.md", "first ^a\n\n# Head\nsecond ^b\n\nthird ^c\n"),
            parsed("two.md", "other ^a\n"),
        ],
    );
    let texts = [
        "one#^c",
        "two#^a",
        "one#Head",
        "one#^gone",
        "one#^a",
        "one#^c",
        "one#^b",
    ];
    let reader = Recording::default();
    let gotten = vault
        .snapshot()
        .get(&several(&texts), &declared(), &reader)
        .expect("a get");
    assert_eq!(reader.markers.into_inner(), [3, 1]);
    for (text, result) in texts.iter().zip(results(&gotten)) {
        let alone = vault.get(&getting(text)).report;
        match (result, alone) {
            (
                GetResult::Block { block, body, .. },
                GetReport::Block {
                    block: own,
                    body: text,
                    ..
                },
            ) => assert_eq!((block, body), (&own, &text)),
            (GetResult::Section { body, .. }, GetReport::Section { body: own, .. }) => {
                assert_eq!(body, &own);
            }
            (GetResult::Record { .. }, GetReport::Record { .. }) => {
                assert_eq!(*text, "one#^gone");
            }
            other => panic!("{other:?}"),
        }
    }

    let reader = Recording::default();
    vault
        .snapshot()
        .get(&several(&["one#^x", "one#^y"]), &declared(), &reader)
        .expect("a get");
    assert!(reader.markers.into_inner().is_empty());
}

/// **The work follows the documents named, never the vault**, the documents
/// are hydrated as one set, and a narrow projection reads no body.
#[test]
fn the_work_of_several_follows_the_documents_named() {
    let small = paged_vault("several-work-small", 0);
    let large = paged_vault("several-work-large", 120);
    let texts = ["paged", "other", "a/twin", "twin", "gone", "paged"];
    let anchored = ["paged#Heading 3", "paged#^b2", "other#x"];
    for params in [
        several(&texts),
        several(&texts).with_columns([Column::field("status")]),
        several(&texts).with_columns([Column::body(), Column::links(), Column::findings()]),
        several(&anchored),
    ] {
        let (at_small, at_large) = (small.get(&params).work, large.get(&params).work);
        assert_eq!(at_small, at_large, "{params:?}");
        assert_eq!(planned_get_work(&small.plans(&params)), at_small);
    }

    let hydrations = |params: &GetParams| -> Vec<String> {
        small
            .plans(params)
            .into_iter()
            .filter(|plan| plan.statement == ReadStatement::Find(FindStatement::HydrateDocuments))
            .map(|plan| plan.plan.sql)
            .collect()
    };
    let narrow = several(&texts).with_columns([Column::field("status")]);
    let wide = several(&texts).with_columns([Column::body()]);
    let [narrow] = hydrations(&narrow).try_into().expect("one hydration");
    let [wide] = hydrations(&wide).try_into().expect("one hydration");
    let one = small.plans(&getting("paged").with_columns([Column::field("status")]));
    assert_ne!(narrow, wide);
    let reads_body = |sql: &str| sql.contains("body");
    assert!(reads_body(&wide), "{wide}");
    // The narrow set reads the columns a narrow get of one reads.
    let single = one
        .iter()
        .find(|plan| plan.statement == ReadStatement::Find(FindStatement::HydrateDocuments))
        .expect("a hydration");
    assert_eq!(reads_body(&narrow), reads_body(&single.plan.sql));
    assert!(hydrations(&several(&texts).with_columns([Column::path()])).is_empty());

    // Doubling the targets adds only what resolving them costs: one class
    // read a target, and nothing to the hydration.
    let statements = |count: usize| {
        let texts: Vec<String> = (0..count).map(|at| format!("target-{at}")).collect();
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        small
            .get(&several(&texts).with_columns([Column::field("status")]))
            .work
            .statements
    };
    assert_eq!(statements(4) - statements(2), 2);
}
