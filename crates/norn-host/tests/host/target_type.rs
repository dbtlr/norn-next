//! **A rule's `target_type` is judged on the note holding the link, and follows
//! the note the link reaches.** Every route that moves either one lands where a
//! build from zero lands: another program's edits, an accepted reload and
//! Norn's own writes, none of which it ever refuses.
//!
//! Each step states the findings it leaves standing, and each group of steps
//! then holds the store equal, field by field and finding by finding as sorted
//! sets, to a fresh derivation from zero at a machine directory of its own.

use std::path::Path;

use norn_host::ReloadRefusal;
use norn_testkit::equivalence::StoreProjection;
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::{
    ApplyMode, ApplyReport, AuthoredValue, DeleteParams, DocumentEdit, DocumentPath, EditParams,
    ErrorEnvelope, FieldChange, FindingRow, MoveParams, MoveSubject, NewParams, SetParams,
    TrustState, ValidateParams, ValidateReport, VaultAddress, WriteTarget,
};

use crate::attach;

const TASKS: &str = "version: 1
rules:
  task:
    match: { frontmatter: { type: task } }
    target_type: { project: project, parent: [phase, initiative] }
";

const FILES: &[(&str, &str)] = &[
    (
        "tasks/a.md",
        "---\ntype: task\nproject: \"[[alpha]]\"\nparent: [\"[[one]]\", \"see [[two|Two]]\"]\n---\n# A\n",
    ),
    (
        "tasks/b.md",
        "---\ntype: task\nproject: \"[[untyped#Gone]]\"\nrelated: \"[[two]]\"\n---\n# B [[two]]\n",
    ),
    (
        "tasks/c.md",
        "---\ntype: task\nproject: [\"[[pic.png]]\", \"[[nowhere]]\"]\n---\n# C\n",
    ),
    ("notes/alpha.md", "---\ntype: project\n---\n# Alpha\n"),
    ("one.md", "---\ntype: phase\n---\n# One\n"),
    ("two.md", "---\ntype: note\n---\n# Two\n"),
    ("untyped.md", "# Untyped\n"),
    ("pic.png", "not a note"),
];

/// A wrong target type as a case reads it: the holder, its field, the link as
/// written and the type found, `None` where the note has none.
type Wrong = (String, String, String, Option<String>);

fn wrong(path: &str, field: &str, link: &str, found: Option<&str>) -> Wrong {
    (
        path.into(),
        field.into(),
        link.into(),
        found.map(str::to_string),
    )
}

/// What [`FILES`] raise under [`TASKS`] beside whatever `alpha` does.
fn standing() -> Vec<Wrong> {
    vec![
        wrong("tasks/a.md", "parent", "two", Some("note")),
        wrong("tasks/b.md", "project", "untyped#Gone", None),
    ]
}

/// [`standing`], and `tasks/a.md` naming an `alpha` of the type `found`.
fn with_alpha(found: Option<&str>) -> Vec<Wrong> {
    let mut all = standing();
    all.push(wrong("tasks/a.md", "project", "alpha", found));
    all.sort();
    all
}

struct Case {
    sandbox: Sandbox,
    vault: attach::Vault,
}

impl Case {
    fn new(label: &str) -> Case {
        let sandbox =
            Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
        let root = sandbox.work_dir().join("attached");
        for (at, bytes) in FILES {
            write(&root.join("vault"), at, bytes);
        }
        write(&root.join("vault"), ".norn/schema.yaml", TASKS);
        let vault = attach::Vault::adopt(&root);
        Case { sandbox, vault }
    }

    fn write(&self, at: &str, bytes: &str) {
        write(self.vault.path(), at, bytes);
    }

    fn address(&self) -> VaultAddress {
        VaultAddress::name(self.vault.name().clone())
    }

    fn rows(&self, host: &attach::ServingHost) -> Vec<FindingRow> {
        let answered = host
            .validate(&ValidateParams::new(self.address()).with_limit(1000))
            .expect("a validate answers");
        let ValidateReport::Findings { page, .. } = answered.answer.report else {
            panic!("a validate answered a tally");
        };
        page.rows
    }

    fn wrongs(&self, host: &attach::ServingHost) -> Vec<Wrong> {
        let mut wrongs: Vec<Wrong> = self
            .rows(host)
            .into_iter()
            .filter_map(|row| {
                let about = row.target_type?;
                Some((
                    row.path.as_str().to_string(),
                    row.target.expect("a wrong target type names its field"),
                    about.link,
                    row.value.map(|value| value.text().to_string()),
                ))
            })
            .collect();
        wrongs.sort();
        wrongs
    }

    /// Wait until the watcher's changes leave exactly `expected` standing.
    fn settles_at(&self, host: &attach::ServingHost, step: &str, expected: &[Wrong]) {
        wait_until(step, attach::state_budget(attach::READY_LIMIT), || {
            if host.state(self.vault.name()) != Ok(TrustState::Ready) {
                return Observed::pending("the vault is not Ready");
            }
            let standing = self.wrongs(host);
            if standing == expected {
                Observed::Met(())
            } else {
                Observed::pending(format!("{standing:?} stands"))
            }
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    }

    fn reload(&self, host: &attach::ServingHost, schema: &str) {
        self.write(".norn/schema.yaml", schema);
        wait_until(
            "the reload to activate the schema",
            attach::reload_budget(attach::READY_LIMIT),
            || match host.reload(self.vault.name()) {
                Ok(_) => Observed::Met(()),
                Err(ReloadRefusal::Unavailable(standing)) => {
                    Observed::pending(format!("the entry stands at {standing:?}"))
                }
                Err(refused) => panic!("the reload was refused: {refused:?}"),
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
    }

    fn equals_a_rebuild(&self, machine: &str) {
        let second = self.vault.beside(&self.sandbox.work_dir().join(machine));
        {
            let host = second.host();
            drop(attach::attach_and_wait(&host, second.name()));
        }
        StoreProjection::read(&mut self.vault.store())
            .expect("projecting the served store")
            .assert_equivalent(
                &StoreProjection::read(&mut second.store()).expect("projecting the rebuild"),
                machine,
            );
    }
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: the case's own tree.
fn write(root: &Path, at: &str, bytes: &str) {
    let path = root.join(at);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("make the folder");
    std::fs::write(path, bytes).expect("write a file");
}

fn at(path: &str) -> DocumentPath {
    DocumentPath::new(path).expect("a document path")
}

fn applied(answered: Result<norn_host::PendingApply, ErrorEnvelope>, step: &str) {
    let report = answered
        .unwrap_or_else(|refused| panic!("{step} was refused: {refused:?}"))
        .wait()
        .unwrap_or_else(|refused| panic!("{step} was refused: {refused:?}"))
        .report;
    assert!(
        matches!(report, ApplyReport::Applied { .. }),
        "{step}: {report:?}"
    );
}

/// **Another program's edits.** The note reached changes its type, loses it,
/// stops reading, goes, comes back and is joined by a namesake, and the note
/// holding the link leaves the rule and returns: the finding stands on the
/// holder exactly while the link reaches one readable note of a wrong type.
/// The missing heading `tasks/b.md` names keeps its own finding throughout.
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: another program's edits.
fn outside_edits_of_either_note_equal_a_build_from_zero() {
    let case = Case::new("target-type-outside");
    {
        let host = case.vault.host();
        let _lease = attach::attach_and_wait(&host, case.vault.name());
        assert_eq!(case.wrongs(&host), standing());
        for (step, alpha, expected) in [
            (
                "another case is another type",
                Some("---\ntype: Project\n---\n# Alpha\n"),
                with_alpha(Some("Project")),
            ),
            (
                "a null type is none",
                Some("---\ntype:\n---\n# Alpha\n"),
                with_alpha(None),
            ),
            (
                "an unread block leaves the type unknown",
                Some("---\ntype: note\n# Alpha\n"),
                standing(),
            ),
            (
                "a listed type is no type's name",
                Some("---\ntype: [project]\n---\n# Alpha\n"),
                with_alpha(Some(r#"["project"]"#)),
            ),
            ("a broken link reaches no note", None, standing()),
            (
                "a created note is judged",
                Some("# Alpha\n"),
                with_alpha(None),
            ),
            (
                "the right type clears it",
                Some("---\ntype: project\n---\n# Alpha\n"),
                standing(),
            ),
        ] {
            match alpha {
                Some(bytes) => case.write("notes/alpha.md", bytes),
                None => std::fs::remove_file(case.vault.path().join("notes/alpha.md")).unwrap(),
            }
            case.settles_at(&host, step, &expected);
        }
        let missing: Vec<_> = case
            .rows(&host)
            .into_iter()
            .filter(|row| row.path == at("tasks/b.md"))
            .map(|row| row.kind.as_str().to_string())
            .collect();
        assert_eq!(missing, ["field/wrong-target-type", "link/missing-heading"]);
    }
    case.equals_a_rebuild("retyped");
    {
        let host = case.vault.host();
        let _lease = attach::attach_and_wait(&host, case.vault.name());
        case.write("notes/alpha.md", "---\ntype: note\n---\n# Alpha\n");
        case.settles_at(&host, "a wrong type", &with_alpha(Some("note")));
        case.write("other/alpha.md", "---\ntype: note\n---\n# Alpha\n");
        case.settles_at(&host, "an ambiguous link reaches no one note", &standing());
        std::fs::remove_file(case.vault.path().join("notes/alpha.md")).unwrap();
        case.settles_at(&host, "the namesake alone", &with_alpha(Some("note")));
        case.write(
            "tasks/a.md",
            "---\ntype: chore\nproject: \"[[alpha]]\"\n---\n# A\n",
        );
        case.settles_at(&host, "a holder no rule selects", &standing()[1..]);
    }
    case.equals_a_rebuild("resolved-elsewhere");
}

/// **An accepted reload.** Adding, changing and removing the constraint,
/// another severity, another selector, a second rule narrowing the first, an
/// exemption at either end and an exclusion each leave what a build from zero
/// under that schema leaves.
#[test]
fn a_reload_of_the_constraint_equals_a_build_from_zero() {
    let case = Case::new("target-type-reload");
    let b = standing().remove(1);
    let exempting = |place: &str| format!("{TASKS}paths: {{ validation_exempt: [\"{place}\"] }}\n");
    for (machine, schema, severity, expected) in [
        ("removed", "version: 1\n".to_string(), "warning", vec![]),
        ("added", TASKS.to_string(), "warning", standing()),
        (
            "changed",
            TASKS.replace("project: project", "project: programme"),
            "warning",
            with_alpha(Some("project")),
        ),
        (
            "severity",
            TASKS.replace("    match", "    severity: error\n    match"),
            "error",
            standing(),
        ),
        (
            "selector",
            TASKS.replace(
                "{ frontmatter: { type: task } }",
                "{ path: \"tasks/b.md\" }",
            ),
            "warning",
            vec![b.clone()],
        ),
        (
            "narrowed",
            format!(
                "{TASKS}  every:\n    match: {{ path: \"tasks/a.md\" }}\n    target_type: {{ project: [programme, plan] }}\n"
            ),
            "warning",
            with_alpha(Some("project")),
        ),
        (
            "exempt-holder",
            exempting("tasks/a.md"),
            "warning",
            vec![b.clone()],
        ),
        (
            "exempt-note",
            exempting("two.md"),
            "warning",
            vec![b.clone()],
        ),
        (
            "excluded-note",
            format!("{TASKS}paths: {{ exclude: [\"two.md\"] }}\n"),
            "warning",
            vec![b],
        ),
        ("restored", TASKS.to_string(), "warning", standing()),
    ] {
        {
            let host = case.vault.host();
            let _lease = attach::attach_and_wait(&host, case.vault.name());
            case.reload(&host, &schema);
            case.settles_at(&host, machine, &expected);
            for row in case.rows(&host) {
                if row.target_type.is_some() {
                    assert_eq!(row.severity.as_str(), severity, "{machine}");
                }
            }
        }
        case.equals_a_rebuild(machine);
    }
}

/// **Norn's own writes.** Each of these leaves a link reaching a note of a type
/// its rule does not allow, under a rule of severity `error`, and none is
/// refused: a set of the note reached, a set and an edit of the holder, a new
/// holder, a move that changes what a link reaches and a delete of the note
/// reached.
#[test]
fn a_write_that_breaks_the_constraint_lands_and_equals_a_build_from_zero() {
    let case = Case::new("target-type-writes");
    case.write(
        ".norn/schema.yaml",
        &TASKS.replace("    match", "    severity: error\n    match"),
    );
    case.write("shelf/beta.md", "---\ntype: phase\n---\n# Beta\n");
    {
        let host = case.vault.host();
        let _lease = attach::attach_and_wait(&host, case.vault.name());
        let apply = ApplyMode::Apply;
        let sets = |path: &str, field: &str, value: &str| {
            SetParams::new(
                case.address(),
                apply,
                WriteTarget::path(at(path)),
                vec![FieldChange::set(field, AuthoredValue::string(value))],
            )
        };
        applied(host.set(sets("notes/alpha.md", "type", "note")), "a retype");
        assert_eq!(case.wrongs(&host), with_alpha(Some("note")));
        applied(
            host.set(sets("notes/alpha.md", "type", "project")),
            "a retype back",
        );
        assert_eq!(case.wrongs(&host), standing());

        applied(
            host.set(sets("tasks/a.md", "project", "[[shelf/beta]]")),
            "a set of the link",
        );
        let mut beta = standing();
        beta.push(wrong("tasks/a.md", "project", "shelf/beta", Some("phase")));
        beta.sort();
        assert_eq!(case.wrongs(&host), beta);

        applied(
            host.edit(EditParams::new(
                case.address(),
                apply,
                at("tasks/a.md"),
                vec![DocumentEdit::replace_body("# Rewritten\n")],
            )),
            "an edit of the holder",
        );
        assert_eq!(case.wrongs(&host), beta);

        applied(
            host.new_document(NewParams::new(
                case.address(),
                apply,
                at("tasks/d.md"),
                "---\ntype: task\nproject: \"[[one]]\"\n---\n# D\n",
            )),
            "a new holder",
        );
        applied(
            host.move_path(MoveParams::new(
                case.address(),
                apply,
                MoveSubject::document(at("shelf/beta.md"), at("shelf/gamma.md")),
            )),
            "a move of the note reached",
        );
        let mut moved = standing();
        moved.push(wrong("tasks/a.md", "project", "shelf/gamma", Some("phase")));
        moved.push(wrong("tasks/d.md", "project", "one", Some("phase")));
        moved.sort();
        assert_eq!(case.wrongs(&host), moved);

        applied(
            host.delete(
                DeleteParams::new(case.address(), apply, at("shelf/gamma.md"))
                    .rewriting_to(norn_wire::ResolutionTarget::new("two").expect("a target")),
            ),
            "a delete rewriting its links to another note",
        );
        let mut rewritten = standing();
        rewritten.push(wrong("tasks/a.md", "project", "two", Some("note")));
        rewritten.push(wrong("tasks/d.md", "project", "one", Some("phase")));
        rewritten.sort();
        assert_eq!(case.wrongs(&host), rewritten);
    }
    case.equals_a_rebuild("written");
}
