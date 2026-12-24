//! Formatted clock tokens through a host: the one effective locale a plan is
//! written in, the clock and locale read only for what a plan fills, and the
//! bytes a resolved plan lands.

use std::path::Path;

use norn_config::schema::LocalTimestamp;
use norn_host::{ProductionPolicy, ReloadRefusal, SetClock, SetLocale};
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::{
    ApplyMode, ApplyParams, ApplyReport, AuthoredValue, DocumentPath, FieldChange, NewParams,
    NewSubject, OperationKind, PlanDocument, Predicate, RepairParams, ResolvedPlan, SetParams,
    ValueMap, Variables, VaultAddress, WriteTarget,
};

use crate::attach;

/// Rules that write formats, under no `locale`.
const SCHEMA: &str = "version: 1
creatable:
  task:
    target: \"tasks/{{date:YYYY}}/{{date:MMMM | lower}}-{{time:HH:mm | slug}}.md\"
    frontmatter_defaults:
      day: \"{{date:dddd, D MMMM}}\"
      at: \"{{time:HH:mm:ss.SSS Z}}\"
    body: \"{{date:LLLL}}\\n\"
  plain:
    target: \"plain/{{seq}}.md\"
  dated:
    target: \"dated/{{seq}}.md\"
    body: \"{{date}} {{time}}\\n\"
inbox:
  target: \"inbox/{{date:MMM}}-{{seq}}.md\"
rules:
  notes:
    match: { frontmatter: { type: note } }
    required:
      month: { default: \"{{date:MMMM}}\" }
    allowed_paths: { paths: ['notes/**'], route: 'notes/{{date:MMMM}}/' }
";

struct Serving {
    _sandbox: Sandbox,
    vault: attach::Vault,
    host: attach::ServingHost,
    clock: SetClock,
    locale: SetLocale,
}

/// Thursday 1 October 2026 at 09:30:15.045, two hours east.
fn morning() -> LocalTimestamp {
    LocalTimestamp::new(2026, 10, 1, 9, 30, 15, 120)
        .and_then(|read| read.with_millisecond(45))
        .expect("a local time")
}

/// A vault under `schema` served by a host whose locale is named `locale`.
fn serving(label: &str, schema: &str, locale: &str, files: &[(&str, &str)]) -> Serving {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    let at = root.join("vault");
    std::fs::create_dir_all(at.join(".norn")).expect("the control directory");
    std::fs::write(at.join(".norn/schema.yaml"), schema).expect("the schema");
    for (path, text) in files {
        std::fs::write(at.join(path), text).expect("a note");
    }
    let vault = attach::Vault::adopt(&root);
    let clock = SetClock::at(morning());
    let locale = SetLocale::named(locale);
    let policy = ProductionPolicy::new(64, 64).expect("a policy");
    let host = vault.host_composed(policy, |ops| {
        ops.with_clock(clock.clone()).with_locale(locale.clone())
    });
    Serving {
        _sandbox: sandbox,
        vault,
        host,
        clock,
        locale,
    }
}

fn by_rule(serving: &Serving, mode: ApplyMode, rule: &str) -> NewParams {
    NewParams::for_subject(
        VaultAddress::name(serving.vault.name().clone()),
        mode,
        NewSubject::by_rule(
            rule,
            Variables::new(Vec::<(String, String)>::new()).expect("no variables"),
            ValueMap::default(),
            None,
        ),
    )
}

fn planned(answered: Result<norn_host::PendingApply, norn_wire::ErrorEnvelope>) -> ApplyReport {
    answered
        .expect("the verb is answered")
        .wait()
        .expect("the verb answers a report")
        .report
}

fn previewed(serving: &Serving, rule: &str) -> ResolvedPlan {
    match planned(
        serving
            .host
            .new_document(by_rule(serving, ApplyMode::Preview, rule)),
    ) {
        ApplyReport::Previewed { plan, .. } => plan,
        other => panic!("a preview answered {other:?}"),
    }
}

fn the_create(plan: &ResolvedPlan) -> (&str, &str) {
    match &plan.operations[..] {
        [operation] => match &operation.kind {
            OperationKind::CreateDocument { path, content } => (path.as_str(), content),
            other => panic!("a create is planned: {other:?}"),
        },
        other => panic!("one operation is planned: {other:?}"),
    }
}

fn applied(serving: &Serving, plan: ResolvedPlan) {
    let report = planned(serving.host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(plan),
    )));
    assert!(
        matches!(report, ApplyReport::Applied { .. }),
        "the plan lands: {report:?}"
    );
}

fn read(serving: &Serving, at: &str) -> String {
    std::fs::read_to_string(serving.vault.path().join(at)).expect("read a document")
}

const GERMAN: (&str, &str) = (
    "tasks/2026/oktober-09-30.md",
    "---\nday: Donnerstag, 1 Oktober\nat: 09:30:15.045 +02:00\n---\nDonnerstag, 1. Oktober 2026 09:30\n",
);

const FRENCH: (&str, &str) = (
    "tasks/2026/octobre-09-30.md",
    "---\nday: jeudi, 1 octobre\nat: 09:30:15.045 +02:00\n---\njeudi 1 octobre 2026 09:30\n",
);

/// **An applied plan writes what was previewed, though the host's locale
/// changed between**, and a plan reads the locale once however many formats it
/// fills.
#[test]
fn a_locale_changed_after_a_preview_leaves_the_reviewed_path_and_content() {
    let serving = serving("host-locale-preview", SCHEMA, "de_DE.UTF-8", &[]);
    let _lease = attach::attach_and_wait(&serving.host, serving.vault.name());

    let plan = previewed(&serving, "task");
    assert_eq!(the_create(&plan), GERMAN);
    assert_eq!(serving.locale.reads(), 1);

    serving.locale.set("fr_FR.UTF-8");
    assert_eq!(the_create(&previewed(&serving, "task")), FRENCH);

    applied(&serving, plan);
    assert_eq!(read(&serving, GERMAN.0), GERMAN.1);
}

/// **A configured `locale` gives every host the same text**, and no host's is
/// read; without it each writes its own.
#[test]
fn a_configured_locale_is_the_same_on_hosts_with_different_locales() {
    let named = format!("{SCHEMA}locale: fr\n");
    for (label, host) in [
        ("host-locale-named-de", "de_DE"),
        ("host-locale-named-ja", "ja_JP"),
    ] {
        let serving = serving(label, &named, host, &[]);
        let _lease = attach::attach_and_wait(&serving.host, serving.vault.name());
        let plan = previewed(&serving, "task");
        assert_eq!(the_create(&plan), FRENCH, "{host}");
        assert_eq!(serving.locale.reads(), 0, "{host}");
        applied(&serving, plan);
        assert_eq!(read(&serving, FRENCH.0), FRENCH.1);
    }
    for (label, host, expected) in [
        ("host-locale-own-de", "de_DE", GERMAN),
        ("host-locale-own-fr", "fr_FR", FRENCH),
    ] {
        let serving = serving(label, SCHEMA, host, &[]);
        let _lease = attach::attach_and_wait(&serving.host, serving.vault.name());
        assert_eq!(the_create(&previewed(&serving, "task")), expected, "{host}");
    }
}

/// **A plan whose templates read no clock takes no reading**, and only one
/// with a format reads the locale.
#[test]
fn a_creation_reading_no_clock_takes_no_clock_reading_or_locale() {
    let serving = serving("host-clock-unread", SCHEMA, "de_DE", &[]);
    let _lease = attach::attach_and_wait(&serving.host, serving.vault.name());
    for (rule, clock_reads, locale_reads) in [("plain", 0, 0), ("dated", 1, 0), ("task", 1, 1)] {
        let before = (serving.host.read_evidence(), serving.locale.reads());
        previewed(&serving, rule);
        assert_eq!(
            serving.host.read_evidence().since(before.0).clock_reads,
            clock_reads,
            "{rule}"
        );
        assert_eq!(serving.locale.reads() - before.1, locale_reads, "{rule}");
    }
}

/// **A reload naming an unknown `locale` is refused and the schema before it
/// stays.**
#[test]
fn a_reload_naming_an_unknown_locale_keeps_the_previous_schema() {
    let serving = serving(
        "host-locale-reload",
        &format!("{SCHEMA}locale: fr\n"),
        "de_DE",
        &[],
    );
    let _lease = attach::attach_and_wait(&serving.host, serving.vault.name());
    std::fs::write(
        serving.vault.path().join(".norn/schema.yaml"),
        format!("{SCHEMA}locale: fr_FR\n"),
    )
    .expect("rewrite the schema");
    let refused = wait_until(
        "the reload to judge the rewritten schema",
        attach::reload_budget(attach::READY_LIMIT),
        || match serving.host.reload(serving.vault.name()) {
            Err(ReloadRefusal::Unavailable(standing)) => {
                Observed::pending(format!("the entry stands at {standing:?}"))
            }
            answered => Observed::Met(answered.map(|_| ()).err()),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    let refused = format!("{:?}", refused.expect("the reload is refused"));
    assert!(refused.contains("fr_FR"), "{refused}");
    assert_eq!(the_create(&previewed(&serving, "task")), FRENCH);
}

/// **A repair fills a rule's formatted default and route in the plan's one
/// locale.**
#[test]
fn a_repair_writes_a_formatted_default_and_route_in_the_hosts_locale() {
    let serving = serving(
        "host-locale-repair",
        SCHEMA,
        "es_ES",
        &[("a.md", "---\ntype: note\n---\n# A\n")],
    );
    let _lease = attach::attach_and_wait(&serving.host, serving.vault.name());
    let before = serving.locale.reads();
    let repairing = RepairParams::new(
        VaultAddress::name(serving.vault.name().clone()),
        ApplyMode::Preview,
    )
    .with_predicates([Predicate::path("a.md")]);
    let plan = match planned(serving.host.repair(repairing)) {
        ApplyReport::Previewed { plan, .. } => plan,
        other => panic!("a preview answered {other:?}"),
    };
    assert_eq!(serving.locale.reads() - before, 1);
    let written = format!("{:?}", plan.operations);
    assert!(written.contains("octubre"), "{written}");
    assert!(
        plan.operations.iter().any(|operation| matches!(
            &operation.kind,
            OperationKind::MoveDocument { to, .. }
                if *to == DocumentPath::new("notes/octubre/a.md").expect("a path")
        )),
        "{written}"
    );
    serving.clock.set(morning());
    serving.locale.set("de_DE");
    applied(&serving, plan);
    assert!(read(&serving, "notes/octubre/a.md").contains("month: octubre\n"));
}

/// Before ten o'clock in January a padded format spells a number with a
/// leading zero, which other YAML tools read as a number unless it is quoted.
#[test]
fn a_zero_padded_value_is_quoted_in_the_preview_and_the_applied_file() {
    let schema = "version: 1
creatable:
  padded:
    target: \"z/{{seq}}.md\"
    frontmatter_defaults:
      hhmm: \"{{time:HHmm}}\"
      hh: \"{{time:HH}}\"
      month: \"{{date:MM}}\"
";
    let serving = serving("zero-padded", schema, "en", &[]);
    serving
        .clock
        .set(LocalTimestamp::new(2026, 1, 1, 0, 5, 0, 0).expect("a local time"));
    let _lease = attach::attach_and_wait(&serving.host, serving.vault.name());

    let plan = previewed(&serving, "padded");
    let (at, content) = the_create(&plan);
    let (at, content) = (at.to_string(), content.to_string());
    assert_eq!(content, "---\nhhmm: '0005'\nhh: '00'\nmonth: '01'\n---\n");
    applied(&serving, plan);
    assert_eq!(read(&serving, &at), content);

    let set = |mode| {
        SetParams::new(
            VaultAddress::name(serving.vault.name().clone()),
            mode,
            WriteTarget::path(DocumentPath::new(&at).expect("a path")),
            vec![FieldChange::set("code", AuthoredValue::string("007"))],
        )
    };
    let report = planned(serving.host.set(set(ApplyMode::Preview)));
    let ApplyReport::Previewed { plan, .. } = report else {
        panic!("a preview answered {report:?}");
    };
    applied(&serving, plan);
    assert_eq!(
        read(&serving, &at),
        content.replace("month: '01'\n", "month: '01'\ncode: '007'\n")
    );
}

/// Sinhala spells Thursday with a zero-width joiner inside the word.
#[test]
fn a_slugged_name_holding_a_zero_width_joiner_stays_one_word() {
    let schema = "version: 1
creatable:
  day:
    target: \"w/{{date:dddd | slug}}-{{seq}}.md\"
";
    let serving = serving("zero-width-slug", schema, "si", &[]);
    let _lease = attach::attach_and_wait(&serving.host, serving.vault.name());

    let plan = previewed(&serving, "day");
    assert_eq!(
        the_create(&plan).0,
        "w/\u{db6}\u{dca}\u{dbb}\u{dc4}\u{dc3}\u{dca}\u{db4}\u{dad}\u{dd2}\u{db1}\u{dca}\u{daf}\u{dcf}-1.md"
    );
}
