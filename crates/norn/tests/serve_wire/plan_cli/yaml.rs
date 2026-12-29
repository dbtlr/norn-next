//! Operations written in YAML through the shipped CLI: the format a file or a
//! pipe is read as, the same preview and bytes as JSON, and refusals that
//! write nothing.
use super::*;
use norn_testkit::process::{Outcome, Run, RunStatus};
use std::fs;

const YAML: &str = r#"# Close the draft and record how.
plan: operations
vault: {by: name, name: NAME}
operations:
  - kind: set_frontmatter
    fields:
      path: alpha.md
      field: review
      value: {z: 1, a: [2.0, -0.0, 1e3, null, yes, "007"], at: 2026-12-25}
  - kind: set_frontmatter
    fields: {path: alpha.md, field: highest, value: 9223372036854775807}
  - kind: create_document
    fields:
      path: new.md
      content: |
        # New

        - [ ] kept: [[alpha]]
"#;

const JSON: &str = r##"{"plan":"operations","vault":{"by":"name","name":"NAME"},"operations":[
{"kind":"set_frontmatter","fields":{"path":"alpha.md","field":"review",
"value":{"z":1,"a":[2.0,-0.0,1e3,null,"yes","007"],"at":"2026-12-25"}}},
{"kind":"set_frontmatter","fields":{"path":"alpha.md","field":"highest","value":9223372036854775807}},
{"kind":"create_document","fields":{"path":"new.md","content":"# New\n\n- [ ] kept: [[alpha]]\n"}}
]}"##;

/// Run `apply` with `args`, piping the file `stdin` where one is named.
fn apply(fixture: &Fixture, port: u16, args: &[&str], stdin: Option<&str>, exit: i32) -> Outcome {
    let run = match stdin {
        Some(file) => Run::new(&fixture.sandbox, "/bin/sh")
            .args([
                "-c",
                r#"file="$1" norn="$2"; shift 2; "$norn" apply "$@" < "$file""#,
                "sh",
                file,
            ])
            .arg(&fixture.binary),
        None => Run::new(&fixture.sandbox, &fixture.binary).args(["apply"]),
    };
    let output = run
        .args(args)
        .args(["--port", &port.to_string(), "--format", "json"])
        .wait()
        .unwrap();
    assert_eq!(
        output.status,
        RunStatus::Exited(exit),
        "{args:?}: {} {}",
        output.stdout_text(),
        output.stderr_text()
    );
    output
}

pub(super) fn report(output: &Outcome) -> Value {
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["report"].clone()
}

/// Every note of the vault with its bytes.
pub(super) fn contents(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut held: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|at| (at.clone(), fs::read(&at).unwrap()))
        .collect();
    held.sort();
    held
}

#[test]
fn a_file_ending_a_pipe_and_the_override_choose_the_format_of_one_change() {
    let (fixture, served, port, bearer) = host("cli-apply-yaml", "");
    let cwd = fixture.sandbox.work_dir();
    let root = a_vault(&fixture, "notes");
    let twin = a_vault(&fixture, "twin");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    assert_eq!(register(port, &bearer, "twin", &twin).status, 200);
    let yaml = YAML.replace("NAME", "notes");
    let json = JSON.replace("NAME", "notes");
    for (file, text) in [
        ("change.yaml", &yaml),
        ("change.yml", &yaml),
        ("change.txt", &yaml),
        ("change.json", &json),
        ("json-in-a.yaml", &json),
        ("json-in-a.plan", &json),
    ] {
        fs::write(cwd.join(file), text).unwrap();
    }
    let original = contents(&root);
    // An emoji as many JSON writers escape it, which YAML has no way to read.
    let escaped = json.replace("kept:", r"\ud83d\ude00\u2028:");
    fs::write(cwd.join("escaped.json"), &escaped).unwrap();
    fs::write(cwd.join("escaped.yaml"), &escaped).unwrap();
    let raw = json.replace("kept:", "\u{1f600}\u{2028}:");
    fs::write(cwd.join("raw.yaml"), raw).unwrap();
    let previews = ["escaped.json", "escaped.yaml", "raw.yaml"]
        .map(|file| support::unapproved(report(&apply(&fixture, port, &[file], None, 0))));
    assert_eq!(previews[1], previews[0]);
    assert_eq!(previews[2], previews[0]);

    let expected = support::unapproved(report(&apply(&fixture, port, &["change.json"], None, 0)));
    assert_eq!(expected["outcome"], "previewed", "{expected}");
    for (args, stdin) in [
        (&["change.yaml"][..], None),
        (&["change.yml"], None),
        (&["json-in-a.yaml"], None),
        (&["json-in-a.plan"], None),
        (&["change.txt", "--input-format", "yaml"], None),
        (&["json-in-a.yaml", "--input-format", "json"], None),
        (&["--input-format", "yaml"], Some("change.yaml")),
        (&["-", "--input-format", "yaml"], Some("change.yaml")),
        (&["-"], Some("change.json")),
    ] {
        let previewed = support::unapproved(report(&apply(&fixture, port, args, stdin, 0)));
        assert_eq!(previewed, expected, "{args:?} {stdin:?}");
    }
    // What neither the ending nor the override calls YAML is JSON.
    for (args, stdin) in [
        (&["change.txt"][..], None),
        (&["change.yaml", "--input-format", "json"], None),
        (&["-"], Some("change.yaml")),
        (&[], Some("change.yaml")),
    ] {
        let refused = apply(&fixture, port, args, stdin, 2);
        let text = refused.stderr_text();
        assert!(text.contains("Expected one JSON plan document."), "{text}");
    }
    assert_eq!(contents(&root), original);

    // The same operations on a twin vault land the same bytes.
    fs::write(cwd.join("twin.json"), JSON.replace("NAME", "twin")).unwrap();
    apply(&fixture, port, &["twin.json", "--yes"], None, 0);
    apply(&fixture, port, &["change.yaml", "--yes"], None, 0);
    let bytes = |root: &Path| -> Vec<Vec<u8>> {
        contents(root).into_iter().map(|(_, bytes)| bytes).collect()
    };
    assert_eq!(bytes(&root), bytes(&twin));
    assert_ne!(contents(&root), original);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn a_refused_yaml_input_writes_nothing_and_a_preview_is_applied_as_json() {
    let (fixture, served, port, bearer) = host("cli-apply-yaml-refusal", "");
    let cwd = fixture.sandbox.work_dir();
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let yaml = YAML.replace("NAME", "notes");
    let original = contents(&root);
    fs::write(cwd.join("change.yaml"), &yaml).unwrap();
    let preview = report(&apply(&fixture, port, &["change.yaml"], None, 0));
    let plan = serde_json::to_string(&preview["plan"]).unwrap();

    fs::write(cwd.join("resolved.yaml"), &plan).unwrap();
    for (name, text, said) in [
        (
            "two.yaml",
            format!("{yaml}---\n{yaml}"),
            "more than one document",
        ),
        (
            "broken.yaml",
            format!("{yaml}footnote: [\n"),
            "Expected one YAML plan document.",
        ),
        (
            "twice.yaml",
            format!("{yaml}footnote: a\nfootnote: b\n"),
            "written twice",
        ),
        (
            // The library would follow `*note` to the later `&next`.
            "alias.yaml",
            concat!(
                "plan: operations\nvault: {by: name, name: notes}\noperations:\n",
                "- kind: create_document\n",
                "  fields: {path: &old one.md, content: &note other.md}\n",
                "- {kind: create_document, fields: {path: two.md, content: &note beta.md}}\n",
                "- {kind: delete_document, fields: {path: *note}}\n",
                "- {kind: create_document, fields: {path: three.md, content: &next alpha.md}}\n",
            )
            .to_string(),
            "holds an anchor (`&name`)",
        ),
        (
            "tag.yaml",
            yaml.replace("9223372036854775807", "!!binary aGk="),
            "a tag (`!name`)",
        ),
        (
            "separator.yaml",
            yaml.replace("kept:", "kept\u{2028}# lost"),
            "a raw U+2028 on line",
        ),
        (
            "lossy.yaml",
            yaml.replace("9223372036854775807", "9223372036854775808"),
            "signed 64-bit",
        ),
        (
            "resolved.yaml",
            plan.clone(),
            "A resolved plan is not read as YAML. Apply the original JSON preview",
        ),
    ] {
        fs::write(cwd.join(name), text).unwrap();
        let refused = apply(&fixture, port, &[name, "--yes"], None, 2);
        assert!(refused.stdout.is_empty(), "{}", refused.stdout_text());
        let error = refused.stderr_text();
        assert!(error.contains(said), "{name}: {error}");
        assert_eq!(contents(&root), original, "{name}");
    }

    // The preview's plan, kept as JSON, applies as it was answered.
    fs::write(cwd.join("plan.json"), &plan).unwrap();
    let applied = report(&apply(&fixture, port, &["plan.json", "--yes"], None, 0));
    assert_eq!(applied["outcome"], "applied", "{applied}");
    assert_ne!(contents(&root), original);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The deepest value a YAML plan holds is planned and written by the host, in
/// a field and in a condition on one, and one list deeper is refused before
/// anything is sent.
#[test]
fn the_deepest_yaml_value_is_written_and_a_deeper_one_is_refused() {
    let (fixture, served, port, bearer) = host("cli-apply-yaml-depth", "");
    let cwd = fixture.sandbox.work_dir();
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let original = contents(&root);
    let nested = |depth: usize| format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
    let plan = |value: usize, expected: usize| {
        format!(
            "plan: operations\nvault: {{by: name, name: notes}}\noperations:\n\
             - kind: set_frontmatter\n  fields: {{path: alpha.md, field: deep, value: {}}}\n  \
             conditions:\n  - {{condition: expected_value, path: alpha.md, field: other, \
             expect: {{state: present, value: {}}}}}\n",
            nested(value),
            nested(expected)
        )
    };
    fs::write(cwd.join("deeper.yaml"), plan(51, 1)).unwrap();
    let refused = apply(&fixture, port, &["deeper.yaml", "--yes"], None, 2);
    let error = refused.stderr_text();
    assert!(error.contains("nests at most 50 lists and maps"), "{error}");
    assert_eq!(contents(&root), original);

    // A condition that does not hold answers with the plan it was given.
    fs::write(cwd.join("unmet.yaml"), plan(50, 50)).unwrap();
    let unmet = apply(&fixture, port, &["unmet.yaml", "--yes"], None, 22);
    plan_error(&unmet, "vault/plan-refused");
    assert_eq!(contents(&root), original);

    let deepest = plan(50, 1)
        .split("  conditions:")
        .next()
        .unwrap()
        .to_string();
    fs::write(cwd.join("deepest.yaml"), deepest).unwrap();
    let applied = report(&apply(&fixture, port, &["deepest.yaml", "--yes"], None, 0));
    assert_eq!(applied["outcome"], "applied", "{applied}");
    assert_ne!(contents(&root), original);
    assert_eq!(served.terminate().0.code(), Some(0));
}
