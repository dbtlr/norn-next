//! A validation exemption over the CLI and MCP: a template at an exempt
//! path is created and edited without force while it omits a required field,
//! its malformed sibling is still refused and still reported, and a move out
//! of the exempt place — of the template alone or of its folder, previewed
//! or applied — is judged where it lands, refused without changing a file
//! while the destination's requirement is unmet and applied once it is met.
use super::super::read_cli::mcp;
use super::*;
use norn_testkit::process::RunStatus;

use std::collections::BTreeMap;

use norn_testkit::process::{Outcome, Run};

const SCHEMA: &str = "version: 1
paths:
  validation_exempt: [\"templates/**\"]
rules:
  typed:
    match: { frontmatter: { type: [meeting] } }
    required: { status: }
  filed:
    match: { path: \"meetings/**\" }
    required: { date: }
";

/// A template: a meeting with neither required field and a placeholder link.
const TEMPLATE: &str = "---\ntype: meeting\n---\n# {{title}}\n\n[[{{project}}]]\n";

fn exempt_vault(fixture: &Fixture) -> PathBuf {
    let root = fixture.sandbox.work_dir().join("notes");
    for (path, bytes) in [
        (
            "hub.md",
            "# Hub\n\n[[templates/weekly]] [[templates/gone]]\n",
        ),
        (
            "templates/broken.md",
            "---\ntype: meeting\n# never closes\n",
        ),
        ("meetings/kept.md", "---\ndate: 2026-01-01\n---\n# Kept\n"),
        (".norn/schema.yaml", SCHEMA),
    ] {
        let at = root.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }
    root
}

/// The CLI's answer whatever it exits with.
fn run(fixture: &Fixture, port: u16, args: &[&str]) -> Outcome {
    Run::new(&fixture.sandbox, &fixture.binary)
        .args([
            "--port",
            &port.to_string(),
            "--vault",
            "notes",
            "--format",
            "json",
        ])
        .args(args)
        .wait()
        .unwrap()
}

fn succeeds(fixture: &Fixture, port: u16, args: &[&str]) -> Outcome {
    let out = run(fixture, port, args);
    assert_eq!(
        out.status,
        RunStatus::Exited(0),
        "{args:?}: {}{}",
        out.stdout_text(),
        out.stderr_text()
    );
    out
}

/// Every file under `root` but the schema, by vault-relative path.
fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, at: &Path, into: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if !path.ends_with(".norn") {
                    walk(root, &path, into);
                }
            } else {
                let relative = path.strip_prefix(root).unwrap().to_string_lossy();
                into.insert(relative.into_owned(), std::fs::read(&path).unwrap());
            }
        }
    }
    let mut into = BTreeMap::new();
    walk(root, root, &mut into);
    into
}

/// Every surface refuses `cli` and the MCP tool `tool` over `arguments` for
/// a violation of `kind` naming `target`, previewed and applied, and no file
/// changes.
fn refused_everywhere(
    fixture: &Fixture,
    port: u16,
    bearer: &str,
    root: &Path,
    (cli, tool, arguments): (&[&str], &str, &Value),
    (kind, target): (&str, &str),
) {
    let before = files(root);
    for flag in ["--dry-run", "--yes"] {
        let out = run(fixture, port, &[cli, &[flag]].concat());
        assert_eq!(
            out.status,
            RunStatus::Exited(22),
            "{cli:?} {flag}: {}{}",
            out.stdout_text(),
            out.stderr_text()
        );
        let said = out.stderr_text();
        assert!(
            said.contains("vault/plan-refused") && said.contains(kind) && said.contains(target),
            "{cli:?} {flag}: {said}"
        );
    }
    let asked = json!({"action":tool,"arguments":arguments});
    for (tool, arguments) in [("preview", &asked), (tool, arguments)] {
        let answer = mcp(port, bearer, tool, arguments).to_string();
        assert!(
            answer.contains("vault/plan-refused") && answer.contains(kind),
            "{tool}: {answer}"
        );
        assert!(!answer.contains("\"written\""), "{tool}: {answer}");
    }
    assert_eq!(files(root), before, "{cli:?} changed a file");
}

/// The findings `validate` reports for the documents `glob` selects, as
/// `(path, kind)`.
fn validated(fixture: &Fixture, port: u16, glob: &str) -> Vec<(String, String)> {
    let out = run(fixture, port, &["validate", "--path", glob]);
    let answer: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("{}{}", out.stdout_text(), out.stderr_text()));
    let mut found: Vec<(String, String)> = answer["report"]["page"]["rows"]
        .as_array()
        .unwrap_or_else(|| panic!("{answer}"))
        .iter()
        .map(|row| {
            (
                row["path"].as_str().unwrap().to_string(),
                row["kind"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    found.sort();
    found
}

#[test]
fn an_exempt_template_is_written_freely_and_judged_where_it_moves() {
    let (fixture, served, port, bearer) = host("cli-exempt", "");
    let root = exempt_vault(&fixture);
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let notes = address("notes");

    // The same incomplete meeting is refused outside the exempt place, and
    // created inside it on both surfaces without force.
    let out = run(
        &fixture,
        port,
        &[
            "new",
            "notes/weekly.md",
            &format!("--content={TEMPLATE}"),
            "--yes",
        ],
    );
    assert_eq!(out.status, RunStatus::Exited(22), "{}", out.stdout_text());
    assert!(!root.join("notes/weekly.md").exists());
    succeeds(
        &fixture,
        port,
        &[
            "new",
            "templates/weekly.md",
            &format!("--content={TEMPLATE}"),
            "--yes",
        ],
    );
    let made = mcp(
        port,
        &bearer,
        "new",
        &json!({"vault":notes,"path":"templates/daily.md","content":TEMPLATE}),
    );
    assert_eq!(made["report"]["outcome"], "written", "{made}");

    // Editing it keeps the exemption; a write that leaves its frontmatter
    // unread is still refused there.
    succeeds(
        &fixture,
        port,
        &[
            "edit",
            "templates/weekly.md",
            "--replace",
            "{{title}}",
            "--content",
            "{{name}}",
            "--yes",
        ],
    );
    let edited = mcp(
        port,
        &bearer,
        "set",
        &json!({"vault":notes,"path":"templates/daily.md",
            "changes":[{"change":"set","field":"owner","value":"{{owner}}"}]}),
    );
    assert_eq!(edited["report"]["outcome"], "written", "{edited}");
    let out = run(
        &fixture,
        port,
        &[
            "new",
            "templates/unclosed.md",
            "--content=---\ntype: meeting\n# never closes\n",
            "--yes",
        ],
    );
    assert_eq!(out.status, RunStatus::Exited(22), "{}", out.stdout_text());
    assert!(!root.join("templates/unclosed.md").exists());

    // The templates report only what their bytes fail to say; a link to a
    // template is judged from the note that holds it.
    assert_eq!(
        validated(&fixture, port, "templates/**"),
        [(
            "templates/broken.md".to_string(),
            "document/frontmatter-unclosed".to_string()
        )]
    );
    assert_eq!(
        validated(&fixture, port, "hub.md"),
        [("hub.md".to_string(), "link/broken".to_string())]
    );

    // A move out of the exempt place is judged where it lands, alone or
    // with its folder, previewed or applied, and changes nothing.
    refused_everywhere(
        &fixture,
        port,
        &bearer,
        &root,
        (
            &["move", "templates/weekly.md", "meetings/weekly.md"],
            "move",
            &json!({"vault":notes,"from":"templates/weekly.md","to":"meetings/weekly.md"}),
        ),
        ("field/required-missing", "date"),
    );
    refused_everywhere(
        &fixture,
        port,
        &bearer,
        &root,
        (
            &["move", "templates/daily.md", "notes/daily.md"],
            "move",
            &json!({"vault":notes,"from":"templates/daily.md","to":"notes/daily.md"}),
        ),
        ("field/required-missing", "status"),
    );
    std::fs::remove_file(root.join("templates/broken.md")).unwrap();
    refused_everywhere(
        &fixture,
        port,
        &bearer,
        &root,
        (
            &["move", "templates", "meetings/drafts"],
            "move",
            &json!({"vault":notes,"from":"templates","to":"meetings/drafts"}),
        ),
        ("field/required-missing", "date"),
    );

    // Once the requirements are met the same moves apply.
    for template in ["templates/weekly.md", "templates/daily.md"] {
        succeeds(
            &fixture,
            port,
            &[
                "set",
                template,
                "--set",
                "status=planned",
                "--set",
                "date=2026-02-01",
                "--yes",
            ],
        );
    }
    succeeds(
        &fixture,
        port,
        &["move", "templates/weekly.md", "meetings/weekly.md", "--yes"],
    );
    assert!(root.join("meetings/weekly.md").exists());
    let moved = mcp(
        port,
        &bearer,
        "move",
        &json!({"vault":notes,"from":"templates","to":"meetings/drafts"}),
    );
    assert_eq!(moved["report"]["outcome"], "written", "{moved}");
    assert!(root.join("meetings/drafts/daily.md").exists());
    // Judged where they stand now, the placeholder links are reported.
    assert_eq!(
        validated(&fixture, port, "meetings/**"),
        [
            (
                "meetings/drafts/daily.md".to_string(),
                "link/broken".to_string()
            ),
            ("meetings/weekly.md".to_string(), "link/broken".to_string()),
        ]
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// In a vault that reports undeclared tags, a template's tags are judged
/// nowhere while it is exempt, so a move out of the exempt place — alone or
/// with its folder, though no rule reads a document's place — reads the
/// carried bytes and refuses the tag it would introduce.
#[test]
fn a_move_out_of_an_exempt_place_judges_the_tags_it_carries() {
    let (fixture, served, port, bearer) = host("cli-exempt-tags", "");
    let root = fixture.sandbox.work_dir().join("notes");
    for (path, bytes) in [
        ("templates/tagged.md", "# Tagged\n\n#draft and #project\n"),
        (
            ".norn/schema.yaml",
            "version: 1\ntags:\n  declared: [project]\n  undeclared: report\npaths:\n  validation_exempt: [\"templates/**\"]\n",
        ),
    ] {
        let at = root.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let notes = address("notes");
    refused_everywhere(
        &fixture,
        port,
        &bearer,
        &root,
        (
            &["move", "templates/tagged.md", "notes/tagged.md"],
            "move",
            &json!({"vault":notes,"from":"templates/tagged.md","to":"notes/tagged.md"}),
        ),
        ("document/undeclared-tag", "draft"),
    );
    refused_everywhere(
        &fixture,
        port,
        &bearer,
        &root,
        (
            &["move", "templates", "notes/templates"],
            "move",
            &json!({"vault":notes,"from":"templates","to":"notes/templates"}),
        ),
        ("document/undeclared-tag", "draft"),
    );
    succeeds(
        &fixture,
        port,
        &[
            "edit",
            "templates/tagged.md",
            "--replace",
            "#draft and ",
            "--content",
            "",
            "--yes",
        ],
    );
    succeeds(
        &fixture,
        port,
        &["move", "templates", "notes/templates", "--yes"],
    );
    assert!(root.join("notes/templates/tagged.md").exists());
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A template created at an exempt path is written as sent: the rule
/// defaults that would fill a judged document's missing fields are not
/// stamped into it, and rules whose defaults clash over it do not refuse it.
#[test]
fn a_template_created_at_an_exempt_path_takes_no_rule_defaults() {
    let (fixture, served, port, bearer) = host("cli-exempt-defaults", "");
    let root = fixture.sandbox.work_dir().join("notes");
    let schema = "version: 1
paths:
  validation_exempt: [\"templates/**\"]
rules:
  typed:
    match: { frontmatter: { type: [meeting] } }
    required:
      status: { default: todo }
      created: { default: \"{{date}}\" }
  clash:
    match: { frontmatter: { kind: [x] } }
    required:
      status: { default: done }
";
    for (path, bytes) in [("hub.md", "# Hub\n"), (".norn/schema.yaml", schema)] {
        let at = root.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);

    let template = "---\ntype: meeting\n---\n# {{title}}\n";
    let clashing = "---\ntype: meeting\nkind: x\n---\n# {{title}}\n";
    for (path, content) in [
        ("templates/weekly.md", template),
        ("templates/clash.md", clashing),
    ] {
        succeeds(
            &fixture,
            port,
            &["new", path, &format!("--content={content}"), "--yes"],
        );
        assert_eq!(
            std::fs::read_to_string(root.join(path)).unwrap(),
            content,
            "{path} is written as sent"
        );
    }

    // Outside the exempt place the same document still takes its defaults.
    succeeds(
        &fixture,
        port,
        &[
            "new",
            "weekly.md",
            &format!("--content={template}"),
            "--yes",
        ],
    );
    let judged = std::fs::read_to_string(root.join("weekly.md")).unwrap();
    assert!(judged.contains("status: todo"), "{judged}");

    assert_eq!(served.terminate().0.code(), Some(0));
}
