//! **A field declared `link`, end to end**: a real vault, a real attachment,
//! and the findings and reads the host answers over documents holding link
//! values.

use std::path::Path;

use norn_host::{PendingApply, ReloadRefusal};
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::{
    ApplyMode, ApplyReport, AuthoredValue, DescribeParams, ErrorEnvelope, Facet, FacetKind,
    FieldChange, FieldShape, FieldType, FindParams, FindReport, FindingKind, Predicate, ReasonCode,
    RepairParams, ResolvedPlan, SetParams, Severity, ValidateParams, ValidateReport, VaultAddress,
    VaultName, WriteTarget,
};

use crate::attach;

const SCHEMA: &str = "\
version: 1
fields:
  project: { type: link, shape: single }
  related: { type: link, shape: list }
  area: { type: link }
";

const DOCUMENTS: &[(&str, &str)] = &[
    (
        "zz-link-target.md",
        "---\ntitle: target\n---\n# Plan\n\nbody\n",
    ),
    (
        "zz-links/ok.md",
        "---\nproject: \"[[zz-link-target#Plan]]\"\n---\nbody\n",
    ),
    (
        "zz-links/missing.md",
        "---\nproject: \"[[zz-nowhere]]\"\n---\nbody\n",
    ),
    (
        "zz-links/anchorless.md",
        "---\nproject: \"[[zz-link-target#No Such Heading]]\"\n---\nbody\n",
    ),
    ("zz-links/bare.md", "---\nproject: alpha\n---\nbody\n"),
    (
        "zz-links/unquoted.md",
        "---\nproject: [[zz-link-target]]\n---\nbody\n",
    ),
    (
        "zz-links/listed.md",
        "---\nrelated:\n  - \"[[zz-link-target]]\"\n  - plain\n---\nbody\n",
    ),
    (
        "zz-links/plain.md",
        "---\nproject: \"[[zz-link-target]]\"\n---\nbody\n",
    ),
    (
        "zz-links/aliased.md",
        "---\nproject: \"[[zz-link-target|The Target]]\"\n---\nbody\n",
    ),
    (
        "zz-links/vault-scheme.md",
        "[[vault://zz-link-target]]\n\n[[vault://zz-link-target#No Such Heading]]\n\n\
         [[vault://zz-nowhere]]\n\n[[/zz-link-target]]\n",
    ),
    (
        "zz-links/elsewhere.md",
        "---\nproject: \"[[zz-link-target#Plan|Plan]]\"\n---\nbody\n",
    ),
];

fn a_link_vault(label: &str) -> (Sandbox, attach::Vault, attach::ServingHost) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), "tiny").unmeasured();
    std::fs::write(vault.path().join(".norn/schema.yaml"), SCHEMA).expect("write the link schema");
    for (path, text) in DOCUMENTS {
        let at = vault.path().join(path);
        std::fs::create_dir_all(at.parent().expect("a document's folder"))
            .expect("create the document's folder");
        std::fs::write(at, text).expect("write the document");
    }
    let host = vault.host();
    (sandbox, vault, host)
}

fn address(name: &VaultName) -> VaultAddress {
    VaultAddress::name(name.clone())
}

fn findings(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    kinds: &[FindingKind],
) -> Vec<(FindingKind, String, Option<String>)> {
    let answered = host
        .validate(
            &ValidateParams::new(address(vault.name()))
                .with_kinds(kinds.iter().copied())
                .with_limit(1000),
        )
        .expect("an attached vault answers a validate");
    let ValidateReport::Findings { page, .. } = &answered.answer.report else {
        panic!("a validate answered {:?}", answered.answer.report);
    };
    let mut rows: Vec<_> = page
        .rows
        .iter()
        .filter(|row| row.path.as_str().starts_with("zz-links/"))
        .map(|row| {
            (
                row.kind,
                row.path.as_str().to_string(),
                row.value.as_ref().map(|value| value.text().to_string()),
            )
        })
        .collect();
    rows.sort_by(|left, right| {
        (left.0.as_str(), &left.1, &left.2).cmp(&(right.0.as_str(), &right.1, &right.2))
    });
    rows
}

fn paths_of(page: &FindReport) -> Vec<String> {
    page.page
        .rows
        .iter()
        .map(|row| row.path.as_str().to_string())
        .collect()
}

/// `describe` reports declared link fields with their shapes; valid links draw no
/// findings, while dangling links and missing headings file link-health findings
/// rather than type mismatches.
#[test]
fn describe_and_link_health_findings_for_link_fields() {
    let (_sandbox, vault, host) = a_link_vault("host-link-describe-and-health");
    let _lease = attach::attach_and_wait(&host, vault.name());

    let described = host
        .describe(
            &DescribeParams::new(address(vault.name())).with_facets([FacetKind::DeclaredField]),
        )
        .expect("an attached vault answers a describe");
    assert_eq!(
        described.answer.report.rows,
        vec![
            Facet::declared_field("area", FieldType::Link, None),
            Facet::declared_field("project", FieldType::Link, Some(FieldShape::Single)),
            Facet::declared_field("related", FieldType::Link, Some(FieldShape::List)),
        ]
    );

    let seen = findings(
        &host,
        &vault,
        &[
            FindingKind::TypeMismatch,
            FindingKind::Broken,
            FindingKind::Ambiguous,
            FindingKind::MissingHeading,
        ],
    );
    let kinds_for = |target: &str| -> Vec<FindingKind> {
        seen.iter()
            .filter(|(_, path, _)| path == target)
            .map(|(kind, _, _)| *kind)
            .collect()
    };
    assert_eq!(kinds_for("zz-links/missing.md"), [FindingKind::Broken]);
    assert_eq!(
        kinds_for("zz-links/anchorless.md"),
        [FindingKind::MissingHeading]
    );
    for clean in ["zz-links/ok.md", "zz-links/plain.md", "zz-links/aliased.md"] {
        assert!(kinds_for(clean).is_empty(), "`{clean}` drew {seen:?}");
    }
}

/// Bare strings draw `TypeMismatch` (no link-health finding), unquoted wikilinks
/// draw `ShapeMismatch` under `single`, and list-of-links fields judge elements
/// individually.
#[test]
fn non_link_values_unquoted_wikilinks_and_list_elements() {
    let (_sandbox, vault, host) = a_link_vault("host-link-field-types");
    let _lease = attach::attach_and_wait(&host, vault.name());

    let seen = findings(
        &host,
        &vault,
        &[
            FindingKind::TypeMismatch,
            FindingKind::ShapeMismatch,
            FindingKind::Broken,
            FindingKind::Ambiguous,
            FindingKind::MissingHeading,
        ],
    );
    let for_path = |target: &str| -> Vec<(FindingKind, String, Option<String>)> {
        seen.iter()
            .filter(|(_, path, _)| path == target)
            .cloned()
            .collect()
    };
    assert_eq!(
        for_path("zz-links/bare.md"),
        [(
            FindingKind::TypeMismatch,
            "zz-links/bare.md".to_string(),
            Some("alpha".to_string())
        )]
    );
    assert_eq!(
        for_path("zz-links/unquoted.md")
            .into_iter()
            .map(|(k, _, _)| k)
            .collect::<Vec<_>>(),
        [FindingKind::ShapeMismatch]
    );
    assert_eq!(
        for_path("zz-links/listed.md"),
        [(
            FindingKind::TypeMismatch,
            "zz-links/listed.md".to_string(),
            Some("plain".to_string())
        )]
    );
}

/// A `vault://` link that names one document is a warning saying Obsidian
/// cannot open it, while rooted `/` draws nothing, missing heading draws
/// `MissingHeading`, and dangling draws `Broken`.
#[test]
fn a_vault_scheme_link_to_one_document_is_a_warning_naming_it() {
    let (_sandbox, vault, host) = a_link_vault("host-link-vault-scheme");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let answered = host
        .validate(
            &ValidateParams::new(address(vault.name()))
                .with_kinds([
                    FindingKind::VaultScheme,
                    FindingKind::MissingHeading,
                    FindingKind::Broken,
                ])
                .with_limit(1000),
        )
        .expect("an attached vault answers a validate");
    let ValidateReport::Findings { page, .. } = &answered.answer.report else {
        panic!("a validate answered {:?}", answered.answer.report);
    };
    let mut seen: Vec<_> = page
        .rows
        .iter()
        .filter(|row| row.path.as_str() == "zz-links/vault-scheme.md")
        .map(|row| {
            (
                row.kind,
                row.severity,
                row.target.clone().expect("a link finding names its link"),
                row.head
                    .candidates()
                    .iter()
                    .map(|candidate| candidate.path.as_str().to_string())
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    seen.sort_by(|left, right| left.2.cmp(&right.2));
    assert_eq!(
        seen,
        [
            (
                FindingKind::VaultScheme,
                Severity::Warning,
                "vault://zz-link-target".to_string(),
                vec!["zz-link-target.md".to_string()]
            ),
            (
                FindingKind::MissingHeading,
                Severity::Warning,
                "vault://zz-link-target#No Such Heading".to_string(),
                vec!["zz-link-target.md".to_string()]
            ),
            (
                FindingKind::Broken,
                Severity::Warning,
                "vault://zz-nowhere".to_string(),
                Vec::new()
            ),
        ]
    );
}

#[test]
fn a_find_equality_on_a_link_field_compares_by_the_link_key() {
    let (_sandbox, vault, host) = a_link_vault("host-link-find");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let found = |part: Predicate| {
        paths_of(
            &host
                .find(&FindParams::new(address(vault.name())).with_predicates([part]))
                .expect("a find over a link field answers")
                .answer
                .report,
        )
    };
    assert_eq!(
        found(Predicate::equal_to(
            "project",
            "[[zz-link-target|Anything]]"
        )),
        ["zz-links/aliased.md", "zz-links/plain.md"]
    );
    assert_eq!(
        found(Predicate::in_any(
            "project",
            [
                "[[zz-link-target#Plan]]".to_string(),
                "[[zz-nowhere]]".to_string()
            ]
        )),
        [
            "zz-links/elsewhere.md",
            "zz-links/missing.md",
            "zz-links/ok.md"
        ]
    );
}

/// `project` and `related` declared link fields beside a text field, and a
/// rule whose finding a repair can fill.
const COMPARING: &str = "\
version: 1
fields:
  project: { type: link, shape: single }
  related: { type: link, shape: list }
  label: { type: text }
rules:
  tasks:
    match: { frontmatter: { type: task } }
    required:
      status: { default: todo }
";

/// The same vault with `project` and `related` declared text.
const AS_TEXT: &str = "\
version: 1
fields:
  project: { type: text }
  related: { type: text }
  label: { type: text }
";

/// Notes whose links spell one target several ways. `projects/beta.md` is the
/// one note `beta` and `projects/beta` both name.
const SPELLED: &[(&str, &str)] = &[
    ("projects/beta.md", "# H\n"),
    (
        "zz-bare/a.md",
        "---\ntype: task\nproject: \"[[beta]]\"\nrelated: [\"[[beta]]\", \"[[gamma]]\"]\n\
         label: beta\n---\n",
    ),
    (
        "zz-bare/b.md",
        "---\ntype: task\nproject: \"[[beta|B]]\"\nrelated: [\"[[projects/beta]]\"]\n\
         label: \"[[beta]]\"\n---\n",
    ),
    (
        "zz-bare/c.md",
        "---\ntype: task\nproject: \"[[projects/beta]]\"\n---\n",
    ),
    (
        "zz-bare/d.md",
        "---\ntype: task\nproject: \"[[beta#H]]\"\n---\n",
    ),
];

fn a_spelled_vault(label: &str) -> (Sandbox, attach::Vault, attach::ServingHost) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), "tiny").unmeasured();
    std::fs::write(vault.path().join(".norn/schema.yaml"), COMPARING).expect("write the schema");
    for (path, text) in SPELLED {
        let at = vault.path().join(path);
        std::fs::create_dir_all(at.parent().expect("a document's folder"))
            .expect("create the document's folder");
        std::fs::write(at, text).expect("write the document");
    }
    let host = vault.host();
    (sandbox, vault, host)
}

/// The notes beneath `zz-bare/` that `part` selects, by their file stem.
fn selected(host: &attach::ServingHost, vault: &attach::Vault, part: Predicate) -> Vec<String> {
    let answered = host
        .find(
            &FindParams::new(address(vault.name()))
                .with_predicates([Predicate::path("zz-bare/*"), part]),
        )
        .expect("an attached vault answers a find");
    paths_of(&answered.answer.report)
        .iter()
        .map(|path| {
            path.trim_start_matches("zz-bare/")
                .trim_end_matches(".md")
                .to_string()
        })
        .collect()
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
fn a_bare_filter_value_on_a_link_field_selects_what_the_bracketed_one_does() {
    let (_sandbox, vault, host) = a_spelled_vault("host-link-bare");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let found = |part| selected(&host, &vault, part);
    for (key, bare, written, equal) in [
        ("project", "beta", "[[beta]]", &["a", "b"][..]),
        ("project", "beta|x", "[[beta]]", &["a", "b"]),
        ("project", "beta#H", "[[beta#H]]", &["d"]),
        ("project", "projects/beta", "[[projects/beta]]", &["c"]),
        ("related", "beta", "[[beta]]", &["a"]),
        ("related", "projects/beta", "[[projects/beta]]", &["b"]),
    ] {
        for (part, same) in comparing(key, bare)
            .into_iter()
            .zip(comparing(key, written))
        {
            assert_eq!(found(part.clone()), found(same), "{part:?}");
        }
        assert_eq!(found(Predicate::equal_to(key, bare)), equal, "{key} {bare}");
    }
    assert_eq!(
        found(Predicate::not_equal_to("project", "beta")),
        ["c", "d"]
    );
    assert_eq!(
        found(Predicate::in_any(
            "project",
            ["beta".to_string(), "projects/beta".to_string()]
        )),
        ["a", "b", "c"]
    );
}

#[test]
fn a_text_field_keeps_a_bare_filter_value_literal() {
    let (_sandbox, vault, host) = a_spelled_vault("host-link-literal");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let found = |part| selected(&host, &vault, part);
    assert_eq!(found(Predicate::equal_to("label", "beta")), ["a"]);
    assert_eq!(found(Predicate::equal_to("label", "[[beta]]")), ["b"]);
}

#[test]
fn a_filter_value_that_names_no_link_is_refused() {
    let (_sandbox, vault, host) = a_spelled_vault("host-link-malformed");
    let _lease = attach::attach_and_wait(&host, vault.name());
    for malformed in ["", "[[beta", "beta]]", "[[]]"] {
        for part in comparing("project", malformed) {
            let refused = host
                .find(&FindParams::new(address(vault.name())).with_predicates([part.clone()]))
                .expect_err("a value that names no link");
            assert_eq!(
                refused.code(),
                &ReasonCode::VaultUnreadableBound,
                "{part:?}"
            );
        }
    }
}

/// Rewrite the vault's schema to `schema` and wait for the host to reload it.
fn reloaded_under(host: &attach::ServingHost, vault: &attach::Vault, schema: &str) {
    std::fs::write(vault.path().join(".norn/schema.yaml"), schema).expect("rewrite the schema");
    wait_until(
        "the reload to activate the rewritten schema",
        attach::reload_budget(attach::READY_LIMIT),
        || match host.reload(vault.name()) {
            Ok(_) => Observed::Met(()),
            Err(ReloadRefusal::Unavailable(standing)) => {
                Observed::pending(format!("the entry stands at {standing:?}"))
            }
            Err(refused) => panic!("the reload was refused: {refused:?}"),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
}

#[test]
fn a_filter_value_is_compared_as_the_reloaded_schema_declares_the_field() {
    let (_sandbox, vault, host) = a_spelled_vault("host-link-reload");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let found = |value| selected(&host, &vault, Predicate::equal_to("project", value));
    assert_eq!(found("beta"), ["a", "b"]);

    reloaded_under(&host, &vault, AS_TEXT);
    assert!(found("beta").is_empty());
    assert_eq!(found("[[beta]]"), ["a"]);

    reloaded_under(&host, &vault, COMPARING);
    assert_eq!(found("beta"), ["a", "b"]);
    assert_eq!(found("[[beta]]"), ["a", "b"]);
}

/// **A partial match reads a link's target and fragment, and follows the
/// reloaded schema.** Declared a link, `project` is matched without its brackets
/// and display text, and a bracketed or half-written text is refused; declared
/// text, it is matched as the note writes it.
#[test]
fn a_partial_match_reads_a_link_field_as_the_reloaded_schema_declares_it() {
    let (_sandbox, vault, host) = a_spelled_vault("host-link-partial");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let found = |part| selected(&host, &vault, part);
    let as_a_link = || {
        assert_eq!(
            found(Predicate::starts_with("project", "be")),
            ["a", "b", "d"]
        );
        assert_eq!(
            found(Predicate::ends_with("project", "beta")),
            ["a", "b", "c"]
        );
        assert_eq!(found(Predicate::ends_with("project", "#H")), ["d"]);
        assert_eq!(found(Predicate::contains("project", "s/b")), ["c"]);
    };
    let refused = |part: Predicate| {
        host.find(&FindParams::new(address(vault.name())).with_predicates([part.clone()]))
            .expect_err("a text no link's target holds")
            .code()
            .clone()
    };

    as_a_link();
    for text in ["[[be", "beta]]", "[[beta]]", "beta|B"] {
        for part in [
            Predicate::starts_with("project", text),
            Predicate::ends_with("project", text),
            Predicate::contains("project", text),
        ] {
            assert_eq!(refused(part), ReasonCode::VaultUnreadableBound, "{text}");
        }
    }
    // Any item of a list, and a field declared text beside it.
    assert_eq!(found(Predicate::starts_with("related", "gam")), ["a"]);
    assert_eq!(found(Predicate::starts_with("label", "[[be")), ["b"]);
    assert_eq!(found(Predicate::starts_with("label", "be")), ["a"]);

    reloaded_under(&host, &vault, AS_TEXT);
    assert!(found(Predicate::starts_with("project", "be")).is_empty());
    assert_eq!(
        found(Predicate::starts_with("project", "[[be")),
        ["a", "b", "d"]
    );
    assert_eq!(found(Predicate::contains("project", "|B")), ["b"]);

    reloaded_under(&host, &vault, COMPARING);
    as_a_link();
}

/// The plan a filtered write previewed.
fn previewed(answered: Result<PendingApply, ErrorEnvelope>) -> ResolvedPlan {
    let report = answered
        .expect("a preview is answered")
        .wait()
        .expect("the verb previews")
        .report;
    match report {
        ApplyReport::Previewed { plan, .. } => plan,
        other => panic!("a preview answered {other:?}"),
    }
}

fn written(plan: &ResolvedPlan) -> Vec<String> {
    let mut paths: Vec<String> = plan
        .transitions
        .iter()
        .map(|transition| transition.path.to_string())
        .collect();
    paths.sort();
    paths
}

#[test]
fn a_filtered_write_previews_the_same_notes_for_either_spelling() {
    let (_sandbox, vault, host) = a_spelled_vault("host-link-writes");
    let _lease = attach::attach_and_wait(&host, vault.name());
    for value in ["beta", "[[beta]]"] {
        let set = previewed(host.set(SetParams::new(
            address(vault.name()),
            ApplyMode::Preview,
            WriteTarget::matching([Predicate::equal_to("project", value)]),
            vec![FieldChange::set("seen", AuthoredValue::string("yes"))],
        )));
        assert_eq!(written(&set), ["zz-bare/a.md", "zz-bare/b.md"], "{value}");
        let repair = previewed(
            host.repair(
                RepairParams::new(address(vault.name()), ApplyMode::Preview)
                    .with_predicates([Predicate::equal_to("project", value)]),
            ),
        );
        assert_eq!(
            written(&repair),
            ["zz-bare/a.md", "zz-bare/b.md"],
            "{value}"
        );
    }
}
