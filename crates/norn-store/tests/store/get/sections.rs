//! A get naming `sections`: one entry per name beside each record, each what
//! a get of `note#Name` answers, read from one snapshot at a cost that follows
//! the documents and names asked for.

use norn_store::{ANSWER_BODY_CEILING, ReadBound};
use norn_wire::{GetResult, MAX_SECTIONS, MAX_TARGETS, SectionResult};

use super::*;

/// Nested headings, a comma, punctuation, two of one text and a slug.
const NOTE: &str = "# Top\nintro\n\n## Risks\nlate\n\n### Sub\ndeep\n\n## Now, then\ncomma\n\n## Why?!\npunct\n\n## Day\nfirst\n\n## Day\nsecond\n\n## Next steps\nship\n";

const NAMES: [&str; 6] = [
    "Risks",
    "Now, then",
    "Why?!",
    "next-steps",
    "## risks",
    "Top#Sub",
];

fn noted(label: &str) -> Vault {
    let with_status = parsed("alpha.md", NOTE)
        .with_frontmatter(Some(map(vec![("status", string("open"))])), &declared());
    Vault::holding(
        label,
        Sensitive,
        &[
            with_status,
            parsed("beta.md", "## Risks\nnone\n"),
            parsed("x/twin.md", "## Risks\n"),
            parsed("y/twin.md", "## Risks\n"),
        ],
    )
}

fn one(text: &str, names: &[&str]) -> GetParams {
    getting(text).with_sections(names.iter().copied())
}

fn many(texts: &[&str], names: &[&str]) -> GetParams {
    GetParams::several(address(), texts.iter().map(|text| target(text)))
        .with_sections(names.iter().copied())
}

fn record(gotten: &Gotten) -> (&DocumentRow, &[SectionResult]) {
    match &gotten.report {
        GetReport::Record {
            document, sections, ..
        } => (document, sections),
        other => panic!("a get answered {other:?}, not a record"),
    }
}

fn listed(gotten: &Gotten) -> &[GetResult] {
    match &gotten.report {
        GetReport::Targets { results, .. } => results,
        other => panic!("a get answered {other:?}, not one result per target"),
    }
}

fn sections_of(result: &GetResult) -> &[SectionResult] {
    match result {
        GetResult::Record { sections, .. } => sections,
        other => panic!("{other:?} is no record"),
    }
}

/// What a get of `note#name` alone answers for `name`.
fn anchored(vault: &Vault, note: &str, name: &str) -> SectionResult {
    match vault.get(&getting(&format!("{note}#{name}"))).report {
        GetReport::Section { heading, body, .. } => SectionResult::section(name, heading, body),
        GetReport::Record { .. } => SectionResult::missing(name),
        other => panic!("{other:?}"),
    }
}

/// **Each named section is what `note#Name` answers**, nested headings, a
/// comma, punctuation, a slug, an ATX shape and a chain included, in request
/// order with a repeat repeated; without columns the record is the path alone.
#[test]
fn each_section_equals_the_anchored_read_and_the_record_is_its_path() {
    let vault = noted("sections-equal");
    let mut names = NAMES.to_vec();
    names.push("Risks");
    let gotten = vault.get(&one("alpha", &names));
    let (document, sections) = record(&gotten);
    assert_eq!(document, &DocumentRow::new(document.path.clone()));
    let expected: Vec<_> = names
        .iter()
        .map(|name| anchored(&vault, "alpha", name))
        .collect();
    assert_eq!(sections, expected);
    assert!(gotten.unsatisfied.is_empty(), "{:?}", gotten.unsatisfied);
    assert!(matches!(&sections[0], SectionResult::Section { body, .. }
        if known(body).text() == "late\n\n### Sub\ndeep\n\n"));
}

/// **A missing name and an ambiguous one are told in place**, the ambiguous
/// with its count, where `note#Name` takes the first of the matches.
#[test]
fn a_missing_and_an_ambiguous_section_keep_their_places() {
    let vault = noted("sections-missing");
    let gotten = vault.get(&one("alpha", &["Gone", "day", "Risks"]));
    let (_, sections) = record(&gotten);
    assert_eq!(sections[0], SectionResult::missing("Gone"));
    assert_eq!(sections[1], SectionResult::ambiguous("day", 2));
    assert_eq!(sections[2], anchored(&vault, "alpha", "Risks"));
    assert_eq!(
        gotten.unsatisfied,
        [
            Unsatisfied::missing_section("Gone"),
            Unsatisfied::ambiguous_section("day", 2),
        ]
    );
    assert!(matches!(
        anchored(&vault, "alpha", "day"),
        SectionResult::Section { body, .. } if known(&body).text() == "first\n\n"
    ));
    // The second of two is named by its slug.
    let by_slug = vault.get(&one("alpha", &["day-1"]));
    let second = record(&by_slug).1;
    assert!(matches!(&second[0], SectionResult::Section { body, .. }
        if known(body).text() == "second\n\n"));
}

/// **Several targets each carry their own sections** beside the columns asked
/// for and no others; a missing or ambiguous target carries none, and every
/// part left out names its target, repeats included.
#[test]
fn several_targets_carry_sections_beside_the_columns_named() {
    let vault = noted("sections-several");
    let texts = ["alpha", "beta", "gone", "twin", "alpha"];
    let names = ["Risks", "Next steps", "Day"];
    let params = many(&texts, &names).with_columns([Column::field("status")]);
    let gotten = vault.get(&params);
    let results = listed(&gotten);
    assert_eq!(results[0], results[4]);
    assert!(matches!(&results[2], GetResult::Missing { .. }));
    assert!(matches!(&results[3], GetResult::Ambiguous { .. }));
    for (at, note) in [(0, "alpha"), (1, "beta")] {
        let GetResult::Record { document, .. } = &results[at] else {
            panic!("a record")
        };
        let alone = vault.get(&getting(note).with_columns([Column::field("status")]));
        assert!(
            matches!(&alone.report, GetReport::Record { document: own, .. } if own == document)
        );
        assert!(document.body.is_none() && document.headings.is_none());
        let single = vault.get(&one(note, &names));
        assert_eq!(sections_of(&results[at]), record(&single).1);
    }
    let of = |part: Unsatisfied, at: &str| part.of_target(target(at));
    let alpha = [of(Unsatisfied::ambiguous_section("Day", 2), "alpha")];
    let mut expected = alpha.to_vec();
    expected.extend([
        of(Unsatisfied::missing_section("Next steps"), "beta"),
        of(Unsatisfied::missing_section("Day"), "beta"),
        Unsatisfied::missing_target(target("gone")),
        Unsatisfied::ambiguous_target(target("twin")),
    ]);
    expected.extend(alpha);
    assert_eq!(gotten.unsatisfied, expected);

    let with_body = vault.get(&one("alpha", &["Risks"]).with_columns([Column::body()]));
    let (document, sections) = record(&with_body);
    assert_eq!(known(document.body.as_ref().expect("a body")).text(), NOTE);
    assert_eq!(sections.len(), 1);
}

/// **A document's headings and body are read once however many names there
/// are**, the reader is handed every name in one call, and a get without
/// sections runs none of it.
#[test]
fn one_document_is_read_once_for_all_its_sections() {
    let vault = noted("sections-once");
    let params = many(&["alpha", "beta", "alpha"], &NAMES);
    let reader = Recording::default();
    let gotten = vault
        .snapshot()
        .get(&params, &declared(), &reader)
        .expect("a get");
    assert_eq!(reader.named.borrow().len(), 2, "one call a document");
    assert!(reader.named.borrow().iter().all(|names| names == &NAMES));
    let handed: u64 = reader
        .handed
        .borrow()
        .iter()
        .map(|run| run.len() as u64)
        .sum();
    assert_eq!(gotten.work.anchor_headings, handed);
    assert_eq!(handed, 9);

    let plans = vault.plans(&params);
    let ran = |statement| {
        plans
            .iter()
            .filter(|plan| plan.statement == ReadStatement::Get(statement))
            .count()
    };
    assert_eq!(ran(GetStatement::DocumentHeadings), 2);
    assert_eq!(ran(GetStatement::DocumentBody), 2);
    assert!(
        !plans
            .iter()
            .any(|plan| plan.statement == ReadStatement::Find(FindStatement::HydrateDocuments))
    );
    assert_eq!(planned_get_work(&plans), gotten.work);

    // A get naming no section reads neither headings nor a body as sections.
    for params in [getting("alpha"), many(&["alpha", "beta"], &[])] {
        assert!(!vault.plans(&params).iter().any(|plan| matches!(
            plan.statement,
            ReadStatement::Get(GetStatement::DocumentHeadings | GetStatement::DocumentBody)
        )));
        assert_eq!(vault.get(&params).work.anchor_headings, 0);
    }

    // More names read nothing more.
    let fewer = vault.get(&many(&["alpha", "beta"], &["Risks"])).work;
    assert_eq!(fewer.statements, gotten.work.statements);
}

/// **An unreadable note's sections are unknown**, not missing.
#[test]
fn an_unreadable_note_answers_each_section_unknown() {
    let vault = broken_vault("sections-broken", true);
    let gotten = vault.get(&one("broken", &["Heading", "Heading"]));
    let (_, sections) = record(&gotten);
    assert_eq!(sections.len(), 2);
    for section in sections {
        assert!(matches!(
            section,
            SectionResult::Section {
                heading: Content::Unknown { .. },
                body: Content::Unknown { .. },
                ..
            }
        ));
    }
    assert!(gotten.unsatisfied.is_empty());
}

/// **At most 20 names, never beside an anchored target or a collection**;
/// each refusal runs no statement.
#[test]
fn sections_are_bounded_and_take_no_anchor_or_collection() {
    let vault = noted("sections-refusals");
    assert_eq!(
        record(&vault.get(&one("alpha", &["Risks"; MAX_SECTIONS])))
            .1
            .len(),
        20
    );
    let over = ["Risks"; MAX_SECTIONS + 1];
    let bound = PageRefusal::OutOfBound {
        bound: ReadBound::Sections,
        given: 21,
    };
    let not_taken = |answer| PageRefusal::PartNotTaken {
        part: RequestPart::Section,
        answer,
    };
    for (params, refusal) in [
        (one("alpha", &over), bound.clone()),
        (many(&["alpha", "gone"], &over), bound),
        (
            one("alpha#Risks", &["Day"]),
            not_taken(AnswerShape::Section),
        ),
        (one("alpha#^b", &["Day"]), not_taken(AnswerShape::Block)),
        (
            many(&["beta", "alpha#Risks"], &["Day"]),
            not_taken(AnswerShape::Section),
        ),
        (
            one("alpha", &["Day"]).with_collection(CollectionSelector::Tags),
            not_taken(AnswerShape::CollectionPage),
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
    // A single target that names no one document is refused as before.
    assert!(matches!(
        vault
            .snapshot()
            .get(&one("gone", &["Day"]), &declared(), &Text),
        Err(PageRefusal::UnknownTarget { .. })
    ));
}

/// **One answer holds at most 8 MiB of body text**: the record's body and
/// then its sections draw on it in result order, every cut body says how long
/// it is, and a cut falls between characters.
#[test]
fn a_get_past_the_answers_ceiling_cuts_in_result_and_section_order() {
    // Two sections of three-byte characters, each past the row ceiling.
    let part = "\u{20ac}".repeat(BODY_ROW_CEILING / 3 + 10);
    let body = format!("## One\n{part}\n## Two\n{part}\n");
    let documents: Vec<DocumentFacts> = (0..MAX_TARGETS)
        .map(|at| parsed(&format!("n{at:03}.md"), &body))
        .collect();
    let vault = Vault::holding("sections-ceiling", Sensitive, &documents);
    let texts: Vec<String> = (0..MAX_TARGETS).map(|at| format!("n{at:03}")).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    let params = many(&texts, &["One", "Two"]).with_columns([Column::body()]);
    let gotten = vault.get(&params);
    let mut held = Vec::new();
    for result in listed(&gotten) {
        let GetResult::Record {
            document, sections, ..
        } = result
        else {
            panic!("a record")
        };
        let column = known(document.body.as_ref().expect("a body"));
        assert_eq!(column.byte_length(), body.len() as u64);
        held.push(column.text().len());
        for section in sections {
            let SectionResult::Section { body, .. } = section else {
                panic!("a section")
            };
            let body = known(body);
            assert!(body.byte_length() > BODY_ROW_CEILING as u64);
            assert!(part.starts_with(&body.text()[..body.text().len().min(part.len())]));
            held.push(body.text().len());
        }
    }
    let total: usize = held.iter().sum();
    assert!(total <= ANSWER_BODY_CEILING, "{total}");
    assert!(total > ANSWER_BODY_CEILING - 3, "{total}");
    // Uncut up to the ceiling, then nothing but what a later head fits.
    let first_short = held
        .iter()
        .position(|&len| len < BODY_ROW_CEILING - 3)
        .expect("the ceiling is reached");
    assert!(held[first_short + 1..].iter().all(|&len| len < 3));

    // A repeated target draws on the budget each time it is answered.
    let repeated = vault.get(&many(&["n000"; MAX_TARGETS], &["One", "Two"]));
    let held: usize = listed(&repeated)
        .iter()
        .flat_map(sections_of)
        .map(|section| match section {
            SectionResult::Section { body, .. } => known(body).text().len(),
            other => panic!("{other:?}"),
        })
        .sum();
    assert!(held <= ANSWER_BODY_CEILING && held > ANSWER_BODY_CEILING - 3);
}

/// **Every section is read from the one snapshot**: a commit landing while a
/// get runs changes none of them.
#[test]
fn a_commit_during_a_get_reaches_no_section_of_it() {
    let mut vault = Vault::holding(
        "sections-one-snapshot",
        Sensitive,
        &[
            parsed("one.md", "# Head\nold\n"),
            parsed("two.md", "# Head\nold\n"),
        ],
    );
    let params = many(&["one", "two"], &["Head"]);
    let bodies = |gotten: &Gotten| -> Vec<String> {
        listed(gotten)
            .iter()
            .flat_map(sections_of)
            .map(|section| match section {
                SectionResult::Section { body, .. } => known(body).text().to_owned(),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let snapshot = vault.snapshot();
    let reader = super::several::Rewriting {
        store: RefCell::new(Some(&mut vault.store)),
    };
    let during = snapshot.get(&params, &declared(), &reader).expect("a get");
    assert!(reader.store.borrow().is_none(), "the edit landed mid-get");
    drop(snapshot);
    assert_eq!(bodies(&during), ["old\n", "old\n"]);
    assert_eq!(bodies(&vault.get(&params)), ["new\n", "new\n"]);
}
