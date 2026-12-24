//! **The write verbs, end to end**: `Host::set`, `Host::edit`,
//! `Host::new_document`, `Host::move_path`, `Host::delete` and
//! `Host::rewrite_wikilink` over a real vault and a real attachment.

use std::path::Path;
use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, Ordering};

use norn_testkit::process::Sandbox;
use norn_wire::{
    AppliedTarget, ApplyMode, ApplyParams, ApplyReport, AuthorCondition, AuthoredPlan,
    AuthoredValue, ChangesetOutcome, CountParams, DeleteParams, DocumentEdit, DocumentPath,
    EditParams, ErrorDetail, ErrorEnvelope, ExpectedField, FieldChange, FilePath, FindParams,
    FindingKind, FolderPath, GroupEntry, GroupKey, LinkAdvisory, LinkFamily, LinkKey, LinkRewrite,
    MoveParams, MoveSubject, NewParams, NewSubject, Operation, OperationKind, PlanDocument,
    Predicate, ReasonCode, RefusedCheck, ResolutionTarget, ResolvedPlan, RewriteWikilinkParams,
    SetParams, Tally, TargetResult, UnresolvedReason, ValueMap, Variables, VaultAddress,
    WriteTarget,
};

use crate::attach;

const PROFILE: &str = "tiny";

const RULE_SCHEMA: &str = "version: 1
creatable:
  task:
    target: \"tasks/{{var.project}}-{{seq}}.md\"
    variables: [project, title]
    frontmatter_defaults:
      status: todo
      created: \"{{now}}\"
      day: \"{{date}}\"
    body: \"# {{var.title}}\\n\"
  daily:
    target: \"daily/{{date}}.md\"
inbox:
  target: \"inbox/{{date}}-{{seq}}.md\"
";

const DEFAULTS_SCHEMA: &str = "version: 1
creatable:
  task:
    target: \"tasks/{{seq}}.md\"
    frontmatter_defaults:
      kind: task
      priority: low
      title: A task
inbox:
  target: \"inbox/{{seq}}.md\"
rules:
  tasks: { match: { frontmatter: { kind: task } }, required: { priority: { default: high }, owner: { default: nobody } } }
  every: { required: { kind: { default: note }, title: } }
  chores: { match: { frontmatter: { kind: chore } }, required: { status: { default: done } } }
  steps: { match: { frontmatter: { flow: steps } }, required: { kind: { default: chore }, status: { default: todo } } }
";

const TAG_SCHEMA: &str = "version: 1\ntags:\n  declared: [project]\n  undeclared: report\n";
const CLOSED_SCHEMA: &str = "version: 1
rules:
  tasks: { match: { frontmatter: { type: task } }, one_of: { status: { values: [todo, done] } } }
";
const TYPED_SCHEMA: &str =
    "version: 1\nfields:\n  gate_weight:\n    type: number\n  gate_when:\n    type: date\n";
const DELETE_LINKER: &str = "See [[delete-gate-subject]] and [s](delete-gate-subject.md).\n";
const DELETE_HOLDER: &str = "Also ![[delete-gate-subject#Part]].\n";

fn a_vault(label: &str, files: &[(&str, &str)]) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), PROFILE).unmeasured();
    for (at, content) in files {
        let path = vault.path().join(at);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("make the parent");
        std::fs::write(path, content).expect("write a document");
    }
    (sandbox, vault)
}

fn a_schema_vault(
    label: &str,
    schema: &str,
    files: &[(&str, &str)],
) -> (Sandbox, attach::Vault, attach::ServingHost) {
    let (sandbox, vault) = a_vault(label, files);
    std::fs::write(vault.path().join(".norn/schema.yaml"), schema).expect("write the schema");
    let host = vault.host();
    (sandbox, vault, host)
}

fn a_delete_vault(label: &str) -> (Sandbox, attach::Vault) {
    a_vault(
        label,
        &[
            ("delete-gate/delete-gate-subject.md", "# Subject\n"),
            ("delete-gate/kept/delete-gate-target.md", "# Target\n"),
            ("delete-gate/linker.md", DELETE_LINKER),
            ("delete-gate/holder.md", DELETE_HOLDER),
        ],
    )
}

fn address(vault: &attach::Vault) -> VaultAddress {
    VaultAddress::name(vault.name().clone())
}

fn path(text: &str) -> DocumentPath {
    DocumentPath::new(text).expect("a document path")
}

fn read(vault: &attach::Vault, at: &str) -> String {
    std::fs::read_to_string(vault.path().join(at)).expect("read a document")
}

fn previewed(answered: Result<norn_host::PendingApply, ErrorEnvelope>) -> ResolvedPlan {
    let answered = answered
        .expect("a preview is answered")
        .wait()
        .expect("the verb previews");
    let ApplyReport::Previewed { plan, .. } = answered.report else {
        panic!("a preview answered {:?}", answered.report);
    };
    plan
}

fn applied(
    answered: Result<norn_host::PendingApply, ErrorEnvelope>,
) -> (ResolvedPlan, ChangesetOutcome, Vec<AppliedTarget>) {
    let answered = answered
        .expect("an apply is admitted")
        .wait()
        .expect("the verb applies");
    let ApplyReport::Applied {
        plan,
        changeset,
        targets,
        ..
    } = answered.report
    else {
        panic!("an apply answered {:?}", answered.report);
    };
    (plan, changeset, targets)
}

fn refused(answered: Result<norn_host::PendingApply, ErrorEnvelope>) -> ErrorEnvelope {
    answered
        .expect("the verb is answered")
        .wait()
        .expect_err("the verb was refused")
}

fn wrote(paths: &[&str]) -> Vec<AppliedTarget> {
    paths
        .iter()
        .map(|at| AppliedTarget::new(path(at), TargetResult::Wrote))
        .collect()
}

fn found(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    predicates: Vec<Predicate>,
) -> Vec<String> {
    host.find(
        &FindParams::new(address(vault))
            .with_predicates(predicates)
            .with_limit(1000),
    )
    .expect("a find answers")
    .answer
    .report
    .page
    .rows
    .into_iter()
    .map(|row| row.path.as_str().to_string())
    .collect()
}

fn variables(entries: &[(&str, &str)]) -> Variables {
    Variables::new(
        entries
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string())),
    )
    .expect("each variable once")
}

fn fields(entries: Vec<(&str, AuthoredValue)>) -> ValueMap {
    ValueMap::new(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value)),
    )
    .expect("each field once")
}

fn new_task(vault: &attach::Vault, mode: ApplyMode, title: &str, body: Option<&str>) -> NewParams {
    NewParams::for_subject(
        address(vault),
        mode,
        NewSubject::by_rule(
            "task",
            variables(&[("project", "NORN"), ("title", title)]),
            ValueMap::default(),
            body.map(str::to_string),
        ),
    )
}

fn the_create(plan: &ResolvedPlan) -> (String, String) {
    match &plan.operations[..] {
        [operation] => match &operation.kind {
            OperationKind::CreateDocument { path, content } => {
                (path.as_str().to_string(), content.clone())
            }
            other => panic!("a create is planned: {other:?}"),
        },
        other => panic!("one operation is planned: {other:?}"),
    }
}

fn until_the_clock_moves() {
    let second = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock after the epoch")
            .as_secs()
    };
    let entered = second();
    while second() == entered {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn captured(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    fields: ValueMap,
    body: &str,
) -> (String, String) {
    let capturing = NewParams::for_subject(
        address(vault),
        ApplyMode::Apply,
        NewSubject::inbox(fields, Some(body.to_string())),
    );
    let (plan, _, _) = applied(host.new_document(capturing));
    let (at, content) = the_create(&plan);
    let written = read(vault, &at);
    assert_eq!(written, content);
    (at, written)
}

fn a_held_null_refused_then_forced(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    params: impl Fn(ApplyMode) -> NewParams,
    field: &str,
) -> String {
    for mode in [ApplyMode::Preview, ApplyMode::Apply] {
        let refusal = refused(host.new_document(params(mode)));
        let ErrorDetail::PlanRefused { checks, .. } = refusal.detail() else {
            panic!("the refusal carries {:?}", refusal.detail());
        };
        let [RefusedCheck::SchemaViolation { violation, .. }] = checks.as_slice() else {
            panic!("the create refused for {checks:?}");
        };
        assert_eq!(
            (violation.kind, violation.target.as_deref()),
            (FindingKind::RequiredMissing, Some(field))
        );
    }
    let answered = host
        .new_document(params(ApplyMode::Apply).with_force(true))
        .expect("a forced create is admitted")
        .wait()
        .expect("a forced create applies");
    let ApplyReport::Applied { plan, forced, .. } = answered.report else {
        panic!("a forced create answered {:?}", answered.report);
    };
    let listed: Vec<(FindingKind, Option<&str>)> = forced
        .iter()
        .map(|violation| (violation.kind, violation.target.as_deref()))
        .collect();
    assert_eq!(listed, [(FindingKind::RequiredMissing, Some(field))]);
    let (at, content) = the_create(&plan);
    assert_eq!(read(vault, &at), content);
    content
}

fn undeclared_tags_at(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    at: &str,
) -> Vec<(String, FindingKind, Option<String>)> {
    let answered = host
        .validate(
            &norn_wire::ValidateParams::new(address(vault))
                .with_kinds([FindingKind::UndeclaredTag])
                .with_limit(1000),
        )
        .expect("a served vault answers a validate");
    let norn_wire::ValidateReport::Findings { page, .. } = answered.answer.report else {
        panic!("a validate answered {:?}", answered.answer.report);
    };
    page.rows
        .into_iter()
        .filter(|row| row.path.as_str() == at)
        .map(|row| (row.path.as_str().to_string(), row.kind, row.target))
        .collect()
}

fn flips(folder: &str, count: usize) -> Vec<(String, String)> {
    (0..count)
        .map(|at| {
            (
                format!("{folder}/{at:05}.md"),
                "---\nwave: flip\n---\n".to_string(),
            )
        })
        .collect()
}

fn flipping(vault: &attach::Vault, mode: ApplyMode) -> SetParams {
    SetParams::new(
        address(vault),
        mode,
        WriteTarget::matching([Predicate::equal_to("wave", "flip")]),
        vec![FieldChange::set("wave", AuthoredValue::string("flipped"))],
    )
}

fn deleting_the_subject(vault: &attach::Vault, mode: ApplyMode) -> DeleteParams {
    DeleteParams::new(
        address(vault),
        mode,
        path("delete-gate/delete-gate-subject.md"),
    )
}

fn derived(vault: &attach::Vault, at: &str) {
    let document = norn_store::DocumentPath::new(at).expect("a stored document path");
    norn_testkit::wait::wait_until(
        "the other writer's document is derived",
        attach::state_budget(std::time::Duration::from_secs(10)),
        || match vault.store().begin_request().stored_facts(&document) {
            Ok(Some(_)) => norn_testkit::wait::Observed::Met(()),
            _ => norn_testkit::wait::Observed::pending("not derived yet"),
        },
    )
    .expect("the other writer's document is derived");
}

/// `set` preview/apply round-trip, empty/unknown `where` refusals, expected-absent
/// guard, and nested value writes & guards.
#[test]
fn set_preview_apply_where_refusals_guards_and_nested_values() {
    let subject = "---\nstatus: draft\n---\n# Subject\n";
    let nested_doc = "---\nstatus: draft # kept\n---\n# Subject\n";
    let bare = "---\nstatus: draft\n---\n";
    let owned = "---\nowner: ana\n---\n";
    let (_sandbox, vault) = a_vault(
        "host-verbs-set-core",
        &[
            ("subject.md", subject),
            ("nested.md", nested_doc),
            ("bare.md", bare),
            ("owned.md", owned),
        ],
    );
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    // Preview then apply.
    let setting = |mode| {
        SetParams::new(
            address(&vault),
            mode,
            WriteTarget::path(path("subject.md")),
            vec![FieldChange::set("status", AuthoredValue::string("shelved"))],
        )
    };
    let plan = previewed(host.set(setting(ApplyMode::Preview)));
    assert_eq!(read(&vault, "subject.md"), subject);
    let (landed, changeset, targets) = applied(host.set(setting(ApplyMode::Apply)));
    assert_eq!(landed, plan);
    assert_eq!(changeset, ChangesetOutcome::Committed);
    assert_eq!(targets, wrote(&["subject.md"]));
    assert_eq!(
        read(&vault, "subject.md"),
        "---\nstatus: shelved\n---\n# Subject\n"
    );
    assert_eq!(
        found(
            &host,
            &vault,
            vec![Predicate::equal_to("status", "shelved")]
        ),
        vec!["subject.md".to_string()]
    );

    // Where matching nothing / unknown key.
    let empty_where = |mode| {
        SetParams::new(
            address(&vault),
            mode,
            WriteTarget::matching([Predicate::equal_to("wave", "nowhere")]),
            vec![FieldChange::set("wave", AuthoredValue::string("flipped"))],
        )
    };
    let prev_empty = refused(host.set(empty_where(ApplyMode::Preview)));
    let app_empty = refused(host.set(empty_where(ApplyMode::Apply)));
    assert_eq!(prev_empty.code(), &ReasonCode::VaultPlanRefused);
    assert_eq!(prev_empty.detail(), app_empty.detail());
    let ErrorDetail::PlanRefused { unresolved, .. } = prev_empty.detail() else {
        panic!("unexpected detail: {:?}", prev_empty.detail());
    };
    let UnresolvedReason::NoLongerResolves { detail, .. } = &unresolved[0].reason else {
        panic!("unexpected reason: {:?}", unresolved[0].reason);
    };
    assert!(detail.contains("nowhere"), "{detail}");

    let unknown_key = refused(host.set(SetParams::new(
        address(&vault),
        ApplyMode::Preview,
        WriteTarget::matching([Predicate::equal_to("no-such-key-anywhere", "x")]),
        vec![FieldChange::set("wave", AuthoredValue::string("flipped"))],
    )));
    let ErrorDetail::PlanRefused { unresolved, .. } = unknown_key.detail() else {
        panic!("unexpected detail: {:?}", unknown_key.detail());
    };
    let UnresolvedReason::NoLongerResolves { detail, .. } = &unresolved[0].reason else {
        panic!("unexpected reason: {:?}", unresolved[0].reason);
    };
    assert!(
        detail.contains(r#"{part: unknown_predicate_key, key: "no-such-key-anywhere""#),
        "{detail}"
    );

    // Expected-absent guard.
    let claiming = |at: &str| {
        SetParams::new(
            address(&vault),
            ApplyMode::Apply,
            WriteTarget::path(path(at)),
            vec![FieldChange::set("owner", AuthoredValue::string("bo"))],
        )
        .with_conditions(vec![AuthorCondition::expected_value(
            path(at),
            "owner",
            ExpectedField::absent(),
        )])
    };
    let (_, _, targets) = applied(host.set(claiming("bare.md")));
    assert_eq!(targets, wrote(&["bare.md"]));
    assert_eq!(
        read(&vault, "bare.md"),
        "---\nstatus: draft\nowner: bo\n---\n"
    );
    assert_eq!(
        refused(host.set(claiming("owned.md"))).code(),
        &ReasonCode::VaultPlanRefused
    );
    assert_eq!(read(&vault, "owned.md"), owned);

    // Nested value write and present-value guard.
    let map = |entries: Vec<(&str, AuthoredValue)>| {
        AuthoredValue::map(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_string(), value)),
        )
        .expect("a map")
    };
    let owner = |role: &str| {
        map(vec![
            ("name", AuthoredValue::string("ana")),
            (
                "roles",
                AuthoredValue::list([map(vec![("k", AuthoredValue::string(role))])]),
            ),
        ])
    };
    let set_nested = |field: &str, value: AuthoredValue, expect: Option<AuthoredValue>| {
        let params = SetParams::new(
            address(&vault),
            ApplyMode::Apply,
            WriteTarget::path(path("nested.md")),
            vec![FieldChange::set(field, value)],
        );
        match expect {
            Some(expected) => params.with_conditions(vec![AuthorCondition::expected_value(
                path("nested.md"),
                "owner",
                ExpectedField::present(expected),
            )]),
            None => params,
        }
    };
    let (_, changeset, targets) = applied(host.set(set_nested("owner", owner("a: b"), None)));
    assert_eq!(changeset, ChangesetOutcome::Committed);
    assert_eq!(targets, wrote(&["nested.md"]));
    let written = "---\nstatus: draft # kept\nowner:\n  name: ana\n  roles:\n    - k: 'a: b'\n---\n# Subject\n";
    assert_eq!(read(&vault, "nested.md"), written);
    assert_eq!(
        refused(host.set(set_nested(
            "status",
            AuthoredValue::string("final"),
            Some(owner("other"))
        )))
        .code(),
        &ReasonCode::VaultPlanRefused
    );
    let (_, _, targets) = applied(host.set(set_nested(
        "status",
        AuthoredValue::string("final"),
        Some(owner("a: b")),
    )));
    assert_eq!(targets, wrote(&["nested.md"]));
    assert_eq!(
        read(&vault, "nested.md"),
        written.replace("status: draft", "status: final")
    );
}

#[test]
fn a_set_where_writes_exactly_the_matched_documents_in_one_changeset() {
    let flip = "---\nwave: flip\n---\n";
    let keep = "---\nwave: keep\n---\n";
    let (_sandbox, vault) = a_vault(
        "host-verbs-set-where",
        &[
            ("wave/a.md", flip),
            ("wave/b.md", keep),
            ("wave/c.md", flip),
            ("wave/d.md", keep),
            ("wave/e.md", flip),
        ],
    );
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    let plan = previewed(host.set(flipping(&vault, ApplyMode::Preview)));
    let targets: Vec<&str> = plan.transitions.iter().map(|t| t.path.as_str()).collect();
    assert_eq!(targets, vec!["wave/a.md", "wave/c.md", "wave/e.md"]);
    assert!(
        plan.operations
            .iter()
            .all(|op| op.kind.target().is_some_and(|t| t.as_path().is_some()))
    );

    let applying = AtomicBool::new(true);
    let reading = Barrier::new(2);
    let (before, seen) = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let flipped =
                || found(&host, &vault, vec![Predicate::equal_to("wave", "flipped")]).len();
            let before = flipped();
            reading.wait();
            let mut seen = vec![flipped()];
            while applying.load(Ordering::SeqCst) {
                seen.push(flipped());
            }
            (before, seen)
        });
        reading.wait();
        let landed = applied(host.apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(plan.clone()),
        )));
        applying.store(false, Ordering::SeqCst);
        assert_eq!(landed.0, plan);
        assert_eq!(landed.1, ChangesetOutcome::Committed);
        assert_eq!(landed.2, wrote(&["wave/a.md", "wave/c.md", "wave/e.md"]));
        reader.join().expect("the reader finished")
    });
    assert_eq!(before, 0);
    assert!(seen.iter().all(|count| *count == 0 || *count == 3));
    for at in ["wave/a.md", "wave/c.md", "wave/e.md"] {
        assert_eq!(read(&vault, at), "---\nwave: flipped\n---\n");
    }
    for at in ["wave/b.md", "wave/d.md"] {
        assert_eq!(read(&vault, at), keep);
    }
    assert_eq!(
        found(&host, &vault, vec![Predicate::equal_to("wave", "flipped")]),
        vec!["wave/a.md", "wave/c.md", "wave/e.md"]
    );
}

/// Direct `set --where` apply, newly-ingested matching documents, and multi-page
/// `where` expansion beyond `MAX_PAGE`.
#[test]
fn set_where_direct_apply_fresh_intake_and_multi_page_expansion() {
    {
        let flip = "---\nwave: flip\n---\n";
        let keep = "---\nwave: keep\n---\n";
        let (_sandbox, vault) = a_vault(
            "host-verbs-set-where-direct",
            &[
                ("wave/a.md", flip),
                ("wave/b.md", keep),
                ("wave/c.md", flip),
                ("wave/d.md", keep),
                ("wave/e.md", flip),
            ],
        );
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());

        let (landed, changeset, targets) = applied(host.set(flipping(&vault, ApplyMode::Apply)));
        assert_eq!(changeset, ChangesetOutcome::Committed);
        assert_eq!(targets, wrote(&["wave/a.md", "wave/c.md", "wave/e.md"]));
        assert_eq!(
            landed
                .transitions
                .iter()
                .map(|t| t.path.as_str())
                .collect::<Vec<_>>(),
            vec!["wave/a.md", "wave/c.md", "wave/e.md"]
        );
        for at in ["wave/b.md", "wave/d.md"] {
            assert_eq!(read(&vault, at), keep);
        }

        // Write a new matching document and wait for intake to derive it.
        std::fs::write(vault.path().join("wave/f.md"), flip).expect("write a new document");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while found(&host, &vault, vec![Predicate::equal_to("wave", "flip")]).is_empty() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (_, changeset, targets) = applied(host.set(flipping(&vault, ApplyMode::Apply)));
        assert_eq!(changeset, ChangesetOutcome::Committed);
        assert_eq!(targets, wrote(&["wave/f.md"]));
        assert_eq!(read(&vault, "wave/f.md"), "---\nwave: flipped\n---\n");
    }
    {
        let count = norn_store::MAX_PAGE + 3;
        let files = flips("many", count);
        let borrowed: Vec<(&str, &str)> = files
            .iter()
            .map(|(at, content)| (at.as_str(), content.as_str()))
            .collect();
        let (_sandbox, vault) = a_vault("host-verbs-set-where-pages", &borrowed);
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());

        let plan = previewed(host.set(flipping(&vault, ApplyMode::Preview)));
        assert_eq!(plan.transitions.len(), count);
        let (landed, changeset, targets) = applied(host.set(flipping(&vault, ApplyMode::Apply)));
        assert_eq!(landed, plan);
        assert_eq!(changeset, ChangesetOutcome::Committed);
        assert_eq!(targets.len(), count);
        for (at, _) in &files {
            assert_eq!(read(&vault, at), "---\nwave: flipped\n---\n", "{at}");
        }
    }
}

/// A document whose list holds the one value a membership names twice is one
/// matched document, so the change lands on it once.
#[test]
fn a_set_where_pushes_once_to_a_document_holding_the_matched_value_twice() {
    let (_sandbox, vault) = a_vault(
        "host-verbs-set-where-twice",
        &[("twice.md", "---\nwords: [x, x]\nlog: []\n---\n")],
    );
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let landed = applied(host.set(SetParams::new(
        address(&vault),
        ApplyMode::Apply,
        WriteTarget::matching([Predicate::in_any("words", ["x".to_string()])]),
        vec![FieldChange::push("log", AuthoredValue::string("once"))],
    )));
    assert_eq!(landed.2, wrote(&["twice.md"]));
    assert_eq!(
        read(&vault, "twice.md"),
        "---\nwords: [x, x]\nlog: [once]\n---\n"
    );
}

/// **A note whose frontmatter block did not read is selected by no absence and
/// no inequality, so a change selecting by one lands on the others and leaves
/// it as written.** Its fields are unknown, whether the block is not
/// well-formed, never closes or is past the bound that is read; a count puts it
/// in no group; and a change naming its path is refused.
#[test]
fn a_set_where_missing_passes_over_the_notes_whose_frontmatter_did_not_read() {
    let too_large = format!("---\nstatus: open\nlong: {}\n---\n", "x".repeat(20_000));
    let unread = [
        ("unread/large.md", too_large.as_str()),
        (
            "unread/syntax.md",
            "---\nkind: [unclosed\nstatus: open\n---\n",
        ),
        ("unread/unclosed.md", "---\nstatus: open\n"),
    ];
    let mut files = vec![
        ("unread/absent.md", "---\nkind: note\n---\n"),
        ("unread/bare.md", "A body.\n"),
        ("unread/empty.md", "---\n---\n"),
        ("unread/open.md", "---\nstatus: open\n---\n"),
    ];
    files.extend(unread);
    let (_sandbox, vault) = a_vault("host-verbs-set-where-unread", &files);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let within = |part: Predicate| vec![Predicate::path("unread/**"), part];
    let missing = ["unread/absent.md", "unread/bare.md", "unread/empty.md"];
    for part in [
        Predicate::missing("status"),
        Predicate::not_equal_to("status", "open"),
    ] {
        assert_eq!(found(&host, &vault, within(part)), missing);
    }
    let by_status = CountParams::new(address(&vault))
        .with_by([GroupKey::field("status")])
        .with_predicates([Predicate::path("unread/**")]);
    let counted = host.count(&by_status).expect("a count").answer.report;
    assert_eq!(
        counted.page().expect("a page of tallies").rows,
        [
            Tally::new([GroupEntry::missing()], 3),
            Tally::new([GroupEntry::value("open")], 1),
        ]
    );

    let status = || vec![FieldChange::set("status", AuthoredValue::string("new"))];
    let landed = applied(host.set(SetParams::new(
        address(&vault),
        ApplyMode::Apply,
        WriteTarget::matching(within(Predicate::missing("status"))),
        status(),
    )));
    assert_eq!(landed.2, wrote(&missing));
    for (at, written) in unread {
        assert_eq!(read(&vault, at), written, "{at}");
        refused(host.set(SetParams::new(
            address(&vault),
            ApplyMode::Apply,
            WriteTarget::path(path(at)),
            status(),
        )));
    }
}

#[test]
fn a_set_where_with_a_typed_bound_matches_what_a_find_answers() {
    let (_sandbox, vault) = a_vault(
        "host-verbs-set-where-typed",
        &[
            ("typed/n-neg.md", "---\ngate_weight: -1\n---\n"),
            ("typed/n10.md", "---\ngate_weight: 10\n---\n"),
            ("typed/n100.md", "---\ngate_weight: 100\n---\n"),
            ("typed/n9.md", "---\ngate_weight: 9\n---\n"),
            ("typed/n9-0.md", "---\ngate_weight: 9.0\n---\n"),
            ("typed/n9-5.md", "---\ngate_weight: 9.5\n---\n"),
            (
                "typed/d-early.md",
                "---\ngate_when: 2026-03-04T09:30:00+01:00\n---\n",
            ),
            (
                "typed/d-late.md",
                "---\ngate_when: 2026-03-04T08:30:00-01:00\n---\n",
            ),
            (
                "typed/d-next.md",
                "---\ngate_when: 2026-03-05T00:00:00+00:00\n---\n",
            ),
        ],
    );
    std::fs::write(vault.path().join(".norn/schema.yaml"), TYPED_SCHEMA).expect("write the schema");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let marking = |bound: &Predicate, mode| {
        SetParams::new(
            address(&vault),
            mode,
            WriteTarget::matching([bound.clone()]),
            vec![FieldChange::set("marked", AuthoredValue::string("yes"))],
        )
    };
    let bounds: [(Predicate, &[&str]); 2] = [
        (
            Predicate::after("gate_weight", "9"),
            &["typed/n10.md", "typed/n100.md", "typed/n9-5.md"],
        ),
        (
            Predicate::after("gate_when", "2026-03-04T09:00:00Z"),
            &["typed/d-late.md", "typed/d-next.md"],
        ),
    ];
    for (bound, typed) in bounds {
        let answered = found(&host, &vault, vec![bound.clone()]);
        assert_eq!(answered, typed);
        let plan = previewed(host.set(marking(&bound, ApplyMode::Preview)));
        let matched: Vec<&str> = plan.transitions.iter().map(|t| t.path.as_str()).collect();
        assert_eq!(matched, answered);
        let (_, changeset, targets) = applied(host.set(marking(&bound, ApplyMode::Apply)));
        assert_eq!(changeset, ChangesetOutcome::Committed);
        assert_eq!(targets, wrote(typed));
    }
}

#[cfg(feature = "induced-failure")]
#[test]
fn a_set_on_an_unreadable_document_does_not_claim_the_entry_is_untrusted() {
    let (_sandbox, vault) = a_vault(
        "host-verbs-set-unreadable",
        &[("subject.md", "---\nstatus: draft\n---\n# Subject\n")],
    );
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let _denied = norn_fs::deny_document_opens(&vault.path().join("subject.md"));

    let answered = host.set(SetParams::new(
        address(&vault),
        ApplyMode::Apply,
        WriteTarget::path(path("subject.md")),
        vec![FieldChange::set("status", AuthoredValue::string("shelved"))],
    ));
    let refused = match answered {
        Err(refused) => refused,
        Ok(pending) => pending.wait().expect_err("the set is refused"),
    };
    assert_eq!(refused.code(), &ReasonCode::HostApplyNotRun);
    let ErrorDetail::ApplyNotRun {
        cause, plan: None, ..
    } = refused.detail()
    else {
        panic!("the set answered {:?}", refused.detail());
    };
    assert!(matches!(
        cause.detail(),
        ErrorDetail::ReadFailed {
            failure: norn_wire::ReadFailure::UnreadableDocument {},
            ..
        }
    ));
}

/// `edit` applies section and `str_replace` edits; re-sending unconditioned
/// operations appends again, whereas re-sending the resolved plan finds it landed.
#[test]
fn edit_section_str_replace_and_resend_idempotency() {
    let subject = "# Subject\n\n## Plan\n\nold plan\n\n## Log\n\nstatus draft\n";
    let (_sandbox, vault) = a_vault(
        "host-verbs-edit",
        &[
            ("subject.md", subject),
            ("append.md", "# Subject\n\n## Log\n\nseed\n"),
        ],
    );
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    let editing = |mode| {
        EditParams::new(
            address(&vault),
            mode,
            path("subject.md"),
            vec![
                DocumentEdit::replace_section("Plan", "new plan\n"),
                DocumentEdit::append_to_section("Log", "entry\n"),
                DocumentEdit::str_replace("draft", "final"),
            ],
        )
    };
    let plan = previewed(host.edit(editing(ApplyMode::Preview)));
    assert_eq!(read(&vault, "subject.md"), subject);
    let (landed, _, targets) = applied(host.edit(editing(ApplyMode::Apply)));
    assert_eq!(landed, plan);
    assert_eq!(targets, wrote(&["subject.md"]));
    assert_eq!(
        read(&vault, "subject.md"),
        "# Subject\n\n## Plan\n\nnew plan\n\n## Log\n\nstatus final\nentry\n"
    );

    let operations = EditParams::new(
        address(&vault),
        ApplyMode::Apply,
        path("append.md"),
        vec![DocumentEdit::append_to_section("Log", "entry\n")],
    )
    .plan();
    let applying = || {
        host.apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::operations(operations.clone()),
        ))
    };
    applied(applying());
    assert_eq!(
        read(&vault, "append.md"),
        "# Subject\n\n## Log\n\nseed\nentry\n"
    );
    let (second, _, _) = applied(applying());
    assert_eq!(
        read(&vault, "append.md"),
        "# Subject\n\n## Log\n\nseed\nentry\nentry\n"
    );
    let (_, _, targets) = applied(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(second),
    )));
    assert!(targets.iter().all(|t| t.result == TargetResult::Found));
    assert_eq!(
        read(&vault, "append.md"),
        "# Subject\n\n## Log\n\nseed\nentry\nentry\n"
    );
}

/// `new` at a path creates parent folders, resends as `Found`, refuses occupied
/// names, and newly created documents (bare or by-rule) accept subsequent `set`/`edit`.
#[test]
fn new_document_at_path_resend_occupied_and_mutability() {
    let (_sandbox, vault, host) = a_schema_vault(
        "host-verbs-new-basic",
        RULE_SCHEMA,
        &[("taken.md", "other\n")],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());

    let creating = |mode| NewParams::new(address(&vault), mode, path("deep/er/new.md"), "# New\n");
    let plan = previewed(host.new_document(creating(ApplyMode::Preview)));
    assert!(!vault.path().join("deep").exists());
    let (landed, _, targets) = applied(host.new_document(creating(ApplyMode::Apply)));
    assert_eq!(landed, plan);
    assert_eq!(targets, wrote(&["deep/er/new.md"]));
    assert_eq!(read(&vault, "deep/er/new.md"), "# New\n");
    let (_, _, targets) = applied(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(plan),
    )));
    assert_eq!(
        targets,
        vec![AppliedTarget::new(
            path("deep/er/new.md"),
            TargetResult::Found
        )]
    );

    // Occupied name refused identically in preview and apply.
    let occupied = |mode| NewParams::new(address(&vault), mode, path("taken.md"), "# New\n");
    let prev = refused(host.new_document(occupied(ApplyMode::Preview)));
    let app = refused(host.new_document(occupied(ApplyMode::Apply)));
    assert_eq!(prev.code(), &ReasonCode::VaultPlanRefused);
    assert_eq!(prev.detail(), app.detail());
    assert_eq!(read(&vault, "taken.md"), "other\n");

    // Mutability of newly created blank and by-rule documents.
    let setting = |at: &str, value: &str| {
        SetParams::new(
            address(&vault),
            ApplyMode::Apply,
            WriteTarget::path(path(at)),
            vec![FieldChange::set("status", AuthoredValue::string(value))],
        )
    };
    applied(host.new_document(NewParams::new(
        address(&vault),
        ApplyMode::Apply,
        path("blank.md"),
        "",
    )));
    applied(host.set(setting("blank.md", "draft")));
    assert_eq!(read(&vault, "blank.md"), "---\nstatus: draft\n---\n");
    applied(host.edit(EditParams::new(
        address(&vault),
        ApplyMode::Apply,
        path("blank.md"),
        vec![DocumentEdit::replace_body("Now with a body.\n")],
    )));
    assert_eq!(
        read(&vault, "blank.md"),
        "---\nstatus: draft\n---\nNow with a body.\n"
    );

    let (plan, _, _) =
        applied(host.new_document(new_task(&vault, ApplyMode::Apply, "Ship it", None)));
    let (at, content) = the_create(&plan);
    applied(host.set(setting(&at, "done")));
    assert_eq!(
        read(&vault, &at),
        content.replacen("status: todo", "status: done", 1)
    );
}

/// Verbs (`set`, `new`, `new --as`) aimed through a symlinked folder pointing
/// outside the vault are refused at planning and on resolved-plan apply without
/// writing outside.
#[test]
fn symlink_folder_escape_is_refused_for_verbs_and_creation_by_rule() {
    let held = "---\nstatus: draft\n---\n# Outside\n";
    let (sandbox, vault, host) = a_schema_vault(
        "host-verbs-linked-folder",
        RULE_SCHEMA,
        &[("linked/note.md", held)],
    );
    let outside = sandbox.work_dir().join("outside");
    let outside_tasks = sandbox.work_dir().join("outside-tasks");
    std::fs::create_dir(&outside_tasks).expect("outside tasks dir");
    std::os::unix::fs::symlink(&outside_tasks, vault.path().join("tasks"))
        .expect("symlink tasks out");
    let _lease = attach::attach_and_wait(&host, vault.name());

    let setting = |mode| {
        SetParams::new(
            address(&vault),
            mode,
            WriteTarget::path(path("linked/note.md")),
            vec![FieldChange::set("status", AuthoredValue::string("escaped"))],
        )
    };
    let creating =
        |mode| NewParams::new(address(&vault), mode, path("linked/fresh.md"), "# Fresh\n");
    let previewed_set = previewed(host.set(setting(ApplyMode::Preview)));
    let previewed_new = previewed(host.new_document(creating(ApplyMode::Preview)));

    std::fs::rename(vault.path().join("linked"), &outside).expect("move linked out");
    std::os::unix::fs::symlink(&outside, vault.path().join("linked")).expect("symlink linked");

    for mode in [ApplyMode::Preview, ApplyMode::Apply] {
        for (refusal, expected_link) in [
            (
                refused(host.set(setting(mode))),
                "`linked` is a symbolic link",
            ),
            (
                refused(host.new_document(creating(mode))),
                "`linked` is a symbolic link",
            ),
            (
                refused(host.new_document(new_task(&vault, mode, "Ship it", None))),
                "`tasks` is a symbolic link",
            ),
        ] {
            assert_eq!(refusal.code(), &ReasonCode::VaultPlanRefused);
            let ErrorDetail::PlanRefused { unresolved, .. } = refusal.detail() else {
                panic!("unexpected detail: {:?}", refusal.detail());
            };
            assert!(format!("{:?}", unresolved[0].reason).contains(expected_link));
        }
    }
    for (plan, at) in [
        (previewed_set, "linked/note.md"),
        (previewed_new, "linked/fresh.md"),
    ] {
        let refusal = refused(host.apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(plan),
        )));
        assert_eq!(refusal.code(), &ReasonCode::VaultPlanRefused);
        let ErrorDetail::PlanRefused { checks, .. } = refusal.detail() else {
            panic!("unexpected detail: {:?}", refusal.detail());
        };
        assert_eq!(
            *checks,
            vec![RefusedCheck::drifted(
                path(at),
                norn_wire::FileState::absent()
            )]
        );
    }
    assert_eq!(
        std::fs::read_to_string(outside.join("note.md")).unwrap(),
        held
    );
    assert!(std::fs::read_dir(&outside_tasks).unwrap().next().is_none());
}

/// Creation by rule: preview fills templates from one clock reading and lands
/// verbatim even after the clock moves; authored plans requiring a creation by
/// rule order after its create; creation uses the pinned schema rather than
/// un-reloaded disk bytes.
#[test]
fn create_by_rule_preview_clock_requires_and_pinned_schema() {
    let (_sandbox, vault, host) = a_schema_vault("host-verbs-new-by-rule", RULE_SCHEMA, &[]);
    let _lease = attach::attach_and_wait(&host, vault.name());

    // Preview then apply with clock consistency & caller overrides.
    let creating = NewParams::for_subject(
        address(&vault),
        ApplyMode::Preview,
        NewSubject::by_rule(
            "task",
            variables(&[("project", "NORN"), ("title", "Ship it")]),
            fields(vec![
                ("status", AuthoredValue::string("doing")),
                ("owner", AuthoredValue::string("drew")),
            ]),
            None,
        ),
    );
    let plan = previewed(host.new_document(creating));
    let (at, content) = the_create(&plan);
    assert_eq!(at, "tasks/NORN-1.md");
    let now = content
        .lines()
        .find_map(|line| line.strip_prefix("created: "))
        .expect("created line");
    assert_eq!(now.len(), "2026-10-01T09:30:15+02:00".len());
    let date = &now[..10];
    assert_eq!(
        content,
        format!("---\nstatus: doing\ncreated: {now}\nday: {date}\nowner: drew\n---\n# Ship it\n")
    );
    assert!(!vault.path().join("tasks").exists());

    // Wait for clock to advance, check a fresh preview differs, then apply original plan.
    until_the_clock_moves();
    let (_, later) = the_create(&previewed(host.new_document(new_task(
        &vault,
        ApplyMode::Preview,
        "T",
        None,
    ))));
    assert_ne!(later, content);
    let (landed, _, targets) = applied(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(plan.clone()),
    )));
    assert_eq!(landed, plan);
    assert_eq!(targets, wrote(&["tasks/NORN-1.md"]));
    assert_eq!(read(&vault, "tasks/NORN-1.md"), content);

    // Authored plan requiring a create_by_rule orders after its expanded create.
    let made = norn_wire::OperationId::new("make-task").expect("an identifier");
    let ordered = AuthoredPlan::new(
        address(&vault),
        vec![
            Operation::new(OperationKind::set_frontmatter(
                WriteTarget::path(path("tasks/NORN-2.md")),
                "status",
                AuthoredValue::string("doing"),
            ))
            .with_requires(vec![made.clone()]),
            Operation::new(OperationKind::create_by_rule(
                Some("task".to_string()),
                variables(&[("project", "NORN"), ("title", "T")]),
                ValueMap::default(),
                Some("Body.\n".to_string()),
            ))
            .with_id(made.clone()),
        ],
    );
    let (landed, _, targets) = applied(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::operations(ordered),
    )));
    assert_eq!(targets, wrote(&["tasks/NORN-2.md"]));
    assert_eq!(landed.operations[0].id.as_ref(), Some(&made));
    let written = read(&vault, "tasks/NORN-2.md");
    assert!(
        written.starts_with("---\nstatus: doing\ncreated: ") && written.ends_with("---\nBody.\n")
    );

    // Un-reloaded schema edit on disk does not affect pinned creation rules.
    std::fs::write(
        vault.path().join(".norn/schema.yaml"),
        "version: 1\ncreatable:\n  task:\n    target: \"elsewhere/{{seq}}.md\"\n",
    )
    .expect("rewrite schema on disk");
    let (plan, _, _) =
        applied(host.new_document(new_task(&vault, ApplyMode::Apply, "T", Some("Body.\n"))));
    assert_eq!(the_create(&plan).0, "tasks/NORN-3.md");
    let (inbox_at, _) = captured(&host, &vault, ValueMap::default(), "Call Sam.\n");
    assert!(inbox_at.starts_with("inbox/"));
    assert!(!vault.path().join("elsewhere").exists());
}

/// **`{{title}}` is the file name the creation takes**, after the target's
/// filters and its number, so two creations of one rule in one plan each read
/// their own, and `{{var.title}}` stays what the caller supplied. A body and a
/// `title` field the caller sends still stand.
#[test]
fn create_by_rule_fills_title_from_the_final_file_name() {
    let schema = "version: 1
creatable:
  task:
    target: \"tasks/task-{{seq}}.md\"
    variables: [title]
    frontmatter_defaults:
      title: \"{{title}}\"
      meta: {of: [\"{{title|upper}}\"]}
    body: \"# {{var.title}} ({{title}})\\n\"
  filtered:
    target: \"notes/{{var.title | slug}}.md\"
    variables: [title]
    body: \"{{title}}\\n\"
  dotted:
    target: \"notes/v1.2.md\"
    body: \"{{title|upper}}\\n\"
";
    let (_sandbox, vault, host) =
        a_schema_vault("verbs-title-token", schema, &[("tasks/task-41.md", "41\n")]);
    let _lease = attach::attach_and_wait(&host, vault.name());
    let creating = |rule: &str, supplied: &[(&str, &str)]| {
        Operation::new(OperationKind::create_by_rule(
            Some(rule.to_string()),
            variables(supplied),
            ValueMap::default(),
            None,
        ))
    };
    let plan = AuthoredPlan::new(
        address(&vault),
        vec![
            creating("task", &[("title", "Spring Launch")]),
            creating("task", &[("title", "{{title}}")]),
            creating("filtered", &[("title", "\u{c9}t\u{e9} Stra\u{df}e")]),
            creating("dotted", &[]),
        ],
    );
    let (landed, _, targets) = applied(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::operations(plan),
    )));
    assert_eq!(landed.operations.len(), 4);
    assert_eq!(
        targets,
        wrote(&[
            "notes/v1.2.md",
            "notes/\u{e9}t\u{e9}-stra\u{df}e.md",
            "tasks/task-42.md",
            "tasks/task-43.md",
        ])
    );
    assert_eq!(
        read(&vault, "tasks/task-42.md"),
        "---\ntitle: task-42\nmeta:\n  of:\n    - TASK-42\n---\n# Spring Launch (task-42)\n"
    );
    assert_eq!(
        read(&vault, "tasks/task-43.md"),
        "---\ntitle: task-43\nmeta:\n  of:\n    - TASK-43\n---\n# {{title}} (task-43)\n"
    );
    assert_eq!(
        read(&vault, "notes/\u{e9}t\u{e9}-stra\u{df}e.md"),
        "\u{e9}t\u{e9}-stra\u{df}e\n"
    );
    assert_eq!(read(&vault, "notes/v1.2.md"), "V1.2\n");

    let sent = NewParams::for_subject(
        address(&vault),
        ApplyMode::Preview,
        NewSubject::by_rule(
            "task",
            variables(&[("title", "Spring Launch")]),
            fields(vec![("title", AuthoredValue::string("{{title}}"))]),
            Some("Mine: {{title}}\n".to_string()),
        ),
    );
    let (_, content) = the_create(&previewed(host.new_document(sent)));
    assert!(
        content.starts_with("---\ntitle: '{{title}}'\n")
            && content.ends_with("---\nMine: {{title}}\n"),
        "{content}"
    );
}

/// A reload whose schema names a filter the grammar does not is refused, and
/// the schema already active goes on filling its filtered templates.
#[test]
fn a_reload_with_an_unknown_template_filter_keeps_the_active_schema() {
    let schema = |filter: &str| {
        format!(
            "version: 1\ncreatable:\n  note:\n    target: \"notes/{{{{var.title|slug}}}}.md\"\n    variables: [title]\n    body: \"# {{{{var.title | {filter}}}}}\\n\"\n"
        )
    };
    let (_sandbox, vault, host) = a_schema_vault("verbs-filter-reload", &schema("titlecase"), &[]);
    let _lease = attach::attach_and_wait(&host, vault.name());
    let creating = || {
        NewParams::for_subject(
            address(&vault),
            ApplyMode::Preview,
            NewSubject::by_rule(
                "note",
                variables(&[("title", "my_note")]),
                ValueMap::default(),
                None,
            ),
        )
    };
    let expected = ("notes/my-note.md".to_string(), "# My Note\n".to_string());
    assert_eq!(
        the_create(&previewed(host.new_document(creating()))),
        expected
    );

    std::fs::write(vault.path().join(".norn/schema.yaml"), schema("slugify"))
        .expect("write the schema");
    let mut refusal = None;
    norn_testkit::wait::wait_until(
        "the explicit reload to run",
        attach::reload_budget(attach::READY_LIMIT),
        || match host.reload(vault.name()) {
            Err(norn_host::ReloadRefusal::Unavailable(standing)) => {
                norn_testkit::wait::Observed::pending(format!("the entry stands at {standing:?}"))
            }
            answered => {
                refusal = Some(answered.map(drop));
                norn_testkit::wait::Observed::Met(())
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    let refusal = refusal
        .expect("the reload ran")
        .expect_err("the unknown filter is refused");
    assert!(format!("{refusal:?}").contains("slugify"), "{refusal:?}");
    assert_eq!(
        the_create(&previewed(host.new_document(creating()))),
        expected
    );
}

/// Inbox capture numbering, verbatim bodies (unterminated, CRLF, leading fences,
/// oversized fences), and refusal when rule or inbox is undeclared.
#[test]
fn inbox_capture_bodies_fences_and_missing_rule_refusals() {
    {
        let (_sandbox, vault, host) = a_schema_vault(
            "host-verbs-inbox",
            RULE_SCHEMA,
            &[("inbox/1999-01-01-4.md", "earlier\n")],
        );
        let _lease = attach::attach_and_wait(&host, vault.name());

        let (at, content) = captured(
            &host,
            &vault,
            fields(vec![("source", AuthoredValue::string("phone"))]),
            "Call Sam.\n",
        );
        assert!(at.starts_with("inbox/") && at.ends_with("-1.md"), "{at}");
        assert_eq!(content, "---\nsource: phone\n---\nCall Sam.\n");

        for body in ["Call Sam.", "Line one.\r\nLine two.\r\n"] {
            let (_, written) = captured(
                &host,
                &vault,
                fields(vec![("source", AuthoredValue::string("phone"))]),
                body,
            );
            assert_eq!(written, format!("---\nsource: phone\n---\n{body}"));
        }

        let oversized = format!(
            "---\nnotes: {}\n---\nBody.\n",
            "x".repeat(norn_text::FRONTMATTER_MAX_BYTES)
        );
        for body in ["---\nstatus: forged\n---\nreal\n", oversized.as_str()] {
            let (_, written) = captured(&host, &vault, ValueMap::default(), body);
            assert_eq!(written, format!("---\n---\n{body}"));
            let document = norn_text::Document::parse(&written);
            assert_eq!(document.frontmatter(), Some(&norn_text::Value::Null));
            assert_eq!(document.body(), body);
        }
    }
    {
        let (_sandbox, vault, host) =
            a_schema_vault("host-verbs-new-no-rule", "version: 1\n", &[("a.md", "a\n")]);
        let _lease = attach::attach_and_wait(&host, vault.name());
        for (subject, words) in [
            (
                NewSubject::by_rule(
                    "meeting",
                    Variables::default(),
                    ValueMap::default(),
                    Some("Agenda.\n".to_string()),
                ),
                "no creation rule `meeting`",
            ),
            (
                NewSubject::inbox(ValueMap::default(), None),
                "no inbox is declared",
            ),
        ] {
            for mode in [ApplyMode::Preview, ApplyMode::Apply] {
                let creating = NewParams::for_subject(address(&vault), mode, subject.clone());
                let refusal = refused(host.new_document(creating));
                assert_eq!(refusal.code(), &ReasonCode::VaultPlanRefused);
                let ErrorDetail::PlanRefused { unresolved, .. } = refusal.detail() else {
                    panic!("unexpected detail: {:?}", refusal.detail());
                };
                assert!(matches!(
                    unresolved[0].operation.kind,
                    OperationKind::CreateByRule { .. }
                ));
                let UnresolvedReason::NoLongerResolves { detail, .. } = &unresolved[0].reason
                else {
                    panic!("unexpected reason: {:?}", unresolved[0].reason);
                };
                assert!(detail.contains(words), "{detail}");
            }
        }
        assert_eq!(read(&vault, "a.md"), "a\n");
    }
}

/// Creation defaults precedence across caller, creation rule, and schema rules;
/// missing required & disagreeing defaults refusals; explicit null preservation
/// across by-rule, inbox capture, and bare-path creation.
#[test]
fn creation_defaults_precedence_conflicts_and_null_preservation() {
    let (_sandbox, vault, host) = a_schema_vault("host-verbs-defaults", DEFAULTS_SCHEMA, &[]);
    let _lease = attach::attach_and_wait(&host, vault.name());

    // Precedence: by-rule, capture, bare path.
    let (plan, _, _) = applied(host.new_document(NewParams::for_subject(
        address(&vault),
        ApplyMode::Apply,
        NewSubject::by_rule(
            "task",
            Variables::default(),
            fields(vec![("title", AuthoredValue::string("Ship it"))]),
            None,
        ),
    )));
    assert_eq!(
        the_create(&plan).1,
        "---\nkind: task\npriority: low\ntitle: Ship it\nowner: nobody\n---\n"
    );

    let (plan, _, _) = applied(host.new_document(NewParams::for_subject(
        address(&vault),
        ApplyMode::Apply,
        NewSubject::inbox(
            fields(vec![
                ("title", AuthoredValue::string("Call Sam")),
                ("owner", AuthoredValue::string("me")),
                ("kind", AuthoredValue::string("task")),
            ]),
            Some("Body.\n".to_string()),
        ),
    )));
    assert_eq!(
        the_create(&plan).1,
        "---\ntitle: Call Sam\nowner: me\nkind: task\npriority: high\n---\nBody.\n"
    );

    applied(host.new_document(NewParams::new(
        address(&vault),
        ApplyMode::Apply,
        path("notes/x.md"),
        "---\ntitle: X  # mine\n---\nBody.\n",
    )));
    assert_eq!(
        read(&vault, "notes/x.md"),
        "---\ntitle: X  # mine\nkind: note\n---\nBody.\n"
    );

    // Missing required field & conflicting defaults.
    let untitled = |mode| NewParams::new(address(&vault), mode, path("notes/miss.md"), "Body.\n");
    let prev = refused(host.new_document(untitled(ApplyMode::Preview)));
    let app = refused(host.new_document(untitled(ApplyMode::Apply)));
    assert_eq!(prev.detail(), app.detail());
    let ErrorDetail::PlanRefused {
        checks, rule_sets, ..
    } = prev.detail()
    else {
        panic!("unexpected detail: {:?}", prev.detail());
    };
    let [RefusedCheck::SchemaViolation { violation, .. }] = checks.as_slice() else {
        panic!("unexpected checks: {checks:?}");
    };
    assert_eq!(
        (violation.kind, violation.target.as_deref()),
        (FindingKind::RequiredMissing, Some("title"))
    );
    assert!(
        rule_sets
            .iter()
            .any(|set| Some(set.id) == violation.rule_set && set.rules == ["every"])
    );

    let conflicting = refused(host.new_document(NewParams::new(
        address(&vault),
        ApplyMode::Apply,
        path("notes/y.md"),
        "---\ntitle: Y\nkind: chore\nflow: steps\n---\n",
    )));
    let ErrorDetail::PlanRefused { unresolved, .. } = conflicting.detail() else {
        panic!("unexpected detail: {:?}", conflicting.detail());
    };
    assert_eq!(
        unresolved[0].reason,
        UnresolvedReason::defaults_conflict(vec![norn_wire::ConflictingDefault::new(
            "status",
            vec![
                norn_wire::DefaultCandidate::new(
                    AuthoredValue::string("done"),
                    ["chores".to_string()]
                ),
                norn_wire::DefaultCandidate::new(
                    AuthoredValue::string("todo"),
                    ["steps".to_string()]
                ),
            ],
        )])
    );

    // Explicit null preserved across by-rule, inbox capture, and bare-path spellings.
    let by_rule_null = a_held_null_refused_then_forced(
        &host,
        &vault,
        |mode| {
            NewParams::for_subject(
                address(&vault),
                mode,
                NewSubject::by_rule(
                    "task",
                    Variables::default(),
                    fields(vec![("priority", AuthoredValue::Null)]),
                    None,
                ),
            )
        },
        "priority",
    );
    assert_eq!(
        by_rule_null,
        "---\nkind: task\npriority: ~\ntitle: A task\nowner: nobody\n---\n"
    );

    let capture_null = a_held_null_refused_then_forced(
        &host,
        &vault,
        |mode| {
            NewParams::for_subject(
                address(&vault),
                mode,
                NewSubject::inbox(
                    fields(vec![
                        ("title", AuthoredValue::string("Call Sam")),
                        ("kind", AuthoredValue::string("task")),
                        ("owner", AuthoredValue::Null),
                    ]),
                    Some("Body.\n".to_string()),
                ),
            )
        },
        "owner",
    );
    assert_eq!(
        capture_null,
        "---\ntitle: Call Sam\nkind: task\nowner: ~\npriority: high\n---\nBody.\n"
    );

    for (at, sent, field, written) in [
        (
            "notes/a.md",
            "---\ntitle: A\nkind: task\npriority: ~\n---\nBody.\n",
            "priority",
            "---\ntitle: A\nkind: task\npriority: ~\nowner: nobody\n---\nBody.\n",
        ),
        (
            "notes/b.md",
            "---\ntitle: B\nkind: task\npriority: ~  # later\n---\nBody.\n",
            "priority",
            "---\ntitle: B\nkind: task\npriority: ~  # later\nowner: nobody\n---\nBody.\n",
        ),
        (
            "notes/c.md",
            "---\ntitle: C\nkind: task\nowner:\n---\nBody.\n",
            "owner",
            "---\ntitle: C\nkind: task\nowner:\npriority: high\n---\nBody.\n",
        ),
    ] {
        let content = a_held_null_refused_then_forced(
            &host,
            &vault,
            |mode| NewParams::new(address(&vault), mode, path(at), sent),
            field,
        );
        assert_eq!(content, written, "{sent:?}");
    }
}

/// Numbered creation races (two previews, foreign writer, directory occupying
/// sequence number and u64::MAX) and unnumbered rule idempotency/conflict.
#[test]
fn creation_numbering_races_foreign_writer_directory_and_unnumbered_rule() {
    let (_sandbox, vault, host) = a_schema_vault("host-verbs-numbering", RULE_SCHEMA, &[]);
    let _lease = attach::attach_and_wait(&host, vault.name());

    // Two previews of NORN-1: first lands, second refuses as drifted, retry takes NORN-2.
    let first =
        previewed(host.new_document(new_task(&vault, ApplyMode::Preview, "T", Some("First.\n"))));
    let second =
        previewed(host.new_document(new_task(&vault, ApplyMode::Preview, "T", Some("Second.\n"))));
    let (at, first_content) = the_create(&first);
    assert_eq!(at, "tasks/NORN-1.md");
    assert_eq!(the_create(&second).0, at);
    applied(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(first),
    )));
    let refusal = refused(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(second),
    )));
    assert_eq!(refusal.code(), &ReasonCode::VaultPlanRefused);
    assert_eq!(read(&vault, &at), first_content);
    let (again, _, _) =
        applied(host.new_document(new_task(&vault, ApplyMode::Apply, "T", Some("Second.\n"))));
    assert_eq!(the_create(&again).0, "tasks/NORN-2.md");

    // Foreign writer taking NORN-3 refuses previewed plan.
    let third = previewed(host.new_document(new_task(&vault, ApplyMode::Preview, "T", None)));
    let (third_at, _) = the_create(&third);
    assert_eq!(third_at, "tasks/NORN-3.md");
    std::fs::write(vault.path().join(&third_at), "foreign\n").expect("foreign write");
    assert_eq!(
        refused(host.apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(third)
        )))
        .code(),
        &ReasonCode::VaultPlanRefused
    );
    assert_eq!(read(&vault, &third_at), "foreign\n");

    // Directory occupying a sequence number and u64::MAX.
    std::fs::create_dir_all(vault.path().join("tasks/NORN-7.md")).expect("make a directory");
    let after_dir = previewed(host.new_document(new_task(&vault, ApplyMode::Preview, "T", None)));
    assert_eq!(the_create(&after_dir).0, "tasks/NORN-8.md");
    std::fs::create_dir_all(vault.path().join("tasks/NORN-18446744073709551615.md"))
        .expect("make max dir");
    let overflow = refused(host.new_document(new_task(&vault, ApplyMode::Preview, "T", None)));
    let ErrorDetail::PlanRefused { unresolved, .. } = overflow.detail() else {
        panic!("unexpected detail: {:?}", overflow.detail());
    };
    let UnresolvedReason::NoLongerResolves { detail, .. } = &unresolved[0].reason else {
        panic!("unexpected reason: {:?}", unresolved[0].reason);
    };
    assert!(detail.contains("tasks/NORN-18446744073709551615.md"));

    // Unnumbered rule (`daily`): lands once, refuses differing content, finds identical.
    let daily = |body: &str| {
        NewParams::for_subject(
            address(&vault),
            ApplyMode::Preview,
            NewSubject::by_rule(
                "daily",
                Variables::default(),
                ValueMap::default(),
                Some(body.to_string()),
            ),
        )
    };
    let d_first = previewed(host.new_document(daily("Notes.\n")));
    let d_same = previewed(host.new_document(daily("Notes.\n")));
    let d_other = previewed(host.new_document(daily("Other.\n")));
    let (d_at, _) = the_create(&d_first);
    assert!(d_at.starts_with("daily/"));
    applied(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(d_first),
    )));
    assert_eq!(
        refused(host.apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(d_other)
        )))
        .code(),
        &ReasonCode::VaultPlanRefused
    );
    let (_, _, targets) = applied(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(d_same),
    )));
    assert_eq!(
        targets,
        vec![AppliedTarget::new(path(&d_at), TargetResult::Found)]
    );
    assert_eq!(read(&vault, &d_at), "Notes.\n");
}

#[test]
fn writers_creating_by_rule_at_once_each_land_their_own_document() {
    const WRITERS: usize = 6;
    let (_sandbox, vault, host) =
        a_schema_vault("host-verbs-new-by-rule-concurrent", RULE_SCHEMA, &[]);
    let _lease = attach::attach_and_wait(&host, vault.name());
    let start = Barrier::new(WRITERS);
    let landed: Vec<(String, String)> = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let (host, vault, start) = (&host, &vault, &start);
                scope.spawn(move || {
                    let body = format!("Writer {writer}.\n");
                    start.wait();
                    let answered = host
                        .new_document(new_task(vault, ApplyMode::Apply, "T", Some(&body)))
                        .expect("an apply is admitted")
                        .wait();
                    match answered {
                        Ok(answer) => {
                            let ApplyReport::Applied { plan, .. } = answer.report else {
                                panic!("an apply answered {:?}", answer.report);
                            };
                            Some(the_create(&plan))
                        }
                        Err(refusal) => {
                            assert_eq!(refusal.code(), &ReasonCode::VaultPlanRefused);
                            None
                        }
                    }
                })
            })
            .collect();
        writers
            .into_iter()
            .filter_map(|writer| writer.join().expect("a writer"))
            .collect()
    });

    let mut names: Vec<&str> = landed.iter().map(|(at, _)| at.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), WRITERS);
    for (at, content) in &landed {
        assert_eq!(&read(&vault, at), content);
    }
    let mut on_disk: Vec<String> = std::fs::read_dir(vault.path().join("tasks"))
        .expect("the tasks folder")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    on_disk.sort_unstable();
    let mut expected: Vec<String> = landed
        .iter()
        .map(|(at, _)| at.trim_start_matches("tasks/").to_string())
        .collect();
    expected.sort_unstable();
    assert_eq!(on_disk, expected);
}

/// `set` schema violations: undeclared tag refusal & forced delta against
/// standing violations, and closed-set violation naming value and rule set.
#[test]
fn set_schema_violations_forced_delta_and_closed_set_rules() {
    {
        let subject = "---\ntags: [project]\n---\n# Subject\n#legacy\n";
        let (_sandbox, vault, host) = a_schema_vault(
            "host-verbs-set-schema",
            TAG_SCHEMA,
            &[("subject.md", subject)],
        );
        let _lease = attach::attach_and_wait(&host, vault.name());
        let before = undeclared_tags_at(&host, &vault, "subject.md");
        assert_eq!(
            before,
            [(
                "subject.md".to_string(),
                FindingKind::UndeclaredTag,
                Some("legacy".to_string())
            )]
        );
        let tagging = |mode, force| {
            SetParams::new(
                address(&vault),
                mode,
                WriteTarget::path(path("subject.md")),
                vec![FieldChange::push("tags", AuthoredValue::string("stray"))],
            )
            .with_force(force)
        };
        let prev = refused(host.set(tagging(ApplyMode::Preview, false)));
        let app = refused(host.set(tagging(ApplyMode::Apply, false)));
        assert_eq!(prev.code(), &ReasonCode::VaultPlanRefused);
        assert_eq!(prev.detail(), app.detail());
        assert_eq!(read(&vault, "subject.md"), subject);

        let answered = host
            .set(tagging(ApplyMode::Apply, true))
            .expect("admitted")
            .wait()
            .expect("forced applies");
        let ApplyReport::Applied { forced, .. } = answered.report else {
            panic!("expected applied");
        };
        let forced_ids: Vec<_> = forced
            .into_iter()
            .map(|v| (v.path.as_str().to_string(), v.kind, v.target))
            .collect();
        let after = undeclared_tags_at(&host, &vault, "subject.md");
        let introduced: Vec<_> = after
            .into_iter()
            .filter(|finding| !before.contains(finding))
            .collect();
        assert_eq!(forced_ids, introduced);
        assert_eq!(forced_ids.len(), 1);
    }
    {
        let subject = "---\ntype: task\nstatus: todo\n---\n# Subject\n";
        let (_sandbox, vault, host) = a_schema_vault(
            "host-verbs-set-closed",
            CLOSED_SCHEMA,
            &[("subject.md", subject)],
        );
        let _lease = attach::attach_and_wait(&host, vault.name());
        let setting = |mode, force| {
            SetParams::new(
                address(&vault),
                mode,
                WriteTarget::path(path("subject.md")),
                vec![FieldChange::set("status", AuthoredValue::string("someday"))],
            )
            .with_force(force)
        };
        let cited = |rule_set: Option<u64>, rule_sets: &[norn_wire::RuleSet]| {
            rule_sets
                .iter()
                .find(|set| Some(set.id) == rule_set)
                .map(|set| set.rules.clone())
        };
        let prev = refused(host.set(setting(ApplyMode::Preview, false)));
        let app = refused(host.set(setting(ApplyMode::Apply, false)));
        assert_eq!(prev.detail(), app.detail());
        let ErrorDetail::PlanRefused {
            checks, rule_sets, ..
        } = prev.detail()
        else {
            panic!("unexpected detail: {:?}", prev.detail());
        };
        let [RefusedCheck::SchemaViolation { violation, .. }] = checks.as_slice() else {
            panic!("unexpected checks: {checks:?}");
        };
        assert_eq!(violation.kind, FindingKind::NotOneOf);
        assert_eq!(violation.target.as_deref(), Some("status"));
        assert_eq!(violation.value.as_ref().map(|h| h.text()), Some("someday"));
        assert_eq!(
            cited(violation.rule_set, rule_sets),
            Some(vec!["tasks".to_string()])
        );

        let answered = host
            .set(setting(ApplyMode::Apply, true))
            .expect("admitted")
            .wait()
            .expect("forced applies");
        let ApplyReport::Applied {
            forced, rule_sets, ..
        } = answered.report
        else {
            panic!("expected applied");
        };
        assert_eq!(forced[0].value, violation.value);
        assert_eq!(
            cited(forced[0].rule_set, &rule_sets),
            Some(vec!["tasks".to_string()])
        );
    }
}

/// Document move cascades wikilinks and markdown links; folder move preserves
/// internal relative links and reports non-document attachments left behind.
#[test]
fn move_document_cascade_and_folder_move_left_behind() {
    let linker = "See [[move-gate-subject]] and [s](move-gate-subject.md).\n";
    let (_sandbox, vault) = a_vault(
        "host-verbs-move",
        &[
            ("move-gate/move-gate-subject.md", "# Subject\n"),
            ("move-gate/linker.md", linker),
            ("move-folder/a.md", "[b](./b.md)\n"),
            ("move-folder/b.md", "# B\n"),
            ("move-folder/diagram.png", "png"),
        ],
    );
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    let moving_doc = |mode| {
        MoveParams::new(
            address(&vault),
            mode,
            MoveSubject::document(
                path("move-gate/move-gate-subject.md"),
                path("move-gate/archive/move-gate-moved.md"),
            ),
        )
    };
    let doc_plan = previewed(host.move_path(moving_doc(ApplyMode::Preview)));
    assert_eq!(read(&vault, "move-gate/linker.md"), linker);
    assert_eq!(
        doc_plan.operations[0].cascade,
        vec![
            LinkRewrite::new(
                path("move-gate/linker.md"),
                LinkFamily::Markdown,
                "move-gate-subject.md",
                "move-gate-moved.md",
            ),
            LinkRewrite::new(
                path("move-gate/linker.md"),
                LinkFamily::Wikilink,
                "move-gate-subject",
                "move-gate-moved",
            ),
        ]
    );
    let (landed, changeset, _) = applied(host.move_path(moving_doc(ApplyMode::Apply)));
    assert_eq!(landed, doc_plan);
    assert_eq!(changeset, ChangesetOutcome::Committed);
    assert_eq!(
        read(&vault, "move-gate/linker.md"),
        "See [[move-gate-moved]] and [s](move-gate-moved.md).\n"
    );
    assert!(!vault.path().join("move-gate/move-gate-subject.md").exists());

    let moving_folder = |mode| {
        MoveParams::new(
            address(&vault),
            mode,
            MoveSubject::folder(
                FolderPath::new("move-folder").expect("a folder path"),
                FolderPath::new("moved/move-folder").expect("a folder path"),
            ),
        )
    };
    let answered = host
        .move_path(moving_folder(ApplyMode::Preview))
        .expect("preview answered")
        .wait()
        .expect("folder move previews");
    let ApplyReport::Previewed {
        plan: folder_plan,
        forecast,
        ..
    } = answered.report
    else {
        panic!("expected preview");
    };
    assert_eq!(
        forecast.left_behind,
        vec![FilePath::new("move-folder/diagram.png").expect("a file path")]
    );
    assert_eq!(folder_plan.operations.len(), 2);
    assert!(
        folder_plan
            .operations
            .iter()
            .all(|op| op.cascade.is_empty())
    );
    let (landed, _, _) = applied(host.move_path(moving_folder(ApplyMode::Apply)));
    assert_eq!(landed, folder_plan);
    assert_eq!(read(&vault, "moved/move-folder/a.md"), "[b](./b.md)\n");
    assert_eq!(read(&vault, "move-folder/diagram.png"), "png");
    assert!(!vault.path().join("move-folder/a.md").exists());
}

/// Plain delete of linked doc refuses naming every holder; delete rewriting
/// links cascades cleanly; delete breaking links advises each and unlinked
/// delete lands cleanly.
#[test]
fn delete_refused_rewriting_and_breaking_links() {
    {
        let (_sandbox, vault) = a_delete_vault("host-verbs-delete-refuse-and-rewrite");
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());

        let prev = refused(host.delete(deleting_the_subject(&vault, ApplyMode::Preview)));
        let app = refused(host.delete(deleting_the_subject(&vault, ApplyMode::Apply)));
        assert_eq!(prev.code(), &ReasonCode::VaultPlanRefused);
        assert_eq!(prev.detail(), app.detail());
        let ErrorDetail::PlanRefused { unresolved, .. } = prev.detail() else {
            panic!("unexpected detail: {:?}", prev.detail());
        };
        assert_eq!(
            unresolved[0].reason,
            UnresolvedReason::has_backlinks(
                vec![path("delete-gate/holder.md"), path("delete-gate/linker.md")],
                3,
            )
        );

        let rewriting = |mode| {
            deleting_the_subject(&vault, mode)
                .rewriting_to(ResolutionTarget::new("delete-gate-target").expect("a target"))
        };
        let plan = previewed(host.delete(rewriting(ApplyMode::Preview)));
        assert_eq!(read(&vault, "delete-gate/linker.md"), DELETE_LINKER);
        assert_eq!(
            plan.operations[0].cascade,
            vec![
                LinkRewrite::new(
                    path("delete-gate/holder.md"),
                    LinkFamily::Wikilink,
                    "delete-gate-subject",
                    "delete-gate-target",
                ),
                LinkRewrite::new(
                    path("delete-gate/linker.md"),
                    LinkFamily::Markdown,
                    "delete-gate-subject.md",
                    "delete-gate-target.md",
                ),
                LinkRewrite::new(
                    path("delete-gate/linker.md"),
                    LinkFamily::Wikilink,
                    "delete-gate-subject",
                    "delete-gate-target",
                ),
            ]
        );
        let (landed, changeset, _) = applied(host.delete(rewriting(ApplyMode::Apply)));
        assert_eq!(landed, plan);
        assert_eq!(changeset, ChangesetOutcome::Committed);
        assert_eq!(
            read(&vault, "delete-gate/linker.md"),
            "See [[delete-gate-target]] and [s](delete-gate-target.md).\n"
        );
        assert_eq!(
            read(&vault, "delete-gate/holder.md"),
            "Also ![[delete-gate-target#Part]].\n"
        );
        assert!(
            !vault
                .path()
                .join("delete-gate/delete-gate-subject.md")
                .exists()
        );
    }
    {
        let (_sandbox, vault) = a_delete_vault("host-verbs-delete-broken");
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let breaking = |mode| deleting_the_subject(&vault, mode).breaking_links();

        let answered = host
            .delete(breaking(ApplyMode::Preview))
            .expect("preview answered")
            .wait()
            .expect("delete previews");
        let ApplyReport::Previewed { plan, forecast, .. } = answered.report else {
            panic!("expected preview");
        };
        let link = |holder: &str, syntax, addr: &str| LinkKey::new(path(holder), syntax, addr);
        assert_eq!(
            forecast.links,
            vec![
                LinkAdvisory::left_broken(link(
                    "delete-gate/holder.md",
                    LinkFamily::Wikilink,
                    "delete-gate-subject"
                )),
                LinkAdvisory::left_broken(link(
                    "delete-gate/linker.md",
                    LinkFamily::Markdown,
                    "delete-gate-subject.md"
                )),
                LinkAdvisory::left_broken(link(
                    "delete-gate/linker.md",
                    LinkFamily::Wikilink,
                    "delete-gate-subject"
                )),
            ]
        );
        let (landed, _, _) = applied(host.delete(breaking(ApplyMode::Apply)));
        assert_eq!(landed, plan);
        assert_eq!(read(&vault, "delete-gate/linker.md"), DELETE_LINKER);

        let (landed, _, targets) = applied(host.delete(DeleteParams::new(
            address(&vault),
            ApplyMode::Apply,
            path("delete-gate/kept/delete-gate-target.md"),
        )));
        assert_eq!(landed.conditions, vec![]);
        assert_eq!(targets.len(), 1);
        assert!(
            !vault
                .path()
                .join("delete-gate/kept/delete-gate-target.md")
                .exists()
        );
    }
}

#[test]
fn a_wikilink_rewrite_previews_its_cascade_then_applies_it() {
    let (_sandbox, vault) = a_vault(
        "host-verbs-rewrite-wikilink",
        &[
            ("rewrite-gate/rewrite-gate-subject.md", "# Subject\n"),
            ("rewrite-gate/kept/rewrite-gate-target.md", "# Target\n"),
            (
                "rewrite-gate/linker.md",
                "See [[rewrite-gate-subject]] and [s](rewrite-gate-subject.md).\n",
            ),
            (
                "rewrite-gate/holder.md",
                "Also ![[rewrite-gate/rewrite-gate-subject#Part]].\n",
            ),
            ("rewrite-gate/x/rewrite-gate-twin.md", "x\n"),
            ("rewrite-gate/y/rewrite-gate-twin.md", "y\n"),
        ],
    );
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let target = |text: &str| ResolutionTarget::new(text).expect("a target");
    let rewriting = |mode| {
        RewriteWikilinkParams::new(
            address(&vault),
            mode,
            target("rewrite-gate-subject"),
            target("rewrite-gate-target"),
        )
    };

    let plan = previewed(host.rewrite_wikilink(rewriting(ApplyMode::Preview)));
    assert_eq!(
        plan.operations[0].cascade,
        vec![
            LinkRewrite::new(
                path("rewrite-gate/holder.md"),
                LinkFamily::Wikilink,
                "rewrite-gate/rewrite-gate-subject",
                "kept/rewrite-gate-target",
            ),
            LinkRewrite::new(
                path("rewrite-gate/linker.md"),
                LinkFamily::Wikilink,
                "rewrite-gate-subject",
                "rewrite-gate-target",
            ),
        ]
    );
    let (landed, changeset, _) = applied(host.rewrite_wikilink(rewriting(ApplyMode::Apply)));
    assert_eq!(landed, plan);
    assert_eq!(changeset, ChangesetOutcome::Committed);
    assert_eq!(
        read(&vault, "rewrite-gate/linker.md"),
        "See [[rewrite-gate-target]] and [s](rewrite-gate-subject.md).\n"
    );
    assert_eq!(
        read(&vault, "rewrite-gate/holder.md"),
        "Also ![[kept/rewrite-gate-target#Part]].\n"
    );

    let twin = |mode| {
        RewriteWikilinkParams::new(
            address(&vault),
            mode,
            target("rewrite-gate-twin"),
            target("rewrite-gate-target"),
        )
    };
    let prev = refused(host.rewrite_wikilink(twin(ApplyMode::Preview)));
    let app = refused(host.rewrite_wikilink(twin(ApplyMode::Apply)));
    assert_eq!(prev.code(), &ReasonCode::VaultPlanRefused);
    assert_eq!(prev.detail(), app.detail());
    let ErrorDetail::PlanRefused { unresolved, .. } = prev.detail() else {
        panic!("unexpected detail: {:?}", prev.detail());
    };
    let UnresolvedReason::AmbiguousTarget { candidates, .. } = &unresolved[0].reason else {
        panic!("unexpected reason: {:?}", unresolved[0].reason);
    };
    assert_eq!(candidates.total(), 2);
}

#[test]
fn a_delete_refilling_its_path_is_refused_for_a_backlink_added_after_its_preview() {
    let (_sandbox, vault) = a_vault(
        "host-verbs-delete-refill",
        &[("delete-refill/delete-refill-subject.md", "# Old\n")],
    );
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let subject = path("delete-refill/delete-refill-subject.md");
    let plan = previewed(host.apply(ApplyParams::new(
        ApplyMode::Preview,
        PlanDocument::operations(AuthoredPlan::new(
            address(&vault),
            vec![
                Operation::new(OperationKind::delete_document(subject.clone())),
                Operation::new(OperationKind::create_document(subject, "# New\n")),
            ],
        )),
    )));
    assert_eq!(plan.conditions, vec![]);

    std::fs::write(
        vault.path().join("delete-refill/linker.md"),
        "[[delete-refill-subject]]\n",
    )
    .expect("another writer links the subject");
    derived(&vault, "delete-refill/linker.md");
    let refusal = refused(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(plan),
    )));
    assert_eq!(refusal.code(), &ReasonCode::VaultPlanRefused);
    let ErrorDetail::PlanRefused { checks, .. } = refusal.detail() else {
        panic!("unexpected detail: {:?}", refusal.detail());
    };
    assert!(matches!(
        &checks[..],
        [RefusedCheck::ConditionUnrecorded { .. }]
    ));
    assert_eq!(
        read(&vault, "delete-refill/delete-refill-subject.md"),
        "# Old\n"
    );
}
