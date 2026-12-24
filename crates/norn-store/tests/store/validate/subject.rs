//! Selecting findings by what they are about: a frontmatter field, or a link
//! as it is written.
//!
//! The findings here are a table stating what each is about, and every read
//! that selects findings is held to that table: a page drained at any size, a
//! summary, the error verdict, and a repair's batches with their count of what
//! remains.

use norn_store::{PageRefusal, ReadStatement, ValidateStatement, Validation};
use norn_wire::{
    AllowedTypes, Cursor, FindingFamily, FindingKind, FindingRow, FindingSelector, KindTally,
    Predicate, Severity, ValidateParams, WrongTargetType,
};

use super::batch::{drained, selecting};
use super::{Validating, declared, document, judged, map, string, validating};
use crate::common::write_documents;

use FindingKind::{
    Broken, MissingHeading, NotOneOf, PathNamesNoDocument, RequiredMissing, UndeclaredTag,
    WrongTargetType as WrongType,
};
use Severity::{Error, Warning};

/// One finding: its kind, severity and path, the field, tag or address its
/// `target` holds, the link a wrong target type is about, and its rules.
#[derive(Clone, Copy, Debug)]
struct Stood {
    kind: FindingKind,
    severity: Severity,
    path: &'static str,
    target: &'static str,
    link: Option<&'static str>,
    rules: &'static [&'static str],
}

const fn about(
    kind: FindingKind,
    severity: Severity,
    path: &'static str,
    target: &'static str,
    rules: &'static [&'static str],
) -> Stood {
    Stood {
        kind,
        severity,
        path,
        target,
        link: None,
        rules,
    }
}

const fn linked(path: &'static str, field: &'static str, link: &'static str) -> Stood {
    Stood {
        link: Some(link),
        ..about(WrongType, Error, path, field, &["open"])
    }
}

/// Every finding, each kind's in path order. A tag is spelled as a field is,
/// a document's finding as a link is, and two fields differ only by case.
const STOOD: [Stood; 20] = [
    about(PathNamesNoDocument, Warning, "c.md", "gone", &[]),
    about(UndeclaredTag, Warning, "a.md", "owner", &[]),
    about(NotOneOf, Warning, "b.md", "status", &["open"]),
    about(RequiredMissing, Error, "a.md", "owner", &["tasks"]),
    about(RequiredMissing, Error, "a.md", "status", &["tasks"]),
    about(RequiredMissing, Warning, "b.md", "Owner", &["open"]),
    // No document row stands at this path.
    about(RequiredMissing, Warning, "none.md", "owner", &["open"]),
    linked("c.md", "project", "gone"),
    linked("c.md", "project", "plans/roadmap#Goals"),
    about(Broken, Warning, "a.md", "gone", &[]),
    about(Broken, Warning, "a.md", "gone#Part", &[]),
    about(Broken, Error, "a.md", "gone#^id", &[]),
    about(Broken, Warning, "a.md", "Gone", &[]),
    about(Broken, Warning, "a.md", "folder/gone", &[]),
    about(Broken, Warning, "a.md", "gone.md", &[]),
    about(Broken, Warning, "b.md", "gone2", &[]),
    about(Broken, Warning, "b.md", "owner", &[]),
    about(MissingHeading, Warning, "b.md", "note#Top#Sub", &[]),
    // Written as Markdown links, whose addresses hold what no wikilink's does.
    about(Broken, Warning, "c.md", "gone|x [2].md", &[]),
    about(MissingHeading, Warning, "c.md", "trail .md#Part ", &[]),
];

/// Each way of asking for a target, and the written links it names.
const TARGETS: [(&[&str], &[&str]); 15] = [
    (&["gone"], &["gone", "gone#Part", "gone#^id"]),
    (&["[[gone]]"], &["gone", "gone#Part", "gone#^id"]),
    (&["[[gone|Lost]]"], &["gone", "gone#Part", "gone#^id"]),
    // Text outside brackets is the address itself, and never cut.
    (&["gone|Lost"], &[]),
    (&["gone|x [2].md"], &["gone|x [2].md"]),
    (&["trail .md#Part "], &["trail .md#Part "]),
    (&["gone#Part"], &["gone#Part"]),
    (&["[[gone#Part|Lost]]"], &["gone#Part"]),
    (&["gone#^id"], &["gone#^id"]),
    (&["gone#part"], &[]),
    (&["Gone"], &["Gone"]),
    (&["note"], &["note#Top#Sub"]),
    // Of two texts one may cover what the other names.
    (&["gone#Part", "gone"], &["gone", "gone#Part", "gone#^id"]),
    (
        &["plans/roadmap", "gone.md"],
        &["plans/roadmap#Goals", "gone.md"],
    ),
    (&["gone,gone2"], &[]),
];

const FIELDS: [&[&str]; 5] = [
    &["owner"],
    &["Owner"],
    &["owner", "status", "owner"],
    &["project"],
    // Named by the schema, and nothing is wrong with it.
    &["title"],
];

impl Stood {
    fn is_of_link(&self) -> bool {
        self.link.is_some() || self.kind.as_str().starts_with("link/")
    }

    /// The link the finding is about, as written.
    fn written(&self) -> Option<&'static str> {
        self.is_of_link().then(|| self.link.unwrap_or(self.target))
    }
}

/// The table's findings over three documents, `a.md` open, `b.md` closed and
/// `c.md` with no status, in a store whose verdicts are retained.
fn standing(label: &str) -> Validating {
    let mut held = Validating::new(label);
    let declared = declared();
    super::induced_failure::execute_out_of_band(&mut held.store, "DELETE FROM findings")
        .expect("clearing the shared fixture's findings");
    let with = |at: &str, entries: Vec<(&str, norn_store::FrontmatterValue)>| {
        document(at, &format!("hash-subject-{at}"), "a body\n")
            .with_frontmatter(Some(map(entries)), &declared)
    };
    write_documents(
        &mut held.store.begin_request(),
        &[
            with("a.md", vec![("status", string("open"))]),
            with(
                "b.md",
                vec![
                    ("status", string("closed")),
                    ("Owner", string("sam")),
                    ("title", string("B")),
                ],
            ),
            with(
                "c.md",
                vec![("project", string("p")), ("owner", string("kim"))],
            ),
        ],
    );
    let mut ordinals = std::collections::BTreeMap::new();
    for stood in &STOOD {
        let mut finding = judged(
            stood.kind,
            stood.severity,
            stood.path,
            Some(stood.target),
            stood.rules,
            None,
        );
        if stood.is_of_link() {
            let ordinal = ordinals.entry(stood.path).or_insert(0_u64);
            finding.ordinal = Some(*ordinal);
            *ordinal += 1;
        }
        finding.target_type = stood
            .link
            .map(|link| WrongTargetType::new(link, AllowedTypes::of(["project"])));
        held.stand(&finding);
    }
    held.store
        .finish_construction()
        .expect("finishing the construction");
    held
}

/// What a row says it is: its kind, path, target and the link of a wrong
/// target type.
type Shown = (&'static str, String, String, Option<String>);

fn shown(rows: &[FindingRow]) -> Vec<Shown> {
    rows.iter()
        .map(|row| {
            (
                row.kind.as_str(),
                row.path.to_string(),
                row.target.clone().expect("every finding here names one"),
                row.target_type.as_ref().map(|held| held.link.clone()),
            )
        })
        .collect()
}

fn expected(admits: impl Fn(&Stood) -> bool) -> Vec<&'static Stood> {
    STOOD.iter().filter(|stood| admits(stood)).collect()
}

/// Hold every read of `params` to `stood`, the findings it selects.
fn assert_selects(held: &Validating, params: &ValidateParams, stood: &[&Stood]) {
    let mut wanted: Vec<Shown> = stood
        .iter()
        .map(|stood| {
            (
                stood.kind.as_str(),
                stood.path.to_string(),
                stood.target.to_string(),
                stood.link.map(str::to_string),
            )
        })
        .collect();
    wanted.sort();
    let sorted = |mut rows: Vec<Shown>| {
        rows.sort();
        rows
    };
    let errors = stood.iter().any(|stood| stood.severity == Error);
    for limit in [1, 100] {
        let (mut rows, mut page) = (Vec::new(), params.clone().with_limit(limit));
        loop {
            let answer = held.validate(&page);
            assert_eq!(answer.has_errors, errors, "the verdict of {page:?}");
            let Validation::Findings {
                rows: read, next, ..
            } = answer.answer
            else {
                panic!("a page answered a summary");
            };
            rows.extend(shown(&read));
            match next {
                Some(next) => page = page.with_after(next),
                None => break,
            }
        }
        assert_eq!(sorted(rows), wanted, "{params:?} by {limit}");

        let repairing = selecting(params);
        let batches = drained(held, &repairing, limit);
        let first = held.batch(&repairing.clone().with_limit(limit));
        assert_eq!(
            first.rows.len() as u64 + first.remaining.expect("a first batch counts"),
            wanted.len() as u64,
            "what remains of a repair of {params:?} by {limit}"
        );
        assert_eq!(
            sorted(shown(&batches.concat())),
            wanted,
            "a repair of {params:?} by {limit}"
        );
    }
    let mut tallies: Vec<KindTally> = Vec::new();
    for (kind, severity) in FindingKind::ALL
        .iter()
        .flat_map(|kind| Severity::ALL.map(|severity| (*kind, severity)))
    {
        let count = stood
            .iter()
            .filter(|stood| stood.kind == kind && stood.severity == severity)
            .count() as u64;
        if count > 0 {
            tallies.push(KindTally::new(kind, severity, count));
        }
    }
    let order = |tally: &KindTally| (tally.kind.as_str(), tally.severity.as_str());
    tallies.sort_by_key(order);
    let mut summary = held.summary(params);
    summary.sort_by_key(order);
    assert_eq!(summary, tallies, "the summary of {params:?}");
    let summarized = held.validate(&params.clone().summarized());
    assert_eq!(summarized.has_errors, errors, "the summary of {params:?}");
}

/// **A field selects the `field/` findings about exactly that field, and a
/// target the findings about a link written to it**: never a tag, a document's
/// finding or a link spelled as the field is, nor a field or a document's
/// finding spelled as the link is. Several values admit any of them, and a
/// field beside a target admits what both do. Every read answers the same
/// selection.
#[test]
fn a_field_and_a_target_select_what_a_finding_is_about_by_every_read() {
    let held = standing("subject-selections");
    let field_of = |stood: &Stood, fields: &[&str]| {
        stood.kind.as_str().starts_with("field/") && fields.contains(&stood.target)
    };
    let link_of = |stood: &Stood, links: &[&str]| {
        stood
            .written()
            .is_some_and(|written| links.contains(&written))
    };
    for fields in FIELDS {
        assert_selects(
            &held,
            &validating().with_fields(fields.iter().copied()),
            &expected(|stood| field_of(stood, fields)),
        );
    }
    for (targets, links) in TARGETS {
        assert_selects(
            &held,
            &validating().with_targets(targets.iter().copied()),
            &expected(|stood| link_of(stood, links)),
        );
        assert_selects(
            &held,
            &validating()
                .with_fields(["project", "owner"])
                .with_targets(targets.iter().copied()),
            &expected(|stood| field_of(stood, &["project", "owner"]) && link_of(stood, links)),
        );
    }
}

/// **A finding filter narrows beside every other filter**: kinds, a family, a
/// severity, a rule, and parts judging the finding's path and its
/// document. A document filter keeps its own meaning: `missing owner` keeps
/// every finding of a document with no owner, and `owner` the findings about
/// the owner of any document.
#[test]
fn a_finding_filter_combines_with_every_other_filter() {
    let held = standing("subject-combined");
    type Admits = fn(&Stood) -> bool;
    type Narrow = fn(ValidateParams) -> ValidateParams;
    let subjects: [(ValidateParams, Admits); 3] = [
        (validating().with_fields(["owner", "project"]), |stood| {
            stood.kind.as_str().starts_with("field/")
                && ["owner", "project"].contains(&stood.target)
        }),
        (validating().with_targets(["gone"]), |stood| {
            stood
                .written()
                .is_some_and(|link| ["gone", "gone#Part", "gone#^id"].contains(&link))
        }),
        (
            validating().with_fields(["project"]).with_targets(["gone"]),
            |stood| stood.link == Some("gone"),
        ),
    ];
    let narrowed: [(Narrow, Admits); 13] = [
        (
            |params| params.with_kinds([FindingSelector::Family(FindingFamily::Field)]),
            |stood| stood.kind.as_str().starts_with("field/"),
        ),
        (
            |params| params.with_kinds([Broken, RequiredMissing]),
            |stood| [Broken, RequiredMissing].contains(&stood.kind),
        ),
        // No finding of this kind is about a field or a link.
        (|params| params.with_kinds([UndeclaredTag]), |_| false),
        (
            |params| params.with_severity(Error),
            |stood| stood.severity == Error,
        ),
        (
            |params| params.with_severity(Severity::Warning),
            |stood| stood.severity == Severity::Warning,
        ),
        (
            |params| params.with_rule("open"),
            |stood| stood.rules.contains(&"open"),
        ),
        (
            |params| {
                params
                    .with_rule("open")
                    .with_predicates([Predicate::missing("status")])
            },
            |stood| stood.rules.contains(&"open") && stood.path == "c.md",
        ),
        (
            |params| params.with_predicates([Predicate::equal_to("status", "open")]),
            |stood| stood.path == "a.md",
        ),
        (
            |params| params.with_predicates([Predicate::missing("owner")]),
            |stood| ["a.md", "b.md"].contains(&stood.path),
        ),
        (
            |params| params.with_predicates([Predicate::not_equal_to("status", "open")]),
            |stood| ["b.md", "c.md"].contains(&stood.path),
        ),
        (
            |params| params.with_predicates([Predicate::path("c*")]),
            |stood| stood.path == "c.md",
        ),
        (
            |params| {
                params
                    .with_severity(Error)
                    .with_predicates([Predicate::matches("body"), Predicate::path("*.md")])
            },
            |stood| stood.severity == Error && stood.path != "none.md",
        ),
        (
            |params| params.with_predicates([Predicate::equal_to("status", "nonesuch")]),
            |_| false,
        ),
    ];
    for (params, subject) in &subjects {
        for (narrow, admits) in &narrowed {
            assert_selects(
                &held,
                &narrow(params.clone()),
                &expected(|stood| subject(stood) && admits(stood)),
            );
        }
    }
    // Each answer above ran with those of every other selection retained, and
    // stands when asked again.
    for (params, subject) in &subjects {
        assert_selects(&held, params, &expected(subject));
    }
}

/// **A verdict beside a document part never takes an error about another
/// field for one it selects**: past the prefix it tries first, the documents
/// matched decide, and an error about what is asked is found there.
#[test]
fn a_verdict_past_its_prefix_judges_what_the_finding_is_about() {
    let mut held = standing("subject-verdict-prefix");
    for at in 0..40 {
        held.stand(&judged(
            RequiredMissing,
            Error,
            "a.md",
            Some("status"),
            &["tasks"],
            Some(&format!("{at}")),
        ));
    }
    let open = || validating().with_predicates([Predicate::equal_to("status", "open")]);
    for (params, errors) in [
        (open().with_fields(["owner"]), true),
        (open().with_fields(["Owner"]), false),
        (open().with_fields(["owner"]).with_rule("tasks"), true),
        (open().with_fields(["Owner"]).with_rule("tasks"), false),
        (open().with_targets(["gone#Part"]), false),
        (open().with_targets(["gone"]), true),
    ] {
        assert_eq!(held.validate(&params).has_errors, errors, "{params:?}");
    }
}

/// **A drain by field or target judges its verdict once**: the walk that
/// proves no selected error stands reads every error of the kinds it can
/// match, so a page repeating it would make a drain quadratic. Two requests
/// that differ only in a field or a target are each judged.
#[test]
fn a_drain_by_what_a_finding_is_about_judges_its_verdict_once() {
    let held = standing("subject-verdict-once");
    let verdicts = |params: &ValidateParams| {
        held.plans(params)
            .iter()
            .filter(|plan| plan.statement == ReadStatement::Validate(ValidateStatement::Verdict))
            .count()
    };
    for (params, other) in [
        (
            validating().with_fields(["owner", "Owner"]),
            validating().with_fields(["owner", "status"]),
        ),
        (
            validating().with_targets(["gone"]),
            validating().with_targets(["gone#Part"]),
        ),
    ] {
        let (_, next) = held.page(&params.clone().with_limit(1));
        let next: Cursor = next.expect("more than one finding is selected");
        assert_eq!(verdicts(&params.clone().with_limit(1).with_after(next)), 0);
        assert_eq!(verdicts(&other), 1, "{other:?}");
    }
}

/// **A cursor names a place among the findings, whatever selects them**: a
/// page continued under other fields or targets reads its own selection from
/// that place on, as one continued under other kinds does.
#[test]
fn a_cursor_continues_under_another_selection_from_its_place() {
    let held = standing("subject-cursor");
    let (first, next) = held.page(
        &validating()
            .with_fields(["owner"])
            .with_kinds([RequiredMissing])
            .with_limit(1),
    );
    assert_eq!(first[0].path.as_str(), "a.md");
    let next = next.expect("another owner stands");
    let rest = |params: ValidateParams| shown(&held.rows(&params.with_after(next.clone())));
    let of_kind = rest(validating().with_kinds([RequiredMissing]));
    let of_fields = rest(
        validating()
            .with_kinds([RequiredMissing])
            .with_fields(["status", "Owner", "owner"]),
    );
    assert_eq!(of_fields, of_kind);
    assert_eq!(
        of_fields
            .iter()
            .map(|(_, path, field, _)| (path.as_str(), field.as_str()))
            .collect::<Vec<_>>(),
        [("a.md", "status"), ("b.md", "Owner"), ("none.md", "owner")]
    );
    // Every link finding stands in a kind after the cursor's, and the
    // document's finding before it is about no link.
    let of_link = rest(validating().with_targets(["gone#Part"]));
    assert_eq!(
        of_link,
        [("link/broken", "a.md".into(), "gone#Part".into(), None)]
    );
}

/// **A field outside the field universe and a text naming no link are refused
/// by every read**, the field with the known ones near it, and whatever else
/// the request asks. One the schema names or a document carries is known.
#[test]
fn an_unknown_field_and_an_unreadable_target_are_refused() {
    let held = standing("subject-refused");
    let refused = |params: &ValidateParams| {
        let snapshot = held.snapshot();
        let page = snapshot
            .validate(params, &declared())
            .expect_err("a page is refused");
        for other in [
            snapshot
                .validate(&params.clone().summarized(), &declared())
                .expect_err("a summary is refused"),
            snapshot
                .repair_batch(&(&selecting(params)).into(), &declared())
                .expect_err("a repair is refused"),
        ] {
            assert_eq!(other, page, "{params:?}");
        }
        page
    };
    let unknown = |field: &str, near: &[&str]| PageRefusal::UnknownField {
        field: field.to_string(),
        did_you_mean: near.iter().map(|near| near.to_string()).collect(),
    };
    assert_eq!(
        refused(&validating().with_fields(["owner", "stauts"])),
        unknown("stauts", &["status"])
    );
    assert_eq!(
        refused(&validating().with_fields(["zzz"])),
        unknown("zzz", &[])
    );
    // A kind it could never match does not hide the misspelling.
    assert_eq!(
        refused(
            &validating()
                .with_fields(["stauts"])
                .with_kinds([UndeclaredTag])
        ),
        unknown("stauts", &["status"])
    );
    for text in ["", "[[gone", "gone]]", "[[]]", "[[a]] [[b]]", "![[gone]]"] {
        assert_eq!(
            refused(&validating().with_targets(["gone", text])),
            PageRefusal::UnreadableTarget {
                target: text.to_string()
            }
        );
    }
    // A declaration handed no link reading refuses rather than guesses.
    let unread = norn_store::ContentModel::under(super::VALIDATE_SCHEMA);
    assert!(matches!(
        held.snapshot()
            .validate(&validating().with_targets(["gone"]), &unread),
        Err(PageRefusal::UnreadableTarget { .. })
    ));
}

/// **A document filter most notes pass adds little to a finding filter few
/// findings pass**: each read costs a small multiple of the same read without
/// the document filter. A seek per document and kind, of which there are
/// eight here, costs about eleven times it. A document filter few notes pass
/// costs the notes it keeps, whatever the vault holds.
#[test]
fn a_broad_document_filter_adds_little_to_a_narrow_finding_filter() {
    let bulk = |label: &str, notes: usize| {
        let mut held = Validating::with_bulk(label, notes);
        super::record_findings(
            &mut held.store.begin_request(),
            (0..notes)
                .flat_map(|at| {
                    let path = format!("bulk/{at:04}.md");
                    let field = if at % 97 == 3 { "owner" } else { "status" };
                    [
                        judged(RequiredMissing, Error, &path, Some(field), &["bulk"], None),
                        judged(NotOneOf, Warning, &path, Some("status"), &["bulk"], None),
                    ]
                })
                .chain([judged(
                    RequiredMissing,
                    Error,
                    "a.md",
                    Some("owner"),
                    &["bulk"],
                    None,
                )]),
        );
        held
    };
    let (mut small, mut large) = (bulk("subject-drive-small", 300), bulk("subject-drive", 900));
    let steps = |held: &Validating, params: &ValidateParams| {
        let page = held.validate(params).work;
        let summary = held.validate(&params.clone().summarized()).work;
        let batch = held.batch(&selecting(params)).work;
        assert!(page.rows_read > 0, "{params:?} selects nothing");
        [page.vm_steps, summary.vm_steps, batch.vm_steps]
    };
    // Nothing names `owner` but the findings, so one note carries it.
    let owned = |held: &mut Validating| {
        let declared = declared();
        write_documents(
            &mut held.store.begin_request(),
            &[document("zz.md", "hash-zz", "a body\n")
                .with_frontmatter(Some(map(vec![("owner", string("kim"))])), &declared)],
        );
    };
    owned(&mut small);
    owned(&mut large);
    let asked = || validating().with_fields(["owner"]);
    let alone = steps(&large, &asked());
    for broad in [
        Predicate::equal_to("status", "filed"),
        Predicate::has("status"),
        Predicate::path("bulk/**"),
    ] {
        let beside = steps(&large, &asked().with_predicates([broad.clone()]));
        for (beside, alone) in beside.into_iter().zip(alone) {
            assert!(
                beside <= alone * 4,
                "{broad:?} took {beside} steps beside {alone} without it"
            );
        }
    }
    // `a.md` and `notes/c.md` alone are open, whatever stands in `bulk/`.
    let few = || asked().with_predicates([Predicate::equal_to("status", "open")]);
    assert_eq!(steps(&small, &few()), steps(&large, &few()));
}

/// **A page of a rare severity costs what the findings at it do**, whatever a
/// document filter beside it keeps. Few notes hold a finding at the severity
/// asked for and every note one at the other, so a page the filter drove from
/// its source would seek every kind at each note it keeps. Held for either
/// severity, on a page and a repair batch, at two vault sizes, and with the
/// answers the unfiltered selection gives.
#[test]
fn a_rare_severity_beside_a_broad_part_costs_what_it_does_alone() {
    let vault = |label: &str, notes: usize, rare: Severity| {
        let common = if rare == Error { Warning } else { Error };
        let mut held = Validating::new(label);
        let declared = declared();
        let at = |note: usize| format!("bulk/{note:04}.md");
        let documents: Vec<_> = (0..notes)
            .map(|note| {
                document(&at(note), &format!("hash-rare-{note}"), "a body\n").with_frontmatter(
                    Some(map(vec![
                        ("status", string("filed")),
                        ("half", string(if note % 2 == 0 { "even" } else { "odd" })),
                    ])),
                    &declared,
                )
            })
            .collect();
        let mut request = held.store.begin_request();
        write_documents(&mut request, &documents);
        super::record_findings(
            &mut request,
            (0..notes).flat_map(|note| {
                let filed = |severity| {
                    judged(
                        RequiredMissing,
                        severity,
                        &at(note),
                        Some("owner"),
                        &["bulk"],
                        None,
                    )
                };
                // The last three odd notes, so a source reads the vault first.
                let few = note % 2 == 1 && note + 6 > notes;
                [Some(filed(common)), few.then(|| filed(rare))]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
            }),
        );
        drop(request);
        held
    };
    for rare in [Error, Warning] {
        let (small, large) = (
            vault(&format!("rare-{rare}-small"), 200, rare),
            vault(&format!("rare-{rare}-large"), 800, rare),
        );
        // A small page, whose budget is far fewer notes than either vault holds.
        let asked = || {
            validating()
                .with_severity(rare)
                .with_limit(5)
                .with_predicates([Predicate::path("bulk/**")])
        };
        let steps = |held: &Validating, params: &ValidateParams| {
            let page = held.validate(params);
            // A first batch also tallies the whole selection, which costs what
            // the part matched. A continuation reads its findings alone.
            let batches = selecting(params).with_limit(1);
            let first = held.batch(&batches);
            let continued = first.next.map_or(0, |after| {
                held.batch(&batches.with_after(after)).work.vm_steps
            });
            [page.work.vm_steps, continued]
        };
        let alone = steps(&large, &asked());
        for (part, kept) in [
            (Predicate::equal_to("status", "filed"), 3),
            (Predicate::has("status"), 3),
            (Predicate::equal_to("half", "odd"), 3),
            // Half the notes, and none of them holds the severity.
            (Predicate::equal_to("half", "even"), 0),
        ] {
            let beside = asked().with_predicates([Predicate::path("bulk/**"), part.clone()]);
            let rows = page_rows(&large.validate(&beside));
            assert_eq!(rows.len(), kept, "{part:?} at {rare}");
            assert!(rows.iter().all(|row| row.severity == rare), "{rows:?}");
            let (at_small, at_large) = (steps(&small, &beside), steps(&large, &beside));
            for ((at_small, at_large), alone) in at_small.into_iter().zip(at_large).zip(alone) {
                assert!(
                    at_large <= alone * 6 && at_large <= at_small * 2,
                    "{part:?} at {rare}: {at_large} steps, {at_small} in a quarter of the \
                     vault, {alone} without it"
                );
            }
        }
    }
}

/// The rows of a page.
fn page_rows(answered: &norn_store::Validated) -> Vec<norn_wire::FindingRow> {
    match &answered.answer {
        Validation::Findings { rows, .. } => rows.clone(),
        Validation::Summary { .. } => panic!("a page answers rows"),
    }
}
