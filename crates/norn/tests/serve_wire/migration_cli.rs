//! The guide for a vault that moves from legacy Norn, walked as it is written.
//!
//! Each case takes the guide's own `sh`, `yaml` and `json` blocks, runs them on
//! a disposable vault that matches the guide's tables, and compares what is
//! printed with the `text` block the guide shows. A block that no case takes
//! fails too, so an example cannot stand in the guide untested. The scripts use
//! `jq`, which the guide asks its reader for.
use super::read_cli::mcp;
use super::*;
use norn_testkit::process::{Outcome, Run, RunStatus};
use std::os::unix::fs::PermissionsExt;

const GUIDE: &str = "docs/migration.md";
const CLI_GUIDE: &str = "docs/cli.md";
const WORD_SEARCH: &str = "Search for words and prefixes";

/// Every section of the guide that holds a block, each walked by one case.
const WALKED: [&str; 17] = [
    "Work on a disposable copy",
    "See what an unconverted copy does",
    "Convert the rules",
    "Give each field name one type",
    "Check the converted copy",
    "Move a template out of its folder",
    "Select the vault by name or directory",
    "Replace `--text`",
    "Replace `--not-in`",
    "Check filters on a tag",
    "Check filters on severity",
    "Extract paths",
    "Read skipped findings",
    "Convert links that use an alias",
    "Create notes from an inbox",
    "Write saved plans again",
    "Repair with an approval",
];

/// A fenced block: its language and its text.
#[derive(Clone, Debug)]
struct Block {
    info: String,
    text: String,
}

fn document(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// Each heading of `markdown` with the blocks directly under it.
fn sections(markdown: &str) -> Vec<(String, Vec<Block>)> {
    let mut found: Vec<(String, Vec<Block>)> = Vec::new();
    let mut open: Option<Block> = None;
    for line in markdown.lines() {
        if let Some(block) = open.as_mut() {
            if line == "```" {
                found.last_mut().unwrap().1.push(open.take().unwrap());
            } else {
                block.text.push_str(line);
                block.text.push('\n');
            }
        } else if let Some(info) = line.strip_prefix("```") {
            open = Some(Block {
                info: info.to_owned(),
                text: String::new(),
            });
        } else if line.starts_with('#') {
            found.push((line.trim_start_matches('#').trim().to_owned(), Vec::new()));
        }
    }
    assert!(open.is_none(), "a block is never closed");
    found
}

fn write(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

/// Every file under `root` with its bytes.
fn files(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                found.push((path, bytes));
            }
        }
    }
    found.sort();
    found
}

fn lines(text: &str) -> Vec<&str> {
    text.lines().collect()
}

/// What `find` prints for the notes at `paths` where no column is asked for.
fn found(paths: &[&str]) -> String {
    let records: String = paths
        .iter()
        .map(|path| format!("path  {path}\n\n"))
        .collect();
    match paths.len() {
        1 => format!("{records}1 record\n"),
        count => format!("{records}{count} records\n"),
    }
}

/// One case's host, its vault at the place the guide names, and the blocks of
/// the sections it walks that it has not taken yet.
struct Walk {
    fixture: Fixture,
    served: Served,
    port: u16,
    bearer: String,
    home: PathBuf,
    root: PathBuf,
    guide: String,
    blocks: std::collections::VecDeque<Block>,
}

impl Walk {
    fn new(label: &str, guide: &str, headings: &[&str]) -> Walk {
        let fixture = Fixture::new(label);
        let port = free_port();
        fixture.write_settings(&format!("[endpoint]\nport = {port}\n"));
        let (served, bearer) = fixture.serve_on(port);
        let home = PathBuf::from(&fixture.sandbox.environment()["HOME"]);
        let root = home.join("norn-next/notes");
        let guide = document(guide);
        let all = sections(&guide);
        let mut blocks = std::collections::VecDeque::new();
        for heading in headings {
            let mut under = all.iter().filter(|(name, _)| name == heading);
            let (_, found) = under.next().unwrap_or_else(|| panic!("no `{heading}`"));
            assert!(under.next().is_none(), "`{heading}` stands twice");
            blocks.extend(found.iter().cloned());
        }
        Walk {
            fixture,
            served,
            port,
            bearer,
            home,
            root,
            guide,
            blocks,
        }
    }

    /// A walk whose vault, registered as `notes`, holds `files`. It has been read
    /// once, as a reader's has by then, so a schema written later needs a reload.
    fn over(label: &str, guide: &str, headings: &[&str], files: &[(&str, &str)]) -> Walk {
        let walk = Walk::new(label, guide, headings);
        std::fs::create_dir_all(&walk.root).unwrap();
        write(&walk.root, files);
        let reply = register(walk.port, &walk.bearer, "notes", &walk.root);
        assert_eq!(reply.status, 200, "{}", reply.body_text());
        walk.shell("norn --vault notes find", 0);
        walk
    }

    fn take(&mut self, info: &str) -> String {
        let block = self.blocks.pop_front().expect("the guide shows a block");
        assert_eq!(block.info, info, "{}", block.text);
        block.text
    }

    /// Runs `script` as a reader's shell would, with this build's `norn` first
    /// on the path, and answers what it left.
    fn shell_with(&self, first: Option<&Path>, script: &str, exit: i32) -> Outcome {
        let bin = self.fixture.binary.parent().unwrap().display();
        let inherited = self.fixture.sandbox.environment()["PATH"].clone();
        let mut path = format!("{bin}:{}", inherited.to_string_lossy());
        if let Some(first) = first {
            path = format!("{}:{path}", first.display());
        }
        let out = Run::new(&self.fixture.sandbox, "/bin/sh")
            .env("PATH", path)
            .args(["-c", script])
            .wait()
            .unwrap();
        assert_eq!(
            out.status,
            RunStatus::Exited(exit),
            "{script}\n{}\n{}",
            out.stdout_text(),
            out.stderr_text()
        );
        out
    }

    fn shell(&self, script: &str, exit: i32) -> String {
        self.shell_with(None, script, exit).stdout_text()
    }

    /// Runs the guide's next `sh` block. Where the guide shows its output, that
    /// is exactly what it prints.
    fn run(&mut self, exit: i32) -> String {
        let script = self.take("sh");
        let printed = self.shell(&script, exit);
        if self.blocks.front().is_some_and(|b| b.info == "text") {
            assert_eq!(printed, self.take("text"), "{script}");
        }
        printed
    }

    /// Runs a command the guide gives inside a sentence, with `more` after it.
    fn inline(&self, command: &str, more: &str, exit: i32) -> String {
        let flat = self.guide.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains(&format!("`{command}`")),
            "the guide gives no `{command}`"
        );
        self.shell(&format!("{command} {more}"), exit)
    }

    /// Writes the guide's next `yaml` block as the vault's schema.
    fn write_schema(&mut self) {
        let schema = self.take("yaml");
        write(&self.root, &[(".norn/schema.yaml", &schema)]);
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.root.join(path)).unwrap()
    }

    fn json(&self, command: &str, exit: i32) -> Value {
        serde_json::from_str(&self.shell(command, exit)).unwrap()
    }

    /// Waits until the vault answers `find` with exactly `count` of `filter`.
    fn settled(&self, filter: &str, count: usize) {
        support::eventually("the edit to be indexed", || {
            // Exit 3 is a filter that names a note or a field not indexed yet.
            let find = format!("norn --vault notes find {filter} --limit 1024 --format json");
            let found = self.json(&format!("{find} || [ $? -eq 3 ]"), 0);
            found["unsatisfied"] == json!([])
                && found["report"]["page"]["rows"].as_array().unwrap().len() == count
        });
    }

    fn finish(self) {
        assert!(self.blocks.is_empty(), "not walked: {:?}", self.blocks);
        assert_eq!(self.served.terminate().0.code(), Some(0));
    }
}

/// **No example of the guide is left out of the walks.**
#[test]
fn every_block_of_the_migration_guide_belongs_to_a_section_a_case_walks() {
    let guide = document(GUIDE);
    let mut walked = WALKED.to_vec();
    walked.sort_unstable();
    let mut with_blocks: Vec<_> = sections(&guide)
        .into_iter()
        .filter(|(_, blocks)| !blocks.is_empty())
        .map(|(name, _)| name)
        .collect();
    with_blocks.sort_unstable();
    assert_eq!(with_blocks, walked);
}

/// Legacy settings. This build opens the file only where a case registers it as
/// the vault's schema, which it must not be a valid one for.
const LEGACY: &str = "files:\n  ignore: [\"archive/**\"]\nvalidate:\n  ignore: [\"templates/**\"]\n\
    links:\n  alias_field: aliases\n";

const VAULT: [(&str, &str); 6] = [
    (".norn/config.yaml", LEGACY),
    ("archive/old.md", "---\ntype: meeting\n---\n# Old\n"),
    (
        "meetings/kickoff.md",
        "---\ntype: meeting\ndate: 2026-03-02\nproject: \"[[plan]]\"\n---\n# Kickoff\n",
    ),
    (
        "meetings/review.md",
        "---\ntype: meeting\nproject: \"[[plan]]\"\n---\n# Review\n",
    ),
    (
        "projects/plan.md",
        "---\ntype: project\nstatus: draft\n---\n# Plan\n",
    ),
    (
        "templates/meeting.md",
        "---\ntype: meeting\n---\n# {{title}}\n",
    ),
];

/// **The guide's main walk**: a copy with legacy settings alone is served
/// without any of them, and the converted copy excludes, exempts and judges as
/// the guide says. The legacy file is never written.
#[test]
fn a_legacy_only_copy_applies_no_rule_and_the_converted_copy_applies_each() {
    let mut walk = Walk::new(
        "migrate-convert",
        GUIDE,
        &[
            "Work on a disposable copy",
            "See what an unconverted copy does",
            "Convert the rules",
            "Check the converted copy",
            "Move a template out of its folder",
        ],
    );
    // The reader's vault is reached through a link, as in a synced folder.
    let original = walk.home.join("synced/vault");
    write(&original, &VAULT);
    let before = files(&original);
    std::os::unix::fs::symlink(&original, walk.home.join("notes")).unwrap();
    walk.run(0);
    let mode = std::fs::metadata(&walk.root).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "other users can enter the copy");
    let listed = walk.run(0);
    assert!(listed.contains("norn-next/notes"), "{listed}");
    assert!(
        !listed.contains(original.to_str().unwrap()),
        "the copy is the real vault"
    );

    // Nothing has read the vault yet, so no reload is possible.
    walk.shell("norn --vault notes vault reload", 24);
    let checked = walk.json("norn serve --check --format json", 0);
    assert_eq!(
        checked["registrations"][0]["compatibility"],
        "lossless_work"
    );
    walk.run(0);
    walk.run(0);
    walk.run(0);
    let checked = walk.json("norn serve --check --format json", 0);
    assert_eq!(checked["registrations"][0]["compatibility"], "compatible");
    assert_eq!(checked["registrations"][0]["findings"], json!([]));
    let status = walk.inline("norn vault status --vault notes", "", 0);
    assert!(status.contains("The vault has no schema"), "{status}");
    assert!(!status.contains("config.yaml"), "{status}");

    // The starter silences that warning and declares nothing.
    walk.inline("norn --vault notes init", "--yes", 0);
    let starter = walk.read(".norn/schema.yaml");
    let declared: Vec<_> = lines(&starter)
        .into_iter()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    assert_eq!(declared, ["version: 1"]);
    let status = walk.shell("norn vault status --vault notes", 0);
    assert!(!status.contains("Warning"), "{status}");
    walk.shell("norn --vault notes validate", 0);

    walk.write_schema();
    walk.run(0);
    walk.run(0);
    walk.run(0);
    walk.run(4);
    walk.run(0);
    let meetings = walk.shell(
        "norn --vault notes set --eq type:meeting --path 'meetings/**' --set reviewed=no --dry-run",
        0,
    );
    assert!(meetings.ends_with("\n2 changes\n"), "{meetings}");

    // A write that adds a violation is refused, and one that adds none is not.
    walk.shell(
        "norn --vault notes set projects/plan.md --set type=meeting --dry-run",
        22,
    );
    walk.shell(
        "norn --vault notes set meetings/review.md --set color=red --dry-run",
        0,
    );
    // A link to a note of the wrong type is reported, and never refused.
    walk.shell(
        "norn --vault notes set meetings/kickoff.md --set 'project=[[review]]' --yes",
        0,
    );
    walk.settled("--has-finding field/wrong-target-type", 1);
    walk.shell(
        "norn --vault notes set meetings/kickoff.md --set 'project=[[plan]]' --yes",
        0,
    );
    walk.settled("--has-finding field/wrong-target-type", 0);

    // An excluded note is out of every answer. A link to it is broken, or leads
    // without a finding to another note of its name.
    walk.shell("norn --vault notes set archive/old.md --set a=b --yes", 22);
    walk.shell("norn --vault notes cat archive/old.md", 21);
    write(
        &walk.root,
        &[
            ("projects/link.md", "[[old]]\n"),
            ("projects/old.md", "# Another\n"),
        ],
    );
    walk.settled("--path projects/link.md --links-to projects/old", 1);
    walk.settled("--has-finding link/broken", 0);
    std::fs::remove_file(walk.root.join("projects/old.md")).unwrap();
    write(&walk.root, &[("projects/link.md", "[[old]]\n")]);
    walk.settled("--has-finding link/broken", 1);
    std::fs::remove_file(walk.root.join("projects/link.md")).unwrap();
    walk.settled("--has-finding link/broken", 0);

    let held = files(&walk.root);
    walk.run(22);
    assert_eq!(files(&walk.root), held, "a refused move changes nothing");
    let forced = walk.shell(
        "norn --vault notes move templates/meeting.md meetings/standup.md --force --dry-run",
        0,
    );
    assert_eq!(forced.matches("forced schema violation").count(), 2);
    walk.run(0);

    // A schema that does not parse leaves the last good one in force.
    let schema = walk.read(".norn/schema.yaml");
    write(
        &walk.root,
        &[(".norn/schema.yaml", "version: 1\npath: {exclude: []}\n")],
    );
    walk.shell("norn --vault notes vault reload", 25);
    let status = walk.shell("norn vault status --vault notes", 0);
    assert!(status.contains("`path` is not a key"), "{status}");
    walk.settled("", 4);
    write(&walk.root, &[(".norn/schema.yaml", &schema)]);
    walk.shell("norn --vault notes vault reload", 0);

    assert_eq!(files(&original), before);
    assert_eq!(walk.read(".norn/config.yaml"), LEGACY);
    walk.finish();
}

/// **Which file is the schema**: a registered file alone, and never the legacy
/// one. The engine settings hold no rule.
#[test]
fn a_registered_schema_replaces_the_one_in_the_vault_and_legacy_settings_are_none() {
    let walk = Walk::over("migrate-schema", GUIDE, &[], &VAULT);
    // The walk's first read can answer while the first build still runs, and
    // the host refuses a registration change over its own work. A reader
    // reaches this step with the vault long since Ready, so the case waits
    // for that and never retries the refusal.
    await_standing(walk.port, &walk.bearer, "notes");
    let exclude = |place: &str| format!("version: 1\npaths:\n  exclude: [\"{place}/**\"]\n");
    write(
        &walk.root,
        &[
            (".norn/schema.yaml", &exclude("templates")),
            (".norn/config.toml", "[files]\nignore = [\"meetings/**\"]\n"),
        ],
    );
    write(&walk.home, &[("team.yaml", &exclude("archive"))]);
    walk.shell("norn vault set --vault notes --schema ~/team.yaml", 0);
    let paths = |walk: &Walk| walk.shell("norn --vault notes find", 0);
    let listed = paths(&walk);
    assert!(listed.contains("templates/") && !listed.contains("archive/"));
    assert!(listed.contains("meetings/"), "{listed}");
    let before = files(&walk.root);
    walk.shell("norn --vault notes init --yes", 0);
    assert_eq!(files(&walk.root), before, "init leaves a registered schema");
    let checked = walk.json("norn serve --check --format json", 0);
    let findings = &checked["registrations"][0]["findings"];
    assert!(findings.to_string().contains("`files`"), "{checked}");

    walk.inline("norn vault set --vault notes --default-schema", "", 0);
    let listed = paths(&walk);
    assert!(!listed.contains("templates/") && listed.contains("archive/"));

    walk.shell(
        "norn vault set --vault notes --schema ~/norn-next/notes/.norn/config.yaml",
        0,
    );
    walk.shell("norn --vault notes find", 25);
    walk.shell("norn vault set --vault notes --schema ~/absent.yaml", 0);
    walk.shell("norn --vault notes find", 25);
    walk.finish();
}

/// **`NORN_ROOT` selects nothing**, whether or not a vault holds the working
/// directory.
#[test]
fn norn_root_is_ignored_and_a_name_or_directory_selects_the_vault() {
    let mut walk = Walk::over(
        "migrate-select",
        GUIDE,
        &["Select the vault by name or directory"],
        &[("projects/plan.md", "# Plan\n")],
    );
    let journal = walk.home.join("norn-next/journal");
    write(&journal, &[("projects/plan.md", "# Journal\n")]);
    assert_eq!(
        register(walk.port, &walk.bearer, "journal", &journal).status,
        200
    );
    walk.run(0);
    walk.run(0);
    walk.run(0);

    let root = "export NORN_ROOT=\"$HOME/norn-next/journal\"; ";
    let set = "set projects/plan.md --set status=active --dry-run";
    let out = walk.shell_with(None, &format!("{root}cd ~; norn {set}"), 21);
    assert!(!out.stderr_text().contains(journal.to_str().unwrap()));
    let out = walk.shell_with(None, &format!("{root}norn -C ~/norn-next/notes {set}"), 0);
    assert!(!(out.stdout_text() + &out.stderr_text()).contains("NORN_ROOT"));
    // A name wins over a directory, and a note's path starts at the root.
    let named = walk.shell(
        &format!("norn -C ~/norn-next/notes --vault journal {set}"),
        0,
    );
    assert!(named.starts_with("Preview for journal."));
    walk.shell(&format!("norn -C ~/norn-next/notes/projects {set}"), 0);
    walk.shell(
        "norn -C ~/norn-next/notes/projects set plan.md --set status=active --dry-run",
        22,
    );
    walk.finish();
}

#[test]
fn text_is_a_field_and_words_are_searched_with_matches() {
    let mut walk = Walk::over(
        "migrate-text",
        GUIDE,
        &["Replace `--text`"],
        &[
            ("field.md", "---\ntext: needle\n---\n# Field\n"),
            ("body.md", "# Body\n\nA needle in the text.\n"),
        ],
    );
    walk.run(0);
    let named = walk.shell("norn --vault notes find --eq text:needle", 0);
    assert_eq!(named, found(&["field.md"]));
    std::fs::remove_file(walk.root.join("field.md")).unwrap();
    walk.settled("", 1);
    support::eventually("the field to be unknown", || {
        let out = Run::new(&walk.fixture.sandbox, &walk.fixture.binary)
            .args(["--vault", "notes", "find", "--text", "needle"])
            .wait()
            .unwrap();
        out.status == RunStatus::Exited(3)
    });
    walk.finish();
}

/// The CLI guide's section on word search, walked like the migration guide.
#[test]
fn matches_finds_whole_words_and_prefixes_and_no_other_fragment() {
    let mut walk = Walk::over(
        "migrate-words",
        CLI_GUIDE,
        &[WORD_SEARCH],
        &[
            ("one.md", "# One\n\nA needle in the text.\n"),
            ("many.md", "# Many\n\nMany needles here.\n"),
            (
                "words.md",
                "---\nfield: hidden\n---\n# Heading\n\nCafé foo_bar e-mail 東京都\n\n```\ncoded\n```\n\n%% aside %%\n",
            ),
            ("order.md", "the plan of the release\n"),
            ("phrase.md", "the release plan is a draft\n"),
        ],
    );
    let both = walk.run(0);
    assert_eq!(both, found(&["one.md"]) + &found(&["many.md", "one.md"]));
    let find = |query: &str, exit| -> Vec<String> {
        let found = walk.json(
            &format!("norn --vault notes find --format json --matches '{query}'"),
            exit,
        );
        let rows = found["report"]["page"]["rows"].as_array().unwrap();
        rows.iter()
            .map(|row| row["path"].as_str().unwrap().to_owned())
            .collect()
    };
    for nothing in ["need", "eedl*", "hidden", "words", "東京"] {
        assert_eq!(find(nothing, 0), [""; 0], "{nothing}");
    }
    for word in [
        "cafe",
        "CAFÉ",
        "foo",
        "bar",
        "heading",
        "coded",
        "aside",
        "東京都",
        "\"e-mail\"",
    ] {
        assert_eq!(find(word, 0), ["words.md"], "{word}");
    }
    assert_eq!(find("release plan", 0), ["order.md", "phrase.md"]);
    assert_eq!(find("\"release plan\"", 0), ["phrase.md"]);
    assert_eq!(find("release NOT draft", 0), ["order.md"]);
    assert_eq!(find("draft OR coded", 0), ["phrase.md", "words.md"]);
    assert_eq!(find("e-mail", 3), [""; 0]);
    let ranked = walk.json("norn --vault notes search 'need*' --format json", 0);
    assert_eq!(ranked["report"]["page"]["rows"], json!([]));
    walk.finish();
}

#[test]
fn repeated_not_eq_replaces_not_in_and_missing_or_null_passes() {
    let mut walk = Walk::over(
        "migrate-not-in",
        GUIDE,
        &["Replace `--not-in`"],
        &[
            ("active.md", "---\nstatus: active\n---\n"),
            ("both.md", "---\nstatus: [active, done]\n---\n"),
            ("archived.md", "---\nstatus: archived\n---\n"),
            ("null.md", "---\nstatus:\n---\n"),
            ("missing.md", "# Missing\n"),
        ],
    );
    walk.run(0);
    let excluded = "--not-eq status:done --not-eq status:archived";
    walk.settled(&format!("{excluded} --has status"), 1);
    walk.settled("--not-eq status:done,archived", 5);
    for command in ["find", "count"] {
        let old = format!("norn --vault notes {command} --not-in status:done,archived");
        let answer = walk.json(&format!("{old} --format json"), 3);
        assert_eq!(answer["unsatisfied"][0]["key"], "not-in");
    }
    walk.finish();
}

#[test]
fn a_tag_filter_takes_nested_tags_and_the_exact_one_does_not() {
    let mut walk = Walk::over(
        "migrate-tags",
        GUIDE,
        &["Check filters on a tag"],
        &[
            ("area.md", "#area\n"),
            ("work.md", "#area/work\n"),
            ("client.md", "#area/work/client\n"),
            ("number.md", "#area51\n"),
        ],
    );
    walk.run(0);
    walk.finish();
}

const TASKS: [(&str, &str); 3] = [
    (
        ".norn/schema.yaml",
        "version: 1\nrules:\n  task:\n    severity: error\n    \
         match: {frontmatter: {type: task}}\n    required:\n      \
         status: {default: todo}\n      owner:\n",
    ),
    ("tasks/a.md", "---\ntype: task\n---\n# A\n\n[[gone]]\n"),
    ("tasks/b.md", "---\ntype: task\nowner: Sam\n---\n# B\n"),
];

#[test]
fn severity_selects_one_level_and_the_threshold_is_something_else() {
    let complete = [
        TASKS[0],
        ("tasks/a.md", "---\ntype: task\nowner: Sam\n---\n[[gone]]\n"),
        TASKS[2],
    ];
    let mut walk = Walk::over(
        "migrate-severity",
        GUIDE,
        &["Check filters on severity"],
        &complete,
    );
    walk.run(0);
    walk.run(4);
    walk.run(0);
    let operations = |filter: &str| {
        let plan = walk.json(
            &format!("norn --vault notes repair {filter} --dry-run --format json"),
            0,
        );
        plan["report"]["plan"]["operations"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(operations("--severity error"), 2);
    assert_eq!(operations("--threshold declared"), 2);
    let args = json!({"vault":address("notes"),"predicates":[],"kinds":[],"summary":true,
        "severity":"warning"});
    let over_mcp = mcp(walk.port, &walk.bearer, "validate", &args);
    assert_eq!(over_mcp["report"]["has_errors"], false);
    assert_eq!(over_mcp["report"]["by_kind"][0]["kind"], "link/broken");
    walk.finish();
}

/// **The extraction prints a whole list or none**: over several pages, for no
/// match, for a field nothing knows, when a page fails and when the vault
/// changes between two pages.
#[test]
fn the_path_recipe_prints_every_page_or_nothing() {
    let mut walk = Walk::over("migrate-paths", GUIDE, &["Extract paths"], &[]);
    let expected: Vec<String> = (0..230)
        .map(|n| format!("two words/note {n:03}.md"))
        .collect();
    for path in &expected {
        write(&walk.root, &[(path, "---\nstatus: draft\n---\n")]);
    }
    walk.settled("--eq status:draft", expected.len());
    let page = walk.blocks[0].text.clone();
    let one = walk.run(0);
    assert_eq!(lines(&one), expected[..100]);
    // No match and an unknown field both print nothing; the page tells them apart.
    let unanswered = "jq -c .unsatisfied page.json";
    let silent = walk.shell_with(None, &page.replace("status:draft", "status:other"), 0);
    assert_eq!(
        (silent.stdout_text(), silent.stderr_text()),
        (String::new(), String::new())
    );
    assert_eq!(walk.inline(unanswered, "", 0), "[]\n");
    let silent = walk.shell_with(None, &page.replace("status:draft", "statsu:draft"), 0);
    assert_eq!(
        (silent.stdout_text(), silent.stderr_text()),
        (String::new(), String::new())
    );
    assert!(walk.inline(unanswered, "", 0).contains("statsu"));
    assert_eq!(walk.shell(&page, 0), one);
    let script = walk.take("sh");
    assert_eq!(lines(&walk.shell(&script, 0)), expected);

    // The same cursor under other filters is refused.
    let other = "cursor=$(jq -r .report.page.next page.json); \
        norn --vault notes find --eq status:other --cursor \"$cursor\"";
    let refused = walk.shell_with(None, other, 2);
    assert!(
        refused.stderr_text().contains("belongs to another query"),
        "{}",
        refused.stderr_text()
    );

    // A `norn` that does something first on its second call, between two pages.
    let shim = walk.home.join("shim");
    let calls = walk.home.join("calls");
    let between = |second: &str| {
        let _ = std::fs::remove_file(&calls);
        let real = walk.fixture.binary.display();
        let text = format!(
            "#!/bin/sh\necho call >> '{}'\nif [ $(wc -l < '{}') -eq 2 ]; then\n{second}\nfi\n\
             exec '{real}' \"$@\"\n",
            calls.display(),
            calls.display()
        );
        write(&shim, &[("norn", &text)]);
        let mut mode = std::fs::metadata(shim.join("norn")).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o755);
        std::fs::set_permissions(shim.join("norn"), mode).unwrap();
    };
    between("echo 'no answer' >&2; exit 24");
    let failed = walk.shell_with(Some(&shim), &script, 24);
    assert_eq!(failed.stdout_text(), "");
    let real = walk.fixture.binary.display();
    between(&format!(
        "printf -- '---\\nstatus: draft\\n---\\n' > ~/norn-next/notes/late.md\n\
         until '{real}' --vault notes find --path late.md | grep -q late; do sleep 0.1; done"
    ));
    let moved = walk.shell_with(Some(&shim), &script, 1);
    assert_eq!(moved.stdout_text(), "");
    assert!(moved.stderr_text().contains("the vault changed"));

    let none = script.replace("status:draft", "status:other");
    assert_eq!(walk.shell(&none, 0), "");
    let unknown = script.replace("status:draft", "statsu:draft");
    let out = walk.shell_with(None, &unknown, 3);
    assert_eq!(out.stdout_text(), "");
    assert!(out.stderr_text().contains("unknown_predicate_key"));
    walk.shell("norn --vault notes find --format paths", 2);
    walk.finish();
}

#[test]
fn skipped_findings_are_filtered_for_reading_and_the_plan_stays_whole() {
    let mut walk = Walk::over("migrate-skipped", GUIDE, &["Read skipped findings"], &TASKS);
    walk.run(0);
    let before = files(&walk.root);
    let whole = walk.json("cat preview.json", 0);
    walk.run(0);
    assert_eq!(walk.json("cat plan.json", 0), whole["report"]["plan"]);
    assert_eq!(files(&walk.root), before);

    // A second reason stands beside the first, and one that no finding has
    // prints nothing.
    write(&walk.root, &[("tasks/c.md", "---\ntype: never closed\n")]);
    walk.settled("--has-finding document/frontmatter-unclosed", 1);
    let filter = |reason: &str| {
        walk.shell(
            &format!(
                "norn --vault notes repair --dry-run --format json > preview.json; \
                 jq -c '.report.plan.provenance.skipped[] | select(.reason == \"{reason}\") \
                 | [.path, .kind]' preview.json"
            ),
            0,
        )
    };
    assert_eq!(lines(&filter("no_declared_fix")).len(), 2);
    assert_eq!(
        filter("unreadable"),
        "[\"tasks/c.md\",\"document/frontmatter-unclosed\"]\n"
    );
    assert_eq!(filter("ambiguous"), "");
    let rest = walk.shell(
        "repair='norn --vault notes repair --limit 1 --dry-run --format json'; \
         cursor=$($repair | jq -r .report.plan.provenance.cursor); \
         $repair --cursor \"$cursor\" | jq -r '.report.plan.operations[].fields.path'",
        0,
    );
    assert_eq!(rest, "tasks/b.md\n");
    walk.shell(
        "norn --vault notes repair --skip-reason no_declared_fix --dry-run",
        2,
    );
    walk.finish();
}

const READING: &str = "# Reading\n\nSee [[AI]], [[AI#History]], [[AI#^claim|the claim]], [[Mars]] \
    and [[Mercury]].\n";

#[test]
fn alias_links_are_found_converted_and_checked() {
    let mut walk = Walk::over(
        "migrate-alias",
        GUIDE,
        &["Convert links that use an alias"],
        &[
            (
                "Artificial Intelligence.md",
                "---\naliases: [AI]\n---\n# AI\n\n## History\n\nIt began. ^claim\n",
            ),
            ("Mars (planet).md", "---\naliases: [Mars]\n---\n"),
            ("Mercury (element).md", "---\naliases: [Mercury]\n---\n"),
            ("Mercury (planet).md", "---\naliases: [Mercury]\n---\n"),
            ("myths/Mars.md", "# Mars\n"),
            ("reading.md", READING),
        ],
    );
    let find_aliases = walk.blocks[0].text.clone();
    walk.run(0);
    walk.run(0);
    let rewrite = walk.inline(
        "norn --vault notes rewrite-wikilink AI 'Artificial Intelligence'",
        "--dry-run",
        0,
    );
    assert!(!rewrite.contains('|'), "{rewrite}");
    let edit = walk.blocks[0].text.clone();
    walk.run(0);
    assert_eq!(walk.read("reading.md"), READING);
    walk.shell(&edit.replace("--dry-run", "--yes"), 0);
    assert_eq!(
        walk.read("reading.md"),
        "# Reading\n\nSee [[Artificial Intelligence|AI]], \
         [[Artificial Intelligence#History|AI > History]], \
         [[Artificial Intelligence#^claim|the claim]], [[Mars]] and [[Mercury]].\n"
    );
    // The escape a table needs is read as the same link outside one.
    write(
        &walk.root,
        &[("escaped.md", "[[Artificial Intelligence\\|AI]]\n")],
    );
    walk.settled("--path escaped.md --links-to 'Artificial Intelligence'", 1);
    std::fs::remove_file(walk.root.join("escaped.md")).unwrap();
    walk.settled("--path escaped.md", 0);
    let left = walk.shell(&find_aliases, 0);
    assert!(lines(&left).iter().all(|line| line.contains("| Mercury |")));
    assert_eq!(walk.run(0), found(&["reading.md"]));

    // Two notes of the alias's name: neither the script nor `--links-to` shows
    // the link, and the command the guide gives for it does.
    let ambiguous = "norn --vault notes validate --kind link/ambiguous";
    assert!(!walk.inline(ambiguous, "", 0).contains("reading.md"));
    write(&walk.root, &[("gods/Mars.md", "# Mars\n")]);
    walk.settled("--path reading.md --has-finding link/ambiguous", 1);
    assert_eq!(walk.shell(&find_aliases, 0), left);
    walk.settled("--links-to myths/Mars.md", 0);
    walk.settled("--links-to gods/Mars.md", 0);
    let listed = walk.inline(ambiguous, "", 0);
    assert!(listed.contains("reading.md") && listed.contains("Mars"));
    let named = READING.replace("[[Mars]]", "[[myths/Mars|Mars]]");
    let held = walk.read("reading.md");
    write(&walk.root, &[("reading.md", &named)]);
    walk.settled("--links-to myths/Mars.md", 1);
    walk.settled("--has-finding link/ambiguous", 0);
    write(&walk.root, &[("reading.md", &held)]);
    std::fs::remove_file(walk.root.join("gods/Mars.md")).unwrap();
    walk.settled("--path gods/Mars.md", 0);
    walk.settled("--links-to myths/Mars.md", 1);

    // What the script leaves out, as the guide says: a link in an exempt note,
    // and a name that differs in the case of a letter past Z.
    write(
        &walk.root,
        &[
            (
                ".norn/schema.yaml",
                "version: 1\npaths:\n  validation_exempt: [\"templates/**\"]\n",
            ),
            ("templates/t.md", "[[AI]]\n"),
            ("School.md", "---\naliases: [École]\n---\n"),
            ("trip.md", "[[école]]\n"),
        ],
    );
    walk.shell("norn --vault notes vault reload", 0);
    walk.settled("--path trip.md --has-finding link/broken", 1);
    assert_eq!(walk.shell(&find_aliases, 0), left);
    let broken = walk.inline("norn --vault notes validate --kind link/broken", "", 0);
    assert!(broken.contains("trip.md") && !broken.contains("templates/t.md"));
    // A field no note has is told apart from a list with nothing in it.
    let unknown = find_aliases.replace("aliases --col aliases", "nickname --col nickname");
    let unanswered = walk.shell(&unknown, 0);
    assert!(unanswered.starts_with("Incomplete."), "{unanswered}");
    // So is a list that a refused command never wrote.
    let refused = find_aliases.replace("--vault notes validate", "--vault nosuch validate");
    let unanswered = walk.shell(&refused, 0);
    assert!(unanswered.starts_with("Incomplete."), "{unanswered}");

    // What the last alternative does to a note that still has the old link.
    write(&walk.root, &[("late.md", "[[AI]]\n")]);
    walk.settled("--path late.md --has-finding link/broken", 1);
    walk.shell(
        "norn --vault notes rewrite-wikilink AI 'Artificial Intelligence' --yes",
        0,
    );
    assert_eq!(walk.read("late.md"), "[[Artificial Intelligence]]\n");
    walk.finish();
}

#[test]
fn one_field_with_two_meanings_is_split_without_losing_a_value() {
    let both = "---\ntype: meeting\nsource: Mail\nsource_text: Letter\n---\n";
    let mut walk = Walk::over(
        "migrate-types",
        GUIDE,
        &["Give each field name one type"],
        &[
            ("Handbook.md", "# Handbook\n"),
            ("meetings/both.md", both),
            (
                "meetings/kickoff.md",
                "---\ntype: meeting\nsource: Phone call\n---\n",
            ),
            (
                "research/trains.md",
                "---\ntype: research\nsource: \"[[Handbook]]\"\n---\n",
            ),
        ],
    );
    walk.run(0);
    walk.shell("norn --vault notes find --has source_note", 3);
    walk.write_schema();
    let before = files(&walk.root);
    let preview = walk.run(0);
    assert!(preview.contains("rename_onto_occupied_field"), "{preview}");
    // These rules are warnings, and refuse a write all the same.
    walk.shell(
        "norn --vault notes set Handbook.md --set type=research --dry-run",
        22,
    );
    assert_eq!(files(&walk.root), before);
    walk.shell(
        "norn --vault notes repair --kind field/forbidden --threshold declared --yes",
        0,
    );
    assert_eq!(walk.read("meetings/both.md"), both);
    assert!(
        walk.read("meetings/kickoff.md")
            .contains("source_text: Phone call")
    );
    assert!(
        walk.read("research/trains.md")
            .contains("source_note: \"[[Handbook]]\"")
    );
    let left = walk.shell("norn --vault notes find --has source", 0);
    assert_eq!(left, found(&["meetings/both.md"]));
    let old = "norn --vault notes find --eq 'source:Phone call'";
    assert!(!walk.inline(old, "", 0).contains("kickoff"));
    let new = "norn --vault notes find --eq 'source_text:Phone call'";
    assert_eq!(walk.inline(new, "", 0), found(&["meetings/kickoff.md"]));
    walk.shell(
        "norn --vault notes set meetings/both.md --remove source --yes",
        0,
    );
    walk.settled("--has source", 0);
    walk.finish();
}

#[test]
fn an_inbox_numbers_and_a_named_rule_uses_the_title() {
    let mut walk = Walk::over(
        "migrate-inbox",
        GUIDE,
        &["Create notes from an inbox"],
        &[("Inbox/note-1.md", "# First\n")],
    );
    walk.write_schema();
    walk.run(0);
    walk.run(0);
    walk.write_schema();
    walk.run(0);
    let new =
        |title: &str| format!("norn --vault notes new --as capture --var 'title={title}' --yes");
    walk.shell(&new("Spring Launch"), 0);
    let held = files(&walk.root);
    walk.shell(&new("Spring launch!"), 22);
    assert_eq!(files(&walk.root), held);
    walk.finish();
}

#[test]
fn hand_written_operations_agree_in_json_and_yaml_and_a_reviewed_plan_applies() {
    let mut walk = Walk::over("migrate-plans", GUIDE, &["Write saved plans again"], &TASKS);
    let work = walk.fixture.sandbox.work_dir();
    write(&work, &[("operations.json", &walk.take("json"))]);
    write(&work, &[("operations.yaml", &walk.take("yaml"))]);
    let commands = walk.blocks[0].text.clone();
    walk.run(0);
    let plans: Vec<Value> = commands
        .lines()
        .map(|line| {
            let line = line.replace("--dry-run", "--dry-run --format json");
            walk.json(&line, 0)["report"]["plan"].clone()
        })
        .collect();
    assert_eq!(plans.len(), 4);
    assert!(plans.iter().all(|plan| *plan == plans[0]), "{plans:?}");
    // A plan names its vault, so it is previewed from outside it alike.
    walk.shell("norn -C ~ apply \"$PWD/operations.json\" --dry-run", 0);
    walk.run(0);
    let text = walk.read("tasks/b.md");
    assert!(
        text.ends_with("# B\n\nFirst line.\nSecond line.\n"),
        "{text}"
    );
    walk.settled("--missing reviewer --path tasks/b.md", 1);

    // The recipe keeps each number, and a rounded one refuses the plan.
    let set = "norn --vault notes set tasks/b.md --set-json one=1.0 \
        --set-json id=9007199254740993 --dry-run --format json | jq .report.plan";
    let held = files(&walk.root);
    walk.shell(
        &format!("{set} | sed s/740993/740992/ > plan.json; norn apply plan.json --yes"),
        2,
    );
    assert_eq!(files(&walk.root), held);
    walk.shell(&format!("{set} > plan.json; norn apply plan.json --yes"), 0);
    let numbers = walk.read("tasks/b.md");
    assert!(numbers.contains("one: 1.0\n") && numbers.contains("id: 9007199254740993\n"));
    assert!(text.contains("reviewer:"), "{text}");
    walk.finish();
}

/// `value` with every approval in it spelled as the guide spells one.
fn with_guide_approvals(value: &Value) -> Value {
    match value {
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| match key.as_str() {
                "approval" => (key.clone(), json!("a1_…")),
                _ => (key.clone(), with_guide_approvals(value)),
            })
            .collect::<serde_json::Map<_, _>>()
            .into(),
        Value::Array(items) => items.iter().map(with_guide_approvals).collect(),
        other => other.clone(),
    }
}

/// **The approved repair**: a preview writes nothing, a vault that changed
/// refuses the approval and keeps every byte, and the new review applies.
#[test]
fn an_approved_repair_writes_what_was_reviewed_and_refuses_a_changed_vault() {
    let mut walk = Walk::over(
        "migrate-approve",
        GUIDE,
        &["Repair with an approval"],
        &TASKS,
    );
    let mut next = || -> Value { serde_json::from_str(&walk.take("json")).unwrap() };
    let (preview, review, repair, refusal) = (next(), next(), next(), next());
    let call = |tool: &str, args: &Value| mcp(walk.port, &walk.bearer, tool, args);
    let before = files(&walk.root);
    assert_eq!(call("vault.repair", &preview["arguments"]), Value::Null);
    let answer = call("preview", &preview);
    assert_eq!(with_guide_approvals(&answer["report"]["review"]), review);
    assert_eq!(files(&walk.root), before);

    write(&walk.root, &[("tasks/c.md", "---\ntype: task\n---\n# C\n")]);
    walk.settled("--eq type:task --missing status", 3);
    let changed = files(&walk.root);
    let approved = |approval: &Value| {
        let mut args = repair.clone();
        args["approve"] = approval.clone();
        args
    };
    let first = approved(&answer["report"]["review"]["approval"]);
    let refused = call("repair", &first);
    assert_eq!(with_guide_approvals(&refused["error"]["detail"]), refusal);
    assert_eq!(files(&walk.root), changed, "a refusal changes no file");

    let fresh = &refused["error"]["detail"]["fresh"]["review"]["approval"];
    let written = call("repair", &approved(fresh));
    assert_eq!(
        written["report"]["wrote"],
        json!(["tasks/a.md", "tasks/b.md", "tasks/c.md"])
    );
    for path in ["tasks/a.md", "tasks/b.md", "tasks/c.md"] {
        assert!(walk.read(path).contains("status: todo"), "{path}");
    }

    // Without an approval the same call writes at once.
    write(&walk.root, &[("tasks/d.md", "---\ntype: task\n---\n")]);
    walk.settled("--eq type:task --missing status", 1);
    assert_eq!(
        call("repair", &preview["arguments"])["report"]["wrote"],
        json!(["tasks/d.md"])
    );
    walk.finish();
}

/// **The grants the guide gives are the hints a client reads**: it forbids a
/// planning client exactly the tools that are not read-only.
#[test]
fn a_planning_client_is_refused_every_tool_that_is_not_read_only() {
    let guide = document(GUIDE);
    let (_, rest) = guide.split_once("Allow none of\n").unwrap();
    let (forbidden, rest) = rest
        .split_once("- **For a client that also writes**")
        .unwrap();
    let forbidden: BTreeSet<&str> = forbidden.split('`').skip(1).step_by(2).collect();
    let tools = norn_mcp::ToolList::derive(Verb::ALL).unwrap().tools;
    let hinted = |read_only: bool| -> BTreeSet<&str> {
        let tools = tools.iter().filter(|tool| {
            serde_json::to_value(tool).unwrap()["annotations"]["readOnlyHint"] == read_only
        });
        tools.map(|tool| tool.name.as_ref()).collect()
    };
    assert_eq!(forbidden, hinted(false));
    assert!(hinted(true).contains("preview") && rest.contains("readOnlyHint"));

    let walk = Walk::over("migrate-grants", GUIDE, &[], &TASKS);
    let call = |tool: &str, args: &Value| mcp(walk.port, &walk.bearer, tool, args);
    let help = call("help", &json!({"topic":"repair"}));
    let example = &help["examples"][1];
    assert_eq!(example["name"], "preview");
    assert_eq!(example["arguments"]["action"], "repair");
    let before = files(&walk.root);
    let wrong = json!({"action":"repair","arguments":{"vault":address("notes"),"kind":"x"}});
    let message = call("preview", &wrong)["error"]["message"].to_string();
    assert!(message.contains("`threshold`") && message.contains("`kinds`"));
    assert_eq!(files(&walk.root), before);
    walk.finish();
}
