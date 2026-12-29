//! What each option of the command graph does, one spelling per identity, one
//! display source, and the labels a preview carries.
//!
//! **`every_option_names_a_test_that_exercises_it` is the map.** It reads every
//! option the binary's help lists, global or a command's own, and holds each to
//! a named test whose body passes that option. A new option with no entry
//! fails; an entry whose test no longer exists, or no longer passes the option,
//! fails. The tests the map names are earlier tasks' where one already shows
//! the option changing the request or the output, and this file's where none
//! did.
use std::collections::BTreeMap;

use super::cli::cli;
use super::*;
use crate::support::cli_graph::{self, Graph};
use norn_testkit::process::Outcome;

fn json_out(out: &Outcome) -> Value {
    assert!(out.stderr.is_empty(), "{}", out.stderr_text());
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("not JSON: {}", out.stdout_text()))
}

/// Four documents under `lab/`: two drafts and a finished one, one without
/// frontmatter, a link that resolves and one that does not.
fn lab_vault(fixture: &Fixture) -> PathBuf {
    let root = fixture.sandbox.work_dir().join("lab");
    for (path, text) in [
        (
            "projects/alpha.md",
            "---\nstatus: draft\ndue: 2026-01-10\ntags: [work]\n---\n# Alpha\n\nrelease plan, see [[beta]] and [[gone]]\n",
        ),
        (
            "projects/beta.md",
            "---\nstatus: done\ndue: 2026-03-01\ntags: [home]\n---\n# Beta\n\nretro notes\n",
        ),
        (
            "archive/gamma.md",
            "---\nstatus: draft\n---\n# Gamma\n\nplain draft text\n",
        ),
        ("delta.md", "# Delta\n\nno frontmatter\n"),
    ] {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    root
}

/// A host serving `lab`, registered and Ready.
fn lab_host(label: &str) -> (Fixture, Served, u16, String) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = lab_vault(&fixture);
    assert_eq!(register(port, &bearer, "lab", &root).status, 200);
    let body = json!({"vault":address("lab"),"by":[],"predicates":[],"limit":null,"after":null});
    support::eventually("lab to reach Ready", || {
        json_of(&call::<CountParams>(port, &bearer, Verb::Count, &body))["reading"]["trust"]["state"]
            == "ready"
    });
    (fixture, served, port, bearer)
}

/// The rows' paths of a `find` page.
fn found(report: &Value) -> Vec<String> {
    report["report"]["page"]["rows"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|row| row["path"].as_str().unwrap().to_owned())
        .collect()
}

fn with_lab<'a>(command: &'a str, args: &'a [&'a str], tail: &'a [&'a str]) -> Vec<&'a str> {
    let mut all = vec![command, "--vault", "lab"];
    all.extend(args);
    all.extend(tail);
    all
}

/// **Each shared filter option narrows the answer, the same way everywhere.**
/// Every filter, on its own, gives `find` exactly the documents it should and
/// `count` the same number. `--resolves` is `find`'s alone: elsewhere it is a
/// valid request the host cannot satisfy, which is exit 3 and not an empty
/// answer. The same conjunction then narrows `validate` and `search`, and a
/// filter that matches nothing is an empty answer, exit 0.
#[test]
fn every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared() {
    let (fixture, served, port, _bearer) = lab_host("opt-filters");
    let cases: [(&[&str], &[&str]); 18] = [
        (
            &["--eq", "status:draft"],
            &["archive/gamma.md", "projects/alpha.md"],
        ),
        (
            &["--not-eq", "status:draft"],
            &["delta.md", "projects/beta.md"],
        ),
        (
            &["--where", "status=[draft,done]"],
            &["archive/gamma.md", "projects/alpha.md", "projects/beta.md"],
        ),
        (
            &["--has", "due"],
            &["projects/alpha.md", "projects/beta.md"],
        ),
        (&["--missing", "due"], &["archive/gamma.md", "delta.md"]),
        (&["--before", "due:2026-02-01"], &["projects/alpha.md"]),
        (&["--after", "due:2026-02-01"], &["projects/beta.md"]),
        (&["--on", "due:2026-03-01"], &["projects/beta.md"]),
        (&["--starts-with", "tags:wo"], &["projects/alpha.md"]),
        (&["--ends-with", "status:ne"], &["projects/beta.md"]),
        (
            &["--contains", "status:raf"],
            &["archive/gamma.md", "projects/alpha.md"],
        ),
        (&["--matches", "release"], &["projects/alpha.md"]),
        (&["--path", "archive/**"], &["archive/gamma.md"]),
        (&["--tag", "work"], &["projects/alpha.md"]),
        (&["--tag-exact", "work"], &["projects/alpha.md"]),
        (&["--links-to", "beta"], &["projects/alpha.md"]),
        (&["--resolves", "beta"], &["projects/beta.md"]),
        (&["--has-finding", "link/broken"], &["projects/alpha.md"]),
    ];
    let all = found(&json_out(&cli(
        &fixture,
        port,
        &with_lab("find", &[], &["--format", "json"]),
        0,
    )));
    assert_eq!(all.len(), 4);
    for (filter, expected) in cases {
        let answer = json_out(&cli(
            &fixture,
            port,
            &with_lab("find", filter, &["--format", "json"]),
            0,
        ));
        assert_eq!(found(&answer), expected, "find {filter:?}");
        assert_ne!(found(&answer), all, "{filter:?} filtered nothing");
        if filter[0] == "--resolves" {
            // Valid, and not answerable by `count`: unsatisfied, with the
            // total still reported.
            for command in ["count", "validate", "search"] {
                let args: &[&str] = if command == "search" {
                    &["release", "--resolves", "beta"]
                } else {
                    &["--resolves", "beta"]
                };
                let out = cli(
                    &fixture,
                    port,
                    &with_lab(command, args, &["--format", "json"]),
                    3,
                );
                let report = json_out(&out);
                assert!(
                    !report["unsatisfied"].as_array().unwrap().is_empty(),
                    "{command}: {report}"
                );
            }
            continue;
        }
        let counted = json_out(&cli(
            &fixture,
            port,
            &with_lab("count", filter, &["--format", "json"]),
            0,
        ));
        assert_eq!(
            counted["report"]["rows"][0]["count"],
            expected.len(),
            "count {filter:?}"
        );
    }

    // The same conjunction narrows validate and search.
    let narrowed = cli(
        &fixture,
        port,
        &with_lab(
            "validate",
            &["--path", "projects/**", "--tag", "home"],
            &["--format", "json"],
        ),
        0,
    );
    assert!(
        !narrowed.stdout_text().contains("link/broken"),
        "{}",
        narrowed.stdout_text()
    );
    let wider = cli(
        &fixture,
        port,
        &with_lab(
            "validate",
            &["--path", "projects/**", "--tag", "work"],
            &["--format", "json"],
        ),
        0,
    );
    assert!(wider.stdout_text().contains("link/broken"));
    let hit = cli(
        &fixture,
        port,
        &with_lab(
            "search",
            &["release", "--tag", "work"],
            &["--format", "json"],
        ),
        0,
    );
    assert!(hit.stdout_text().contains("projects/alpha.md"));
    let none = cli(
        &fixture,
        port,
        &with_lab(
            "search",
            &["release", "--tag", "home"],
            &["--format", "json"],
        ),
        0,
    );
    assert!(!none.stdout_text().contains("projects/alpha.md"));
    let empty = json_out(&none);
    assert_eq!(
        empty["unsatisfied"],
        json!([]),
        "an empty answer is not unsatisfied"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **Projection, order and page options shape the output.** `--col` and
/// `--all-cols` add what a row carries (`field:` reaches a field named like a
/// built-in); `--sort` and `--desc` order rows; `--limit` bounds the page and
/// the printed cursor, passed back unchanged, continues it with no row twice.
#[test]
fn projection_order_and_page_options_shape_the_rows() {
    let (fixture, served, port, _bearer) = lab_host("opt-shape");
    let rows = |args: &[&str]| -> Vec<Value> {
        let answer = json_out(&cli(
            &fixture,
            port,
            &with_lab("find", args, &["--format", "json"]),
            0,
        ));
        answer["report"]["page"]["rows"].as_array().unwrap().clone()
    };
    let keys = |row: &Value| -> Vec<String> { row.as_object().unwrap().keys().cloned().collect() };

    assert_eq!(keys(&rows(&[])[0]), ["path"]);
    let with_status = &rows(&["--col", "status"])[0];
    assert_eq!(with_status["fields"]["value"]["status"]["raw"], "draft");
    assert!(with_status["fields"]["value"].get("tags").is_none());
    let both = &rows(&["--col", "status", "--col", "field:tags"])[0];
    assert!(both["fields"]["value"].get("tags").is_some(), "{both}");
    let every = rows(&["--all-cols", "--limit", "1"]);
    for column in [
        "fields", "body", "links", "headings", "blocks", "tags", "findings",
    ] {
        assert!(every[0].get(column).is_some(), "--all-cols lacks {column}");
    }

    let paths = |args: &[&str]| -> Vec<String> {
        rows(args)
            .iter()
            .map(|row| row["path"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        paths(&["--desc"]),
        [
            "projects/beta.md",
            "projects/alpha.md",
            "delta.md",
            "archive/gamma.md"
        ]
    );
    assert_eq!(
        paths(&["--has", "due", "--sort", "due"]),
        ["projects/alpha.md", "projects/beta.md"]
    );
    assert_eq!(
        paths(&["--has", "due", "--sort", "due", "--desc"]),
        ["projects/beta.md", "projects/alpha.md"]
    );

    // One page, then the continuation the human output prints.
    let first = cli(&fixture, port, &with_lab("find", &["--limit", "3"], &[]), 0).stdout_text();
    let cursor = first
        .lines()
        .find_map(|line| line.strip_prefix("More rows. Continue with --cursor '"))
        .and_then(|rest| rest.strip_suffix('\''))
        .unwrap_or_else(|| panic!("no continuation: {first}"))
        .to_owned();
    let rest = paths(&["--limit", "3", "--cursor", &cursor]);
    let page = paths(&["--limit", "3"]);
    assert_eq!(page.len(), 3);
    assert_eq!(rest, ["projects/beta.md"], "the last row, once");
    assert!(!page.contains(&rest[0]));
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **The registration options change the registration.** `--schema`,
/// `--watch` and `--root` on `vault register` and `vault set`, and
/// `--default-schema` returning the schema to the vault's own file; each
/// change is what `vault list` then reports.
#[test]
fn registration_options_change_what_the_registry_reports() {
    let (fixture, served, port, _bearer) = host("opt-registry", "");
    let work = fixture.sandbox.work_dir();
    for directory in ["a", "moved"] {
        std::fs::create_dir_all(work.join(directory)).unwrap();
    }
    std::fs::write(work.join("ext.yaml"), "version: 1\n").unwrap();
    let registration = |out: Outcome| json_out(&out)["registration"].clone();

    let made = registration(cli(
        &fixture,
        port,
        &[
            "vault", "register", "a", "--name", "a", "--schema", "ext.yaml", "--watch", "poll",
            "--format", "json",
        ],
        0,
    ));
    assert!(
        made["schema_source"]
            .as_str()
            .unwrap()
            .ends_with("ext.yaml"),
        "{made}"
    );
    assert_eq!(made["poll_backend"], "poll");

    let set = |args: &[&str]| {
        let mut all = vec!["vault", "set", "--vault", "a"];
        all.extend(args);
        all.extend(["--format", "json"]);
        registration(cli(&fixture, port, &all, 0))
    };
    assert_eq!(set(&["--default-schema"])["schema_source"], Value::Null);
    assert!(
        set(&["--schema", "ext.yaml"])["schema_source"]
            .as_str()
            .unwrap()
            .ends_with("ext.yaml")
    );
    // `native` is the default backend, which a registration reports as none.
    assert_eq!(set(&["--watch", "native"])["poll_backend"], Value::Null);
    let moved = set(&["--root", "moved"]);
    assert!(
        moved["root"].as_str().unwrap().ends_with("/moved"),
        "{moved}"
    );

    let listed = json_out(&cli(
        &fixture,
        port,
        &["vault", "list", "--format", "json"],
        0,
    ));
    assert_eq!(
        listed["registrations"],
        json!([moved]),
        "list shows what set last left"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The text of a preview, and its machine form, for each command that writes.
const PREVIEWS: [(&str, &[&str]); 8] = [
    ("new", &["new", "fresh.md", "--content", "# Fresh"]),
    ("set", &["set", "projects/alpha.md", "--set", "status=done"]),
    (
        "edit",
        &[
            "edit",
            "projects/alpha.md",
            "--append-to-section",
            "Alpha",
            "--content",
            "more",
        ],
    ),
    ("move", &["move", "projects/beta.md", "archive/beta.md"]),
    ("delete", &["delete", "archive/gamma.md"]),
    (
        "rewrite-wikilink",
        &["rewrite-wikilink", "gone", "projects/beta"],
    ),
    ("repair", &["repair"]),
    ("init", &["init"]),
];

/// **A preview says it is one, in both channels, and an applied write carries
/// no forecast.** Under `--dry-run` each write command's human output says
/// "Preview" and "Nothing written"; its JSON report's outcome is `previewed`
/// and holds the `forecast`; no file changes. The same change under `--yes`
/// says "Applied", reports `applied` and holds no forecast.
#[test]
fn every_dry_run_labels_its_forecast_and_an_applied_write_carries_none() {
    let (fixture, served, port, _bearer) = lab_host("opt-forecast");
    let root = fixture.sandbox.work_dir().join("lab");
    let before = std::fs::read(root.join("projects/alpha.md")).unwrap();
    for (command, words) in PREVIEWS {
        let mut human = vec![words[0], "--vault", "lab"];
        human.extend(&words[1..]);
        human.push("--dry-run");
        let said = cli(&fixture, port, &human, 0).stdout_text();
        assert!(
            said.contains("Preview") && said.contains("Nothing written"),
            "{command}: {said}"
        );
        human.extend(["--format", "json"]);
        let report = json_out(&cli(&fixture, port, &human, 0));
        assert_eq!(report["report"]["outcome"], "previewed", "{command}");
        assert!(
            report["report"].get("forecast").is_some(),
            "{command}: {report}"
        );
    }
    // An apply of a saved plan labels itself the same way.
    let saved = json_out(&cli(
        &fixture,
        port,
        &[
            "set",
            "--vault",
            "lab",
            "projects/alpha.md",
            "--set",
            "status=done",
            "--dry-run",
            "--format",
            "json",
        ],
        0,
    ));
    let plan = fixture.sandbox.work_dir().join("plan.json");
    std::fs::write(&plan, serde_json::to_vec(&saved["report"]["plan"]).unwrap()).unwrap();
    let said = cli(&fixture, port, &["apply", "plan.json", "--dry-run"], 0).stdout_text();
    assert!(
        said.contains("Preview") && said.contains("Nothing written"),
        "{said}"
    );
    let migrating = cli(
        &fixture,
        port,
        &["vault", "migrate", "--vault", "lab", "--dry-run"],
        0,
    );
    assert!(
        migrating.stdout_text().contains("Nothing written"),
        "{}",
        migrating.stdout_text()
    );
    assert_eq!(
        std::fs::read(root.join("projects/alpha.md")).unwrap(),
        before
    );

    let said = cli(
        &fixture,
        port,
        &[
            "set",
            "--vault",
            "lab",
            "projects/alpha.md",
            "--set",
            "status=done",
            "--yes",
        ],
        0,
    )
    .stdout_text();
    assert!(
        said.contains("Applied") && !said.contains("Nothing written"),
        "{said}"
    );
    let applied = json_out(&cli(
        &fixture,
        port,
        &[
            "set",
            "--vault",
            "lab",
            "projects/beta.md",
            "--set",
            "status=draft",
            "--yes",
            "--format",
            "json",
        ],
        0,
    ));
    assert_eq!(applied["report"]["outcome"], "applied");
    assert!(!applied.to_string().contains("forecast"), "{applied}");
    assert_ne!(
        std::fs::read(root.join("projects/alpha.md")).unwrap(),
        before
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **One spelling per identity.** In machine output the same registration is
/// one object from `vault list`, `vault resolve` and `vault status`; a
/// document's path is the one vault-relative string in a `find` row, a `get`
/// record, a `validate` finding, a `search` hit and a `set` plan; a field is
/// spelled alike in `count`, `find --col`, `get --col` and the `describe`
/// facet; a finding's kind is the word `--kind` and `--has-finding` accept.
#[test]
fn a_vault_a_path_a_field_and_a_kind_are_spelled_one_way_in_every_command() {
    let (fixture, served, port, _bearer) = lab_host("opt-spelling");
    let run = |args: &[&str]| json_out(&cli(&fixture, port, args, 0));

    let registration =
        run(&["vault", "resolve", "-C", "lab", "--format", "json"])["registration"].clone();
    assert_eq!(registration["name"], "lab");
    assert_eq!(
        run(&["vault", "list", "--format", "json"])["registrations"][0],
        registration
    );
    assert_eq!(
        run(&["vault", "status", "--vault", "lab", "--format", "json"])["status"]["registration"],
        registration
    );

    let path = "projects/alpha.md";
    let find = run(&[
        "find",
        "--vault",
        "lab",
        "--eq",
        "status:draft",
        "--format",
        "json",
    ]);
    assert!(found(&find).contains(&path.to_owned()));
    let get = run(&[
        "get",
        "--vault",
        "lab",
        "projects/alpha",
        "--col",
        "status",
        "--format",
        "json",
    ]);
    assert_eq!(get["report"]["document"]["path"], path);
    let finding = run(&[
        "validate",
        "--vault",
        "lab",
        "--kind",
        "link/broken",
        "--format",
        "json",
    ]);
    assert_eq!(finding["report"]["page"]["rows"][0]["path"], path);
    assert_eq!(finding["report"]["page"]["rows"][0]["kind"], "link/broken");
    let linked = run(&[
        "find",
        "--vault",
        "lab",
        "--has-finding",
        "link/broken",
        "--format",
        "json",
    ]);
    assert_eq!(found(&linked), [path]);
    let hits = run(&["search", "--vault", "lab", "release", "--format", "json"]).to_string();
    assert!(hits.contains(path), "{hits}");
    let plan = run(&[
        "set",
        "--vault",
        "lab",
        path,
        "--set",
        "status=done",
        "--dry-run",
        "--format",
        "json",
    ]);
    assert_eq!(
        plan["report"]["plan"]["operations"][0]["fields"]["path"],
        path
    );
    assert_eq!(
        plan["report"]["plan"]["operations"][0]["fields"]["field"],
        "status"
    );

    let groups = run(&[
        "count", "--vault", "lab", "--by", "status", "--format", "json",
    ]);
    assert!(groups["report"]["rows"].to_string().contains("draft"));
    assert_eq!(
        get["report"]["document"]["fields"]["value"]["status"]["raw"],
        "draft"
    );
    let described = run(&[
        "describe",
        "--vault",
        "lab",
        "--facets",
        "observed_field",
        "--format",
        "json",
    ]);
    let facet_keys: Vec<&str> = described["report"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["key"].as_str().unwrap())
        .collect();
    assert!(
        facet_keys.contains(&"status") && facet_keys.contains(&"due"),
        "{facet_keys:?}"
    );

    let human = cli(
        &fixture,
        port,
        &[
            "set",
            "--vault",
            "lab",
            path,
            "--set",
            "status=done",
            "--dry-run",
        ],
        0,
    )
    .stdout_text();
    assert!(
        human.contains(&format!("\"{path}\"")) && human.contains("\"status\""),
        "{human}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Every option description that two commands give must be the same words:
/// the same option is spelled one way in help. The named exceptions are
/// options whose meaning differs by command.
const DESCRIBED_DIFFERENTLY: [&str; 11] = [
    "dry-run", // `vault reload` validates, `vault rebuild` reports; the others preview.
    // `serve --prepare` names a vault; `vault rebuild` gives back an approval.
    "approve-regeneration",
    "set", // `new` fills a rule's field; `set` assigns.
    "set-json",
    "name",    // `init` registers under it; `vault register` names the vault.
    "check",   // `serve` judges the installation; `self-update` reports the update it would make.
    "summary", // `validate` tallies findings by kind; `count` breaks fields down.
    "target",  // `validate` and `repair` name a written link; the installers name a platform.
    "path",    // `audit` names a file or a folder; the filters take a glob.
    "replace", // `edit` replaces text; `audit export` a file.
    "schema",  // `vault register` reads a file instead of the default; `vault set` reads this file.
];

/// **Help spells one thing one way.** Short and long help of every command
/// are printed with no host (they run before any host exists), list the same
/// options, and the short help points to the long; an option shared by
/// commands has one description in all of them.
#[test]
fn help_lists_the_same_options_short_and_long_and_describes_a_shared_option_once() {
    let fixture = Fixture::new("opt-help");
    let graph = Graph::read(&fixture);
    let mut seen: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for (path, facts) in &graph.commands {
        let short_options: Vec<String> = facts
            .short_help
            .lines()
            .skip_while(|line| *line != "OPTIONS")
            .skip(1)
            .take_while(|line| !line.trim().is_empty())
            .filter_map(|line| {
                line.split_whitespace()
                    .find_map(|word| word.strip_prefix("--"))
                    .map(str::to_owned)
            })
            .collect();
        assert_eq!(
            short_options, facts.options,
            "`{path}` -h and --help list different options"
        );
        assert!(
            facts
                .short_help
                .contains(&format!("Run norn {path} --help")),
            "`{path}` -h does not point to --help"
        );
        assert!(
            facts.long_help.starts_with(&format!("norn {path} · ")),
            "`{path}`"
        );
        let accepts_fields = matches!(path.as_str(), "find" | "count" | "search" | "validate");
        assert_eq!(
            facts.long_help.contains("--type=note"),
            accepts_fields,
            "`{path}` must teach shorthand exactly where it works"
        );
        assert!(!facts.long_help.contains("--fields"), "`{path}`");
        for (option, description) in &facts.described {
            if DESCRIBED_DIFFERENTLY.contains(&option.as_str()) {
                continue;
            }
            // The words end with the formats a command takes, and only one
            // whose answer is comparable rows takes the grid.
            let description = match option.as_str() {
                "format" => description
                    .strip_suffix(" records, json, jsonl, table.")
                    .or_else(|| description.strip_suffix(" records, json, jsonl."))
                    .unwrap_or_else(|| panic!("`{path}` offers other formats: {description}")),
                _ => description.as_str(),
            };
            match seen.insert(option, (path, description)) {
                Some((first, text)) if text != description => panic!(
                    "--{option} is described differently by `{first}` ({text}) and `{path}` ({description})"
                ),
                _ => {}
            }
        }
    }
    // A free field such as type is an example, never a declared option.
    for stale in ["fields", "paths", "type"] {
        assert!(
            !graph
                .commands
                .values()
                .any(|c| c.options.iter().any(|o| o == stale)),
            "--{stale}"
        );
        assert!(!graph.globals.iter().any(|o| o == stale));
    }
}

/// The commands that address one registered vault, and so declare `--vault`.
/// `doctor` takes it with `--recover-audit` alone. Every other command selects
/// none: `serve` and `mcp` serve the whole installation, `completions` and `manpage` generate files
/// that cover every vault, `vault register` names a new registration,
/// `vault list` and `vault resolve` read the registry, no vault has the
/// archives `audit archives` and `audit purge` name, the token commands
/// act on the installation's credentials, and the service commands run the
/// channel's one host.
const TAKES_VAULT: [&str; 25] = [
    "apply",
    "audit",
    "audit export",
    "cat",
    "count",
    "delete",
    "describe",
    "doctor",
    "edit",
    "find",
    "get",
    "init",
    "move",
    "new",
    "repair",
    "rewrite-wikilink",
    "search",
    "set",
    "validate",
    "vault migrate",
    "vault rebuild",
    "vault reload",
    "vault set",
    "vault status",
    "vault unregister",
];

/// **Help lists what the command accepts, and `--vault` only where it is
/// accepted.** Every option a command's long help lists, its own or global,
/// parses on that command; `--vault` parses before the command name, after
/// it and attached exactly where both helps list it. A command that takes no
/// `--vault` refuses it with exit 2, naming the command and why, and a
/// command with a machine format refuses it as one line of Loom's error
/// format. Nothing here needs a host: the grammar answers first.
#[test]
fn help_lists_only_options_the_command_accepts_and_vault_only_where_it_selects_one() {
    let fixture = Fixture::new("opt-accepted");
    let graph = Graph::read(&fixture);
    let port = free_port().to_string();
    let mut takes_vault = Vec::new();
    for (path, facts) in &graph.commands {
        let words: Vec<&str> = path.split(' ').collect();
        for option in facts.options.iter().chain(&facts.globals) {
            let spelling = if option.len() == 1 {
                format!("-{option}")
            } else {
                format!("--{option}")
            };
            let mut args = words.clone();
            args.push(&spelling);
            assert!(
                cli_graph::accepts(&fixture, &port, &args, &spelling),
                "`{path}` help lists {spelling}, which the command refuses"
            );
        }

        let leading = [&["--vault", "x"][..], &words].concat();
        let trailing = [&words[..], &["--vault", "x"]].concat();
        let attached = [&words[..], &["--vault=x"]].concat();
        let accepted = cli_graph::accepts(&fixture, &port, &trailing, "--vault");
        assert_eq!(
            cli_graph::accepts(&fixture, &port, &leading, "--vault"),
            accepted,
            "`{path}`: --vault before the command name"
        );
        assert_eq!(
            cli_graph::accepts(&fixture, &port, &attached, "--vault"),
            accepted,
            "`{path}`: --vault=NAME"
        );
        // Between a group and its subcommand: the `vault` group declares a
        // hidden --vault that reaches the subcommands taking one, and `audit`
        // takes one itself. `token` and
        // `service` declare none, so their subcommands all refuse it there.
        if let [group, child] = words.as_slice() {
            let grouped = [*group, "--vault", "x", *child];
            assert_eq!(
                cli_graph::accepts(&fixture, &port, &grouped, "--vault"),
                accepted && matches!(*group, "vault" | "audit"),
                "`{path}`: --vault between the group and the command name"
            );
        }
        let vault = String::from("vault");
        assert_eq!(
            facts.options.contains(&vault),
            accepted,
            "`{path}` --help and the grammar disagree on --vault"
        );
        assert_eq!(
            facts.short_options.contains(&vault),
            accepted,
            "`{path}` -h and the grammar disagree on --vault"
        );
        assert!(!facts.globals.contains(&vault), "`{path}`");
        if accepted {
            takes_vault.push(path.as_str());
            continue;
        }

        let refusal = format!("Command \"{path}\" does not take \"--vault\". ");
        for args in [&leading, &trailing] {
            let out = cli(&fixture, port.parse().unwrap(), args, 2);
            assert!(out.stdout.is_empty(), "{}", out.stdout_text());
            let stderr = out.stderr_text();
            assert!(stderr.contains(&refusal), "{args:?}: {stderr}");
            // The refusal, Loom's pointer to the help, and the reason.
            assert_eq!(stderr.lines().count(), 3, "{args:?}: {stderr}");
        }
        if !facts.options.iter().any(|option| option == "format") {
            continue; // `mcp` declares no result, so it has no machine form.
        }
        for args in [&leading, &attached] {
            let mut args = args.clone();
            args.extend(["--format", "json"]);
            let out = cli(&fixture, port.parse().unwrap(), &args, 2);
            assert!(out.stdout.is_empty(), "{}", out.stdout_text());
            let stderr = out.stderr_text();
            assert_eq!(stderr.lines().count(), 1, "{stderr}");
            let error = &serde_json::from_str::<Value>(&stderr).unwrap()["error"];
            assert_eq!(error["code"], "misplaced-option", "{error}");
            assert_eq!(error["exitCode"], 2, "{error}");
            assert!(
                error["message"].as_str().unwrap().starts_with(&refusal),
                "{error}"
            );
            assert_eq!(error["hints"].as_array().unwrap().len(), 2, "{error}");
        }
    }
    assert_eq!(takes_vault, TAKES_VAULT);
    // The group's own --vault is hidden: neither help page lists it.
    for flag in ["--help", "-h"] {
        let help = cli_graph::help_of(&fixture, &["vault"], flag);
        // The prose may name --vault; no OPTIONS row may.
        assert!(
            !help
                .lines()
                .any(|line| line.trim_start().starts_with("--vault")),
            "vault {flag}: {help}"
        );
    }
}

/// **`vault --vault NAME list` names the commands that do take `--vault`.**
/// The group accepts the option so `vault --vault NAME status` reaches
/// `status`; a subcommand that takes none is refused with exit 2, one line in
/// a machine format, and a hint that says why. The token group declares none, so
/// there the refusal is the group's and carries no reason.
#[test]
fn vault_between_group_and_a_command_without_it_says_which_commands_take_it() {
    let fixture = Fixture::new("opt-group-hint");
    let port = free_port();
    let takers =
        "vault unregister, vault set, vault status, vault reload, vault rebuild, vault migrate";
    for (command, why) in [
        ("list", "vault list lists every registration."),
        (
            "resolve",
            "vault resolve resolves the working directory: use -C DIR to ask about another one.",
        ),
        (
            "register",
            "vault register registers a directory: name the registration with --name.",
        ),
    ] {
        let args = ["vault", "--vault", "x", command];
        let refusal = format!(
            "Command \"vault {command}\" does not take \"--vault\". Commands that take it: {takers}."
        );
        let out = cli(&fixture, port, &args, 2);
        assert!(out.stdout.is_empty(), "{}", out.stdout_text());
        let stderr = out.stderr_text();
        assert!(stderr.contains(&refusal), "{stderr}");
        assert!(stderr.lines().any(|line| line == why), "{stderr}");

        let mut json_args = args.to_vec();
        json_args.extend(["--format", "json"]);
        let out = cli(&fixture, port, &json_args, 2);
        assert!(out.stdout.is_empty(), "{}", out.stdout_text());
        let stderr = out.stderr_text();
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        let error = &serde_json::from_str::<Value>(&stderr).unwrap()["error"];
        assert_eq!(error["code"], "misplaced-option", "{error}");
        assert_eq!(error["exitCode"], 2, "{error}");
        assert_eq!(error["message"], refusal.as_str(), "{error}");
        assert!(
            error["hints"].as_array().unwrap().contains(&why.into()),
            "{error}"
        );
    }
    // No token command takes --vault, and the group declares none: the
    // refusal is the group's.
    let out = cli(&fixture, port, &["token", "--vault", "x", "list"], 2);
    assert!(
        out.stderr_text()
            .contains("Command \"token\" does not take \"--vault\".")
    );
}

/// **`vault --vault NAME status` reaches the vault**, as if written after
/// the command name.
#[test]
fn vault_between_group_and_status_selects_that_registration() {
    let (fixture, served, port, _bearer) = lab_host("opt-group-status");
    let _ = &served;
    let grouped = json_out(&cli(
        &fixture,
        port,
        &["vault", "--vault", "lab", "status", "--format", "json"],
        0,
    ));
    let after = json_out(&cli(
        &fixture,
        port,
        &["vault", "status", "--vault", "lab", "--format", "json"],
        0,
    ));
    assert_eq!(
        grouped["status"]["registration"]["name"], "lab",
        "{grouped}"
    );
    assert_eq!(
        grouped["status"]["registration"],
        after["status"]["registration"]
    );
}

/// **`--vault` selects the same registration wherever it stands.** Before
/// the command name, after it, and attached, on a read and on a write's
/// preview, the answer is the same.
#[test]
fn vault_selects_the_same_registration_before_after_and_attached() {
    let (fixture, served, port, _bearer) = lab_host("opt-vault-position");
    for command in [
        &["find", "--eq", "status:draft", "--format", "json"][..],
        &[
            "set",
            "projects/alpha.md",
            "--set",
            "status=done",
            "--dry-run",
            "--format",
            "json",
        ],
    ] {
        let (name, rest) = command.split_first().unwrap();
        let mut answers = Vec::new();
        for args in [
            [&["--vault", "lab", name][..], rest].concat(),
            [&["--vault=lab", name][..], rest].concat(),
            [&[*name, "--vault", "lab"][..], rest].concat(),
            [&[*name][..], rest, &["--vault=lab"]].concat(),
        ] {
            let mut answer = json_out(&cli(&fixture, port, &args, 0));
            if answer["report"]["outcome"] == "previewed" {
                answer = support::unapproved(answer);
            }
            answers.push((args.clone(), answer));
        }
        let (_, first) = &answers[0];
        for (args, answer) in &answers {
            assert_eq!(answer, first, "{args:?}");
        }
    }
    let rows = &json_out(&cli(
        &fixture,
        port,
        &["--vault", "lab", "find", "--format", "json"],
        0,
    ))["report"]["page"]["rows"];
    assert_eq!(rows.as_array().map(Vec::len), Some(4), "{rows}");
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A read's arguments, the JSON pointer to its rows array, and how a row
/// names itself in the human output.
type Read<'a> = (&'a [&'a str], &'a str, fn(&Value) -> String);

/// **The human view and the machine formats are one report.** For each read
/// the JSON Lines rows are the JSON's rows and its meta line is the JSON less
/// those rows, and every row's identity (path, group, label, name) appears in
/// the human output, which holds no row the report lacks.
#[test]
fn the_human_and_machine_formats_render_one_report() {
    let (fixture, served, port, _bearer) = lab_host("opt-one-source");
    cli(&fixture, port, &["token", "add", "laptop"], 0);
    // (args, JSON pointer to the rows array, how a row names itself)
    let reads: [Read; 5] = [
        (
            &["find", "--vault", "lab", "--limit", "3"],
            "/report/page/rows",
            |row| row["path"].as_str().unwrap().to_owned(),
        ),
        (
            &["count", "--vault", "lab", "--by", "status"],
            "/report/rows",
            |row| match &row["group"][0] {
                member if member["kind"] == "missing" => "(missing)".to_owned(),
                member => member["value"].as_str().unwrap().to_owned(),
            },
        ),
        (
            &["validate", "--vault", "lab"],
            "/report/page/rows",
            |row| row["path"].as_str().unwrap().to_owned(),
        ),
        (&["vault", "list"], "/registrations", |row| {
            row["name"].as_str().unwrap().to_owned()
        }),
        (&["token", "list"], "/tokens", |row| {
            row["label"].as_str().unwrap().to_owned()
        }),
    ];
    for (args, rows_at, identity) in reads {
        let with = |format: &str| {
            let mut all = args.to_vec();
            all.extend(["--format", format]);
            cli(&fixture, port, &all, 0)
        };
        let whole = json_out(&with("json"));
        let rows = whole.pointer(rows_at).unwrap().as_array().unwrap().clone();
        assert!(!rows.is_empty(), "{args:?}");

        let lines: Vec<Value> = with("jsonl")
            .stdout_text()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        if lines.last().is_some_and(|last| last["type"] == "meta") {
            let streamed: Vec<Value> = lines[..lines.len() - 1]
                .iter()
                .map(|l| l["row"].clone())
                .collect();
            assert_eq!(streamed, rows, "{args:?}: jsonl rows");
            // The meta line is the report with its row array left out.
            let (parent, key) = rows_at.rsplit_once('/').unwrap();
            let mut meta = whole.clone();
            meta.pointer_mut(parent)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(key);
            assert_eq!(lines.last().unwrap()["meta"], meta, "{args:?}: jsonl meta");
        } else {
            assert_eq!(
                lines,
                std::slice::from_ref(&whole),
                "{args:?}: a nonpaged report is one line"
            );
        }

        for format in ["records", "table"] {
            let shown = with(format).stdout_text();
            for row in &rows {
                assert!(
                    shown.contains(&identity(row)),
                    "{args:?}: {format} output lacks {row}\n{shown}"
                );
            }
        }
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The option map: each option the graph lists, and the tests whose bodies
/// pass it. See the module documentation.
#[rustfmt::skip]
const OPTION_TESTS: &[(&str, &[&str])] = &[
    ("config", &["endpoint_overrides_only_connect_and_give_a_quoted_start_command"]),
    ("port", &["endpoint_overrides_only_connect_and_give_a_quoted_start_command"]),
    ("check", &["serve_check_refuses_what_serve_refuses", "a_stable_copy_takes_the_newest_stable_release_and_never_a_nightly"]),
    ("channel", &["a_nightly_preference_takes_the_newest_nightly_and_a_newer_stable", "the_stable_return_records_the_preference_and_needs_its_exact_confirmation"]),
    ("prepare", &["a_stopped_channel_is_prepared_under_the_lock_and_nothing_listens"]),
    ("report", &["a_stopped_channel_is_prepared_under_the_lock_and_nothing_listens"]),
    ("allow-offline", &["an_offline_root_needs_approval_on_an_unknown_transition", "offline_roots_and_regeneration_take_distinct_approvals"]),
    ("manifest", &["a_clean_install_puts_the_verified_executable_in_place_with_a_receipt"]),
    ("signature", &["a_clean_install_puts_the_verified_executable_in_place_with_a_receipt"]),
    ("archive", &["a_clean_install_puts_the_verified_executable_in_place_with_a_receipt"]),
    ("release", &["a_clean_install_puts_the_verified_executable_in_place_with_a_receipt"]),
    ("target", &["a_clean_install_puts_the_verified_executable_in_place_with_a_receipt", "findings_are_selected_by_field_and_link_target_alike_on_every_surface"]),
    ("bin-dir", &["a_legacy_copy_is_kept_or_replaced_only_with_consent"]),
    ("replace-unmanaged", &["a_legacy_copy_is_kept_or_replaced_only_with_consent"]),
    ("latest", &["a_downgrade_needs_the_confirmed_latest_stable_return", "a_claimed_latest_stable_is_verified_at_the_origin_before_a_downgrade"]),
    ("confirm-downgrade", &["a_downgrade_needs_the_confirmed_latest_stable_return", "the_stable_return_records_the_preference_and_needs_its_exact_confirmation"]),
    ("github-actions", &["a_later_github_actions_step_resolves_the_installed_copy"]),
    ("audit-detail", &["audit_settings_are_set_shown_and_refused_whole"]),
    ("audit-max-age", &["audit_settings_are_set_shown_and_refused_whole"]),
    ("history", &["a_history_outlives_its_index_its_host_and_its_vaults_name"]),
    ("since", &["every_surface_answers_the_same_selection"]),
    ("until", &["every_surface_answers_the_same_selection"]),
    ("record", &["every_surface_answers_the_same_selection"]),
    ("outcome", &["every_surface_answers_the_same_selection"]),
    ("output", &["a_failed_export_leaves_the_history_and_no_file"]),
    ("recover-audit", &["an_operator_recovers_a_history_or_approves_a_new_one"]),
    ("start-new", &["an_operator_recovers_a_history_or_approves_a_new_one"]),
    ("approve", &["an_operator_recovers_a_history_or_approves_a_new_one", "an_operator_lists_archives_and_purges_one"]),
    ("approve-regeneration", &["the_preparation_flags_are_refused_outside_their_mode", "a_withheld_vault_recovers_through_the_approval_its_preview_printed"]),
    ("vault", &["named_count_reads_one_page_through_the_verified_host", "vault_selects_the_same_registration_before_after_and_attached"]),
    ("C", &["the_working_directory_selects_the_most_specific_registration"]),
    ("timeout", &["a_token_change_past_its_deadline_exits_7_and_is_not_replayed"]),
    ("no-input", &["explicit_modes_ci_and_no_input_never_prompt_and_a_no_op_needs_no_approval"]),
    ("help", &["bad_read_syntax_exits_two_before_any_dispatch_and_help_needs_no_host"]),
    ("version", &["version_reports_the_build_without_a_host_or_settings"]),
    ("eq", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("not-eq", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("where", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("has", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("missing", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("before", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("after", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("on", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("starts-with", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("ends-with", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("contains", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("matches", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("path", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("tag", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("tag-exact", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared", "a_tag_filter_keeps_one_set_of_notes_on_every_surface"]),
    ("links-to", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("resolves", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("has-finding", &["every_shared_filter_option_narrows_the_answer_and_the_grammar_is_shared"]),
    ("col", &["projection_order_and_page_options_shape_the_rows"]),
    ("all-cols", &["projection_order_and_page_options_shape_the_rows"]),
    ("sort", &["projection_order_and_page_options_shape_the_rows"]),
    ("desc", &["projection_order_and_page_options_shape_the_rows"]),
    ("limit", &["projection_order_and_page_options_shape_the_rows"]),
    ("cursor", &["projection_order_and_page_options_shape_the_rows"]),
    ("format", &["the_human_and_machine_formats_render_one_report"]),
    ("by", &["named_count_reads_one_page_through_the_verified_host"]),
    ("collection", &["pages_carry_complete_metadata_and_report_a_moved_continuation"]),
    ("facets", &["find_get_describe_and_count_match_the_native_and_mcp_answers"]),
    ("mode", &["search_pages_end_with_metadata_and_report_unsatisfied_parts_and_refusals"]),
    ("no-lexical", &["search_pages_end_with_metadata_and_report_unsatisfied_parts_and_refusals"]),
    ("no-vector", &["search_matches_the_native_and_mcp_answers_and_explains_only_on_request"]),
    ("min-score", &["search_matches_the_native_and_mcp_answers_and_explains_only_on_request"]),
    ("explain", &["search_matches_the_native_and_mcp_answers_and_explains_only_on_request"]),
    ("kind", &["the_filtered_verdict_decides_exits_zero_three_and_four_with_both_facts_kept"]),
    ("field", &["findings_are_selected_by_field_and_link_target_alike_on_every_surface"]),
    ("severity", &["the_filtered_verdict_decides_exits_zero_three_and_four_with_both_facts_kept", "a_severity_selects_itself_alone_on_every_surface"]),
    ("rule", &["the_filtered_verdict_decides_exits_zero_three_and_four_with_both_facts_kept"]),
    ("summary", &["the_filtered_verdict_decides_exits_zero_three_and_four_with_both_facts_kept", "a_summary_answers_every_number_alike_on_every_surface"]),
    ("dry-run", &["explicit_modes_ci_and_no_input_never_prompt_and_a_no_op_needs_no_approval", "every_dry_run_labels_its_forecast_and_an_applied_write_carries_none"]),
    ("yes", &["explicit_modes_ci_and_no_input_never_prompt_and_a_no_op_needs_no_approval", "every_dry_run_labels_its_forecast_and_an_applied_write_carries_none"]),
    ("condition", &["author_conditions_are_host_checks_and_bad_input_stops_before_dispatch"]),
    ("force", &["a_refusal_keeps_the_native_checks_and_a_force_preview_warns_without_writing"]),
    ("content", &["piped_new_is_explicit_and_preserves_document_bytes"]),
    ("stdin", &["piped_new_is_explicit_and_preserves_document_bytes"]),
    ("as", &["new_leaves_rule_expansion_and_inbox_capture_to_the_host"]),
    ("var", &["new_leaves_rule_expansion_and_inbox_capture_to_the_host"]),
    ("section", &["named_sections_answer_alike_on_every_surface"]),
    ("set", &["direct_set_sends_one_write_and_keeps_text_and_json_distinct"]),
    ("set-json", &["direct_set_sends_one_write_and_keeps_text_and_json_distinct"]),
    ("push", &["direct_set_sends_one_write_and_keeps_text_and_json_distinct"]),
    ("pop", &["direct_set_sends_one_write_and_keeps_text_and_json_distinct"]),
    ("remove", &["direct_set_sends_one_write_and_keeps_text_and_json_distinct"]),
    ("replace", &["single_edit_flags_match_native_edits_and_stdin_keeps_the_frontmatter"]),
    ("replace-body", &["single_edit_flags_match_native_edits_and_stdin_keeps_the_frontmatter"]),
    ("replace-section", &["single_edit_flags_match_native_edits_and_stdin_keeps_the_frontmatter"]),
    ("append-to-section", &["single_edit_flags_match_native_edits_and_stdin_keeps_the_frontmatter"]),
    ("delete-section", &["single_edit_flags_match_native_edits_and_stdin_keeps_the_frontmatter"]),
    ("insert-before-heading", &["single_edit_flags_match_native_edits_and_stdin_keeps_the_frontmatter"]),
    ("insert-after-heading", &["single_edit_flags_match_native_edits_and_stdin_keeps_the_frontmatter"]),
    ("edit", &["edit_composes_in_order_and_shows_each_operation_before_approval"]),
    ("input-format", &["a_file_ending_a_pipe_and_the_override_choose_the_format_of_one_change"]),
    ("rewrite-to", &["delete_refuses_backlinks_until_the_caller_chooses_their_fate"]),
    ("allow-broken-links", &["delete_refuses_backlinks_until_the_caller_chooses_their_fate"]),
    ("threshold", &["one_repair_batch_keeps_whole_documents_and_the_native_continuation"]),
    ("name", &["yes_registers_the_suggestion_or_the_exact_name_then_initializes_it", "registry_commands_round_trip_and_keep_name_refusals_typed"]),
    ("keep-state", &["registry_commands_round_trip_and_keep_name_refusals_typed"]),
    ("no-start", &["no_start_installs_and_enables_without_a_process_or_a_token"]),
    ("schema", &["registration_options_change_what_the_registry_reports"]),
    ("default-schema", &["registration_options_change_what_the_registry_reports"]),
    ("watch", &["registration_options_change_what_the_registry_reports"]),
    ("root", &["registration_options_change_what_the_registry_reports"]),
];

/// Every `.rs` file under `dir`, with its text.
fn sources_under(dir: &Path, into: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources_under(&path, into);
        } else if path.extension().is_some_and(|e| e == "rs") {
            into.push(std::fs::read_to_string(&path).unwrap());
        }
    }
}

/// The text of the function `name`, from its signature to its closing brace.
fn body_of<'a>(sources: &'a [String], name: &str) -> Option<&'a str> {
    let signature = format!("fn {name}(");
    sources.iter().find_map(|source| {
        let start = source.find(&signature)?;
        let line_start = source[..start].rfind('\n').map_or(0, |i| i + 1);
        let indent = &source[line_start..start]
            .chars()
            .take_while(|c| *c == ' ')
            .collect::<String>();
        let rest = &source[start..];
        let end = rest.find(&format!("\n{indent}}}\n")).unwrap_or(rest.len());
        Some(&rest[..end])
    })
}

/// Whether `body` passes `option` as a word of its own: `--eq`, `--eq=x`, and
/// not `--eq-more`; a short option as `"-C"`.
fn passes(body: &str, option: &str) -> bool {
    if option.len() == 1 {
        return body.contains(&format!("\"-{option}\""));
    }
    let flag = format!("--{option}");
    body.match_indices(&flag).any(|(at, _)| {
        !body[at + flag.len()..]
            .chars()
            .next()
            .is_some_and(|next| next.is_ascii_alphanumeric() || next == '-' || next == '_')
    })
}

/// **Every option name has a test that passes it.** The options the binary's
/// help lists are exactly the option names the map holds, and each named test
/// exists and passes its option. The map is by name, not by command: an
/// option that means something else on one command, as `--dry-run` does on
/// `vault reload` and `--limit` on `repair`, is not mapped a second time.
#[test]
fn every_option_names_a_test_that_exercises_it() {
    let fixture = Fixture::new("opt-map");
    let graph = Graph::read(&fixture);
    let mut listed: Vec<String> = graph.globals.clone();
    for facts in graph.commands.values() {
        listed.extend(facts.options.iter().cloned());
    }
    listed.sort();
    listed.dedup();
    let mut mapped: Vec<String> = OPTION_TESTS
        .iter()
        .map(|(option, _)| (*option).to_owned())
        .collect();
    mapped.sort();
    assert_eq!(listed, mapped, "an option has no test, or a test no option");

    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut sources = Vec::new();
    sources_under(&tests, &mut sources);
    sources_under(&tests.join("../../norn-client/src"), &mut sources);
    for (option, names) in OPTION_TESTS {
        for name in *names {
            let body = body_of(&sources, name)
                .unwrap_or_else(|| panic!("--{option}: there is no test `{name}`"));
            assert!(
                passes(body, option),
                "--{option}: `{name}` does not pass it"
            );
        }
    }
}
