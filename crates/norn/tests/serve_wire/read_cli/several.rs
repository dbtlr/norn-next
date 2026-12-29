//! `get` of several targets through the CLI, compared with the same host's
//! native and MCP answers, and a get of one target held to what it answered
//! before several could be named.
use std::os::unix::fs::PermissionsExt;

use super::*;

/// `plan` in two folders, a note matched in another folder, one without the
/// field, one the host cannot read, and one of two headings of one text.
pub(super) fn served(label: &str) -> (Fixture, Served, u16, String) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = fixture.sandbox.work_dir().join("notes");
    for (path, text) in [
        ("alpha.md", "---\nstatus: draft\n---\n# Alpha\n"),
        ("deep/budget.md", "---\nstatus: done\n---\n# Budget\n"),
        ("bare.md", "# Bare\n"),
        (
            "log.md",
            "# Log\n\n## Day\n\nfirst ^one\n\n## Day\n\nsecond\n",
        ),
        ("a/plan.md", "# Plan\n"),
        ("b/plan.md", "# Plan\n"),
        ("locked.md", "---\nstatus: hidden\n---\n"),
    ] {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    std::fs::set_permissions(
        root.join("locked.md"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let ready = json!({"vault":address("notes"),"predicates":[],"sort":null,"columns":[],
        "limit":null,"after":null});
    support::eventually("the vault to reach Ready", || {
        json_of(&call::<FindParams>(port, &bearer, Verb::Find, &ready))["reading"]["trust"]["state"]
            == "ready"
    });
    (fixture, served, port, bearer)
}

fn body(targets: &[&str], columns: Value) -> Value {
    json!({"vault":address("notes"),"targets":targets,"columns":columns,"collection":null,
        "limit":null,"after":null})
}

/// `norn get` of `args` in `format`, exiting `code`.
pub(super) fn got(fixture: &Fixture, port: u16, format: &str, args: &[&str], code: i32) -> Outcome {
    let mut argv = vec!["--vault", "notes", "--format", format, "get"];
    argv.extend_from_slice(args);
    cli(fixture, port, &argv, code)
}

/// **The CLI, the MCP tool and the native verb answer one request alike**,
/// each result in its place, and any failing place makes the CLI exit 3.
#[test]
fn several_targets_answer_alike_on_every_surface() {
    let (fixture, served, port, bearer) = served("cli-several");
    let status = json!([{"col":"field","key":"status"}]);
    for (args, targets, columns, code) in [
        (
            vec!["alpha", "budget", "bare", "--col", "status"],
            vec!["alpha", "budget", "bare"],
            status.clone(),
            0,
        ),
        (
            vec![
                "alpha", "gone", "plan", "locked", "alpha", "--col", "status",
            ],
            vec!["alpha", "gone", "plan", "locked", "alpha"],
            status.clone(),
            3,
        ),
        (
            vec!["log#Day", "alpha", "log#^one", "log#Nope", "log#^no"],
            vec!["log#Day", "alpha", "log#^one", "log#Nope", "log#^no"],
            json!([]),
            3,
        ),
        (vec!["gone", "plan"], vec!["gone", "plan"], json!([]), 3),
    ] {
        let body = body(&targets, columns);
        let native = json_of(&call::<GetParams>(port, &bearer, Verb::Get, &body));
        assert_eq!(mcp(port, &bearer, "get", &body), native, "{args:?}");
        assert_eq!(
            json_out(&got(&fixture, port, "json", &args, code)),
            native,
            "{args:?}"
        );
        assert_eq!(native["report"]["shape"], "targets");
        let results = native["report"]["results"].as_array().unwrap();
        let asked: Vec<_> = results.iter().map(|result| &result["target"]).collect();
        assert_eq!(asked, targets, "each place names its target");
        assert_eq!(
            native["unsatisfied"].as_array().unwrap().is_empty(),
            code == 0
        );

        // JSON Lines writes one row a target, then the rest of the answer.
        let lines = got(&fixture, port, "jsonl", &args, code);
        let mut frames: Vec<Value> = lines
            .stdout_text()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let mut meta = frames.pop().unwrap()["meta"].take();
        let rows: Vec<Value> = frames.iter_mut().map(|row| row["row"].take()).collect();
        assert_eq!(rows.len(), targets.len());
        meta["report"]["results"] = rows.into();
        assert_eq!(meta, native);
    }

    let mixed = json_out(&got(
        &fixture,
        port,
        "json",
        &["alpha", "bare", "locked", "plan", "gone", "--col", "status"],
        3,
    ));
    let results = &mixed["report"]["results"];
    assert_eq!(
        results[1]["document"]["fields"]["value"]["status"]["kind"],
        "absent"
    );
    assert_eq!(
        results[2]["document"]["fields"],
        json!({"state":"unknown","reason":"unreadable"})
    );
    assert_eq!(results[3]["result"], "ambiguous");
    assert_eq!(results[3]["head"]["total"], 2);
    assert_eq!(
        results[3]["hint"],
        json!({"hint":"resolves","target":"plan"})
    );
    assert_eq!(results[4], json!({"result":"missing","target":"gone"}));
    assert_eq!(
        mixed["unsatisfied"],
        json!([{"part":"ambiguous_target","target":"plan"},
            {"part":"missing_target","target":"gone"}])
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The human view shows the target as asked beside the path it matched, says
/// in place what a target did not name, and ends with what to do about it.
#[test]
fn the_human_view_shows_each_target_beside_the_path_it_matched() {
    let (fixture, served, port, _) = served("cli-several-human");
    let text = got(
        &fixture,
        port,
        "table",
        &["budget", "gone", "plan", "log#Day", "log#Nope"],
        3,
    )
    .stdout_text();
    let line = |words: &[&str]| {
        assert!(
            text.lines()
                .any(|line| words.iter().all(|word| line.contains(word))),
            "{words:?}: {text}"
        );
    };
    line(&["target", "budget"]);
    line(&["path", "deep/budget.md"]);
    line(&["path", "no document matches"]);
    line(&["path", "names 2 documents", "a/plan.md", "b/plan.md"]);
    line(&["section", "## Day"]);
    line(&["section", "(missing)"]);
    line(&["Unsatisfied:", "\"gone\"", "full vault path"]);
    line(&["Unsatisfied:", "\"plan\"", "more than one"]);
    line(&["Unsatisfied:", "\"Nope\"", "\"log#Nope\""]);
    assert!(
        text.contains("first ^one") && !text.contains("second"),
        "{text}"
    );
    let place = |word: &str| text.find(word).unwrap();
    assert!(place("deep/budget.md") < place("no document matches"));
    assert!(place("no document matches") < place("names 2 documents"));

    let records = got(&fixture, port, "records", &["gone", "plan", "log#Nope"], 3).stdout_text();
    assert!(
        records.starts_with(
            "target  gone\npath    (no document matches)\n\n\
             target  plan\npath    (names 2 documents)\n\
             \x20       a/plan.md (suffix a/plan)\n\
             \x20       b/plan.md (suffix b/plan)\n\
             hint    find --resolves 'plan'\n\n\
             target   log#Nope\npath     log.md\nsection  (missing)\n\n\
             Unsatisfied: "
        ),
        "{records}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A request names one key and 1 to 100 targets, and pages only one
/// document**: each other request exits 2 or is refused as an invalid one.
#[test]
fn a_malformed_list_is_an_invalid_request_on_every_surface() {
    let (fixture, served, port, bearer) = served("cli-several-refused");
    let hundred = vec!["alpha"; 100];
    let whole = json_out(&got(
        &fixture,
        port,
        "json",
        &[&hundred[..], &["--col", "path"]].concat(),
        0,
    ));
    assert_eq!(whole["report"]["results"].as_array().unwrap().len(), 100);

    let many = vec!["alpha"; 101];
    for args in [
        &many[..],
        &["alpha", "bare", "--collection", "tags"],
        &["alpha", "bare", "--limit", "2"],
        &["alpha", "log#Day", "--col", "status"],
    ] {
        let out = got(&fixture, port, "json", args, 2);
        assert!(out.stdout.is_empty(), "{args:?}");
    }

    let with = |key: &str, value: Value| {
        let mut request = body(&["alpha"], json!([]));
        request[key] = value;
        request
    };
    let mut neither = body(&[], json!([]));
    neither.as_object_mut().unwrap().remove("targets");
    for (request, code) in [
        (body(&[], json!([])), "request/out-of-bound"),
        (body(&many, json!([])), "request/out-of-bound"),
        (with("collection", json!("tags")), "request/part-not-taken"),
        (with("limit", json!(2)), "request/part-not-taken"),
        (with("target", json!("alpha")), "serve/bad-request"),
        (neither, "serve/bad-request"),
    ] {
        let reply = support::exchange(
            port,
            "POST",
            "/v1/wire/get",
            Some(&bearer),
            &serde_json::to_vec(&request).unwrap(),
        );
        assert_eq!(reply.status, 400, "{}", reply.body_text());
        assert_eq!(reply.code(), code, "{}", reply.body_text());
        let tool = mcp(port, &bearer, "get", &request);
        assert_eq!(tool["error"]["code"], code, "{tool}");
        assert_eq!(tool["class"], "request", "{tool}");
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **One positional target is the request and the answer it always was**: its
/// own shape, its bytes, its refusal and its exit.
#[test]
fn one_target_answers_and_exits_as_it_did() {
    let (fixture, served, port, bearer) = served("cli-one-target");
    let raw = got(&fixture, port, "json", &["alpha", "--col", "status"], 0).stdout_text();
    let report = &raw[raw.find("\"report\"").unwrap()..];
    let compact: String = report.split_whitespace().collect();
    assert_eq!(
        compact,
        r#""report":{"shape":"record","document":{"path":"alpha.md","fields":{"state":"known","value":{"status":{"kind":"scalar","raw":"draft"}}}},"rule_sets":[]}}"#
    );
    let missing = json_out(&got(&fixture, port, "json", &["log#Nope"], 3));
    assert_eq!(
        missing["unsatisfied"],
        json!([{"part":"missing_section","section":"Nope"}])
    );
    for format in ["records", "table"] {
        let human = got(&fixture, port, format, &["budget", "--col", "path"], 0).stdout_text();
        assert_eq!(human, "path  deep/budget.md\n", "{format}");
    }
    got(&fixture, port, "json", &["gone"], 21);
    got(&fixture, port, "json", &["plan"], 22);
    let listed = json_of(&call::<GetParams>(
        port,
        &bearer,
        Verb::Get,
        &body(&["gone"], json!([])),
    ));
    assert_eq!(listed["report"]["shape"], "targets", "a list of one");
    assert_eq!(served.terminate().0.code(), Some(0));
}
