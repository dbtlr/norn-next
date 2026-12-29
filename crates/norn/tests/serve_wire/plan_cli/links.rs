//! The host plans link changes and identifies the files they touch.
use super::*;
use crate::read_cli::{mcp, mcp_in_full, mcp_preview};
use std::fs;

fn report(fixture: &Fixture, port: u16, args: &[&str]) -> Value {
    let out = cli(
        fixture,
        port,
        &[&["--vault", "notes", "--format", "jsonl"][..], args].concat(),
        0,
    );
    assert_eq!(out.stdout_text().lines().count(), 1);
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn move_previews_each_link_family_and_writes_only_the_named_targets() {
    let (fixture, served, port, bearer) = host("cli-move", "");
    let root = a_vault(&fixture, "notes");
    let before = "See ![[-draft#Part|Old]] and [label](-draft.md#Part).\n";
    let holder = root.join("links.md");
    fs::write(&holder, before).unwrap();
    fs::write(root.join("-draft.md"), "# Part\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let paths = ["--", "-draft.md", "-archive/final.md"];
    let preview = report(&fixture, port, &[&["move"][..], &paths].concat());
    let native = json_of(&call::<MoveParams>(
        port,
        &bearer,
        Verb::Move,
        &json!({
            "vault":address("notes"), "mode":"preview","from":"-draft.md","to":"-archive/final.md"
        }),
    ));
    assert_eq!(
        support::unapproved(preview.clone()),
        support::unapproved(native)
    );
    let human = cli(
        &fixture,
        port,
        &[&["move", "--vault", "notes", "--dry-run"][..], &paths].concat(),
        0,
    )
    .stdout_text();
    for phrase in [
        "  + create folder          -archive\n",
        "  ~ move document          -draft.md   →  -archive/final.md\n",
        "  ~ rewrite wikilink       links.md       \"-draft\" → \"final\"\n",
        "  ~ rewrite Markdown link  links.md       \"-draft.md\" → \"final.md\"\n",
        "\n\n4 changes\n",
    ] {
        assert!(human.contains(phrase), "{phrase}: {human}");
    }
    assert_eq!(fs::read_to_string(&holder).unwrap(), before);
    assert_eq!(fs::read(root.join("-draft.md")).unwrap(), b"# Part\n");
    assert!(!root.join("-archive").exists());
    let applied = report(&fixture, port, &[&["move", "--yes"][..], &paths].concat());
    assert_eq!(applied["report"]["plan"], preview["report"]["plan"]);
    assert_eq!(applied["report"]["targets"].as_array().unwrap().len(), 3);
    assert_eq!(applied["report"]["links"], json!([]));
    assert!(!root.join("-draft.md").exists());
    assert_eq!(
        fs::read(root.join("-archive/final.md")).unwrap(),
        b"# Part\n"
    );
    assert_eq!(
        fs::read_to_string(holder).unwrap(),
        "See ![[final#Part|Old]] and [label](final.md#Part).\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn folder_move_approval_keeps_the_previewed_expansion_and_leaves_other_files() {
    let (fixture, served, port, bearer) = host("cli-move-folder", "");
    let root = a_vault(&fixture, "notes");
    fs::create_dir_all(root.join("src/sub")).unwrap();
    fs::write(root.join("src/a.md"), "A").unwrap();
    fs::write(root.join("src/sub/b.md"), "B").unwrap();
    fs::write(root.join("src/image.png"), b"image").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let mut shown = Value::Null;
    let (out, _) = terminal::terminal(
        &fixture,
        port,
        &["-C", "notes", "move", "src", "dst", "--format", "json"],
        false,
        0,
        Some("y\r"),
        |preview| {
            let answer = preview
                .lines()
                .find_map(|line| serde_json::from_str::<Value>(line).ok())
                .unwrap();
            assert_eq!(
                answer["report"]["forecast"]["left_behind"],
                json!(["src/image.png"])
            );
            shown = answer["report"]["plan"].clone();
            assert!(!root.join("dst").exists());
            cli(
                &fixture,
                port,
                &[
                    "new",
                    "src/late.md",
                    "--content",
                    "late",
                    "--yes",
                    "--vault",
                    "notes",
                ],
                0,
            );
        },
    );
    let answer: Value = serde_json::from_str(&out).unwrap();
    let plan = &answer["report"]["plan"];
    assert_eq!(plan, &shown);
    assert_eq!(plan["vault"]["by"], "resolved");
    assert_eq!(plan["operations"].as_array().unwrap().len(), 2);
    assert_eq!(fs::read(root.join("dst/a.md")).unwrap(), b"A");
    assert_eq!(fs::read(root.join("dst/sub/b.md")).unwrap(), b"B");
    assert_eq!(fs::read(root.join("src/image.png")).unwrap(), b"image");
    assert_eq!(fs::read(root.join("src/late.md")).unwrap(), b"late");
    assert!(!root.join("src/a.md").exists() && !root.join("src/sub/b.md").exists());
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn delete_shows_the_new_destination_before_and_after_approval() {
    let (fixture, served, port, bearer) = host("cli-delete-retarget", "");
    let root = a_vault(&fixture, "notes");
    fs::create_dir(root.join("archive")).unwrap();
    fs::create_dir(root.join("other")).unwrap();
    fs::write(root.join("agenda.md"), "# Current\n").unwrap();
    fs::write(root.join("archive/agenda.md"), "# Archived\n").unwrap();
    fs::write(root.join("other/refs.md"), "See [[agenda]].\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let (applied, _) = terminal::terminal(
        &fixture,
        port,
        &[
            "--vault",
            "notes",
            "delete",
            "agenda.md",
            "--allow-broken-links",
        ],
        false,
        0,
        Some("y\r"),
        |preview| {
            assert!(
                preview.lines().any(|line| line.contains("other/refs.md")
                    && line.contains("retargeted")
                    && line.contains("from \"agenda.md\" to \"archive/agenda.md\"")),
                "{preview}"
            );
        },
    );
    assert!(
        applied.contains("  - deleted  agenda.md\n")
            && applied.contains("Link warning in \"other/refs.md\": wikilink \"agenda\" (retargeted) from \"agenda.md\" to \"archive/agenda.md\""),
        "{applied}"
    );
    assert!(!root.join("agenda.md").exists());
    assert_eq!(
        fs::read(root.join("other/refs.md")).unwrap(),
        b"See [[agenda]].\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn direct_writes_warn_about_changed_resolution_in_untouched_holders() {
    let (fixture, served, port, bearer) = host("cli-link-resolution", "");
    let root = a_vault(&fixture, "notes");
    fs::create_dir(root.join("p")).unwrap();
    fs::write(root.join("p/n.md"), "N\n").unwrap();
    fs::write(root.join("old.md"), "Old\n").unwrap();
    let holder = "See [[n]] and [old](old.md).\n";
    fs::write(root.join("refs.md"), holder).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    for (args, target, warning) in [
        (
            &["new", "q/n.md", "--content", "Other\n"][..],
            "  + created         q/n.md\n",
            "wikilink \"n\" (made_ambiguous)",
        ),
        (
            &["delete", "old.md", "--allow-broken-links"][..],
            "  - deleted  old.md\n",
            "Markdown link \"old.md\" (left_broken)",
        ),
    ] {
        let applied = cli(
            &fixture,
            port,
            &[&["-C", "notes"][..], args, &["--yes"]].concat(),
            0,
        )
        .stdout_text();
        assert!(applied.contains(target), "{applied}");
        assert!(
            applied.contains(&format!("Link warning in \"refs.md\": {warning}")),
            "{applied}"
        );
        assert!(!applied.contains("  refs.md"), "{applied}");
        assert_eq!(fs::read_to_string(root.join("refs.md")).unwrap(), holder);
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn delete_refuses_backlinks_until_the_caller_chooses_their_fate() {
    let (fixture, served, port, bearer) = host("cli-delete", "");
    let root = a_vault(&fixture, "notes");
    let before = "See [[-old#Part|title]] and [label](-old.md#Part).\n";
    fs::write(root.join("holder.md"), before).unwrap();
    fs::write(root.join("-old.md"), "# Part\n").unwrap();
    fs::write(root.join("-new.md"), "# Part\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let request = |options: &[&str], exit| {
        cli(
            &fixture,
            port,
            &[
                &["delete", "--vault", "notes"][..],
                options,
                &["--", "-old.md"],
            ]
            .concat(),
            exit,
        )
    };
    let refusal = request(&["--yes", "--force", "--format", "jsonl"], 22);
    let error = plan_error(&refusal, "vault/plan-refused");
    let reason = &error["error"]["detail"]["unresolved"][0]["reason"];
    assert_eq!(reason["holders"], json!(["holder.md"]));
    assert_eq!(reason["total"], 2);
    let text = request(&["--yes"], 22).stderr_text();
    for phrase in [
        "nothing was written",
        "holder.md",
        "--rewrite-to",
        "--allow-broken-links",
    ] {
        assert!(text.contains(phrase), "{phrase}: {text}");
    }
    let plan = json!({"plan":"operations","vault":address("notes"),"operations":[
        {"kind":"delete_document","fields":{"path":"-old.md"}}
    ]});
    fs::write(
        fixture.sandbox.work_dir().join("delete.json"),
        plan.to_string(),
    )
    .unwrap();
    let message = cli(&fixture, port, &["apply", "delete.json", "--dry-run"], 22).stderr_text();
    assert!(
        message.contains("rewrite_to")
            && message.contains("allow_broken_links")
            && !message.contains("--rewrite-to")
            && !message.contains("--allow-broken-links"),
        "{message}"
    );
    let broken = request(&["--allow-broken-links", "--format", "json"], 0);
    let preview: Value = serde_json::from_slice(&broken.stdout).unwrap();
    let native = json_of(&call::<DeleteParams>(
        port,
        &bearer,
        Verb::Delete,
        &json!({
            "vault":address("notes"), "mode":"preview", "path":"-old.md", "allow_broken_links":true
        }),
    ));
    assert_eq!(
        support::unapproved(preview.clone()),
        support::unapproved(native)
    );
    let warnings = request(&["--allow-broken-links"], 0).stdout_text();
    assert!(
        warnings.contains("left_broken")
            && warnings.contains("holder.md")
            && warnings.contains("Markdown link")
            && warnings.contains("wikilink"),
        "{warnings}"
    );
    let redirect = request(&["--rewrite-to=-new", "--dry-run"], 0).stdout_text();
    assert!(
        redirect.contains("- delete document        -old.md")
            && redirect.contains("redirect backlinks to \"-new\"\n")
            && redirect.contains("\"-old\" → \"-new\"\n")
            && redirect.contains("\"-old.md\" → \"-new.md\"\n"),
        "{redirect}"
    );
    assert_eq!(fs::read_to_string(root.join("holder.md")).unwrap(), before);
    assert_eq!(fs::read(root.join("-old.md")).unwrap(), b"# Part\n");
    let applied = request(&["--rewrite-to=-new", "--yes"], 0).stdout_text();
    assert!(
        applied.contains("  - deleted  -old.md\n") && applied.contains("  ~ changed  holder.md\n"),
        "{applied}"
    );
    assert!(!root.join("-old.md").exists());
    assert_eq!(
        fs::read_to_string(root.join("holder.md")).unwrap(),
        "See [[-new#Part|title]] and [label](-new.md#Part).\n"
    );
    let result = report(
        &fixture,
        port,
        &["delete", "--allow-broken-links", "--yes", "--", "-new.md"],
    );
    assert_eq!(
        result["report"]["targets"],
        json!([{"path":"-new.md","result":"wrote"}])
    );
    assert_eq!(
        result["report"]["links"],
        json!([
            {"advisory":"left_broken","link":{"holder":"holder.md","syntax":"markdown","address":"-new.md"}},
            {"advisory":"left_broken","link":{"holder":"holder.md","syntax":"wikilink","address":"-new"}}
        ])
    );
    assert!(!root.join("-new.md").exists());
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn approval_distinguishes_skipped_occurrences_inside_a_changed_document() {
    let (fixture, served, port, bearer) = host("cli-partial-links", "");
    let root = a_vault(&fixture, "notes");
    let header = "---\nrelated: [\"[[old]]\"]\n---\n";
    fs::write(root.join("old.md"), "# Old\n").unwrap();
    fs::write(root.join("new.md"), "# New\n").unwrap();
    for (file, address) in [("same.md", "old"), ("different.md", "old.md")] {
        fs::write(root.join(file), format!("{header}See [[{address}]].\n")).unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let (applied, _) = terminal::terminal(
        &fixture,
        port,
        &["-C", "notes", "delete", "old.md", "--rewrite-to", "new"],
        false,
        0,
        Some("y\r"),
        |preview| {
            let preview = terminal::plain(preview);
            for holder in ["same.md", "different.md"] {
                assert!(
                    preview.contains(&format!(
                        "\"{holder}\"  Only writable occurrences of wikilink \"old\""
                    )),
                    "{preview}"
                );
            }
            assert!(preview.contains("\"old.md\" → \"new.md\""), "{preview}");
            let skipped = |line: &str| {
                line.contains("rewrite wikilink") && line.contains("\"old\" → \"new\"")
            };
            assert!(!preview.lines().any(skipped), "{preview}");
        },
    );
    for file in ["same.md", "different.md"] {
        assert!(
            applied.contains(&format!("  ~ changed  {file}")),
            "{applied}"
        );
        assert!(
            applied.contains(&format!(
                "Link warning in \"{file}\": wikilink \"old\" (skipped_unplaced)"
            )),
            "{applied}"
        );
    }
    for (file, address) in [("same.md", "new"), ("different.md", "new.md")] {
        assert_eq!(
            fs::read_to_string(root.join(file)).unwrap(),
            format!("{header}See [[{address}]].\n")
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn a_skipped_frontmatter_rewrite_is_reported_for_changed_and_unchanged_holders() {
    let (fixture, served, port, bearer) = host("cli-skip-rewrite", "");
    let root = a_vault(&fixture, "notes");
    let project = "---\nrelated: [\"[[old]]\"]\n---\n# Project\n";
    fs::write(root.join("old.md"), "# Old\n").unwrap();
    fs::write(root.join("new.md"), "# New\n").unwrap();
    fs::write(root.join("project.md"), project).unwrap();
    let header = "---\nrelated: [\"[[old]]\"]\n---\n";
    fs::write(root.join("note.md"), format!("{header}See [[old]].\n")).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let run = |mode| {
        cli(
            &fixture,
            port,
            &["--vault", "notes", "rewrite-wikilink", "old", "new", mode],
            0,
        )
        .stdout_text()
    };
    let preview = run("--dry-run");
    let applied = run("--yes");
    // A new request now matches only the two unplaced links.
    let skipped = run("--yes");
    assert!(skipped.contains("    unchanged  note.md\n"), "{skipped}");
    assert_eq!(
        fs::read_to_string(root.join("project.md")).unwrap(),
        project
    );
    assert_eq!(
        fs::read_to_string(root.join("note.md")).unwrap(),
        format!("{header}See [[new]].\n")
    );
    assert!(applied.contains("  ~ changed    note.md\n"), "{applied}");
    for text in [&preview, &applied, &skipped] {
        for holder in ["note.md", "project.md"] {
            assert!(
                text.contains(&format!(
                    "Link warning in \"{holder}\": wikilink \"old\" (skipped_unplaced)"
                )),
                "{text}"
            );
        }
        assert!(
            text.lines()
                .any(|line| line.split_whitespace().eq(["unchanged", "project.md"]))
                && !text.contains("already landed"),
            "{text}"
        );
    }
    assert!(
        preview.contains("skipped_unplaced")
            && !preview
                .lines()
                .any(|line| line.contains("rewrite wikilink ") && line.contains(" project.md "))
            && preview.contains("\"note.md\"  Only writable occurrences"),
        "{preview}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn retry_reports_only_verified_warnings_after_a_holder_lands() {
    let (fixture, served, port, bearer) = host("cli-link-retry", "");
    let root = a_vault(&fixture, "notes");
    let locked = root.join("later");
    fs::create_dir(&locked).unwrap();
    let header = "---\nrefs: [\"[[old]]\"]\n---\n";
    let before = format!("{header}See [[old]].\n");
    let after = format!("{header}See [[new]].\n");
    fs::write(root.join("old.md"), "Old\n").unwrap();
    fs::write(root.join("new.md"), "New\n").unwrap();
    fs::write(root.join("a.md"), &before).unwrap();
    fs::write(locked.join("b.md"), format!("{before}Later.\n")).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    set_mode(&locked, 0o555);
    let partial = cli(
        &fixture,
        port,
        &[
            "-C",
            "notes",
            "rewrite-wikilink",
            "old",
            "new",
            "--yes",
            "--format",
            "json",
        ],
        6,
    );
    set_mode(&locked, 0o755);
    let error = plan_error(&partial, "vault/plan-interrupted");
    let detail = &error["error"]["detail"];
    assert_eq!(detail["landed"], json!(["a.md"]));
    assert_eq!(fs::read_to_string(root.join("a.md")).unwrap(), after);
    assert_eq!(
        fs::read_to_string(locked.join("b.md")).unwrap(),
        format!("{before}Later.\n")
    );
    fs::write(
        fixture.sandbox.work_dir().join("retry.json"),
        detail["plan"].to_string(),
    )
    .unwrap();

    let checked = cli(
        &fixture,
        port,
        &["apply", "retry.json", "--dry-run", "--format", "json"],
        0,
    );
    let answer: Value = serde_json::from_slice(&checked.stdout).unwrap();
    let forecast = &answer["report"]["forecast"];
    assert_eq!(forecast["incomplete_link_holders"], json!(["a.md"]));
    assert_eq!(
        forecast["links"],
        json!([{
            "advisory":"skipped_unplaced","link":{"holder":"later/b.md","syntax":"wikilink","address":"old"}
        }])
    );
    let preview = cli(&fixture, port, &["apply", "retry.json", "--dry-run"], 0).stdout_text();
    let applied = cli(&fixture, port, &["apply", "retry.json", "--yes"], 0).stdout_text();
    assert!(
        applied.contains("    already landed  a.md\n")
            && applied.contains("  ~ changed         later/b.md\n"),
        "{applied}"
    );
    assert_eq!(fs::read_to_string(root.join("a.md")).unwrap(), after);
    assert_eq!(
        fs::read_to_string(locked.join("b.md")).unwrap(),
        format!("{after}Later.\n")
    );
    for text in [&applied, &preview] {
        assert!(!text.contains("Link warning in \"a.md\""), "{text}");
        assert!(
            text.contains("Link warnings incomplete for \"a.md\""),
            "{text}"
        );
        assert!(
            text.contains("Link warning in \"later/b.md\": wikilink \"old\" (skipped_unplaced)"),
            "{text}"
        );
    }
    // Once both holders have landed, neither original is available.
    let replay = cli(
        &fixture,
        port,
        &["apply", "retry.json", "--yes", "--format", "json"],
        0,
    );
    let answer: Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert_eq!(answer["report"]["plan"], detail["plan"]);
    assert_eq!(answer["report"]["links"], json!([]));
    assert_eq!(
        answer["report"]["incomplete_link_holders"],
        json!(["a.md", "later/b.md"])
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn rewrite_repairs_a_broken_wikilink_without_changing_markdown_or_anchors() {
    let (fixture, served, port, bearer) = host("cli-rewrite", "");
    let root = a_vault(&fixture, "notes");
    let holder = root.join("refs.md");
    let before = "---\nref: '[[Missing]]'\n---\n![[-lost#Part|shown]] [here](-lost.md#Part)\n";
    fs::write(&holder, before).unwrap();
    fs::write(root.join("-found.md"), "# Part\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = ["rewrite-wikilink", "--", "-lost", "-found"];
    let native = json_of(&call::<RewriteWikilinkParams>(
        port,
        &bearer,
        Verb::RewriteWikilink,
        &json!({
            "vault":address("notes"),"mode":"preview","old":"-lost","new":"-found"
        }),
    ));
    assert_eq!(
        support::unapproved(report(&fixture, port, &args)),
        support::unapproved(native.clone())
    );
    let preview = cli(
        &fixture,
        port,
        &[&["--vault", "notes"][..], &args].concat(),
        0,
    )
    .stdout_text();
    assert!(
        preview.contains("  ~ retarget wikilinks  \"-lost\"   →  \"-found\"\n")
            && preview.contains("  ~ rewrite wikilink    refs.md      \"-lost\" → \"-found\"\n"),
        "{preview}"
    );
    assert_eq!(fs::read_to_string(&holder).unwrap(), before);
    let result = report(
        &fixture,
        port,
        &["rewrite-wikilink", "--yes", "--", "-lost", "-found"],
    );
    assert_eq!(result["report"]["plan"], native["report"]["plan"]);
    assert_eq!(
        fs::read_to_string(&holder).unwrap(),
        "---\nref: '[[Missing]]'\n---\n![[-found#Part|shown]] [here](-lost.md#Part)\n"
    );
    report(
        &fixture,
        port,
        &["rewrite-wikilink", "Missing", "alpha", "--yes"],
    );
    assert!(fs::read_to_string(&holder).unwrap().contains("[[alpha]]"));
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn ambiguous_rewrite_identifies_the_end_and_candidates_without_writing() {
    let (fixture, served, port, bearer) = host("cli-rewrite-refusal", "");
    let root = a_vault(&fixture, "notes");
    for folder in ["x", "y"] {
        fs::create_dir(root.join(folder)).unwrap();
        fs::write(root.join(folder).join("twin.md"), "twin").unwrap();
    }
    let before = fs::read(root.join("alpha.md")).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    for (old, new, end) in [("twin", "beta", "old"), ("beta", "twin", "target")] {
        let args = ["rewrite-wikilink", old, new, "--vault", "notes", "--yes"];
        let out = cli(
            &fixture,
            port,
            &[&args[..], &["--format", "json"]].concat(),
            22,
        );
        let refusal = plan_error(&out, "vault/plan-refused");
        let reason = &refusal["error"]["detail"]["unresolved"][0]["reason"];
        assert_eq!(reason["end"], end);
        assert_eq!(reason["candidates"]["total"], 2);
        let text = cli(&fixture, port, &args, 22).stderr_text();
        assert!(
            text.contains("Use one of these paths")
                && text.contains("x/twin.md")
                && text.contains("y/twin.md")
                && text.contains("nothing was written"),
            "{text}"
        );
        assert_eq!(fs::read(root.join("alpha.md")).unwrap(), before);
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn a_move_refusal_names_an_already_landed_destination_and_publishes_nothing() {
    let (fixture, served, port, bearer) = host("cli-move-landed", "");
    let root = a_vault(&fixture, "notes");
    let source = fs::read_to_string(root.join("beta.md")).unwrap();
    let untouched = fs::read(root.join("delta.md")).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let (out, err) = terminal::terminal(
        &fixture,
        port,
        &[
            "move", "--vault", "notes", "beta.md", "new.md", "--format", "jsonl",
        ],
        false,
        22,
        Some("yes\r"),
        |preview| {
            assert!(
                preview.contains("new.md") && preview.contains("alpha.md"),
                "{preview}"
            );
            assert!(!root.join("new.md").exists());
            // Another writer completes just the destination and changes a link holder.
            report(
                &fixture,
                port,
                &["new", "new.md", "--content", &source, "--yes"],
            );
            report(
                &fixture,
                port,
                &[
                    "edit",
                    "alpha.md",
                    "--replace-body",
                    "--content",
                    "changed\n",
                    "--yes",
                ],
            );
        },
    );
    assert!(out.is_empty());
    let refusal = err
        .lines()
        .find_map(|line| {
            // Terminal reset escapes can precede the refusal on the same line.
            let value = serde_json::from_str::<Value>(&line[line.find('{')?..]).ok()?;
            (value["error"]["code"] == "vault/plan-refused").then_some(value)
        })
        .unwrap_or_else(|| panic!("{err}"));
    let detail = &refusal["error"]["detail"];
    assert_eq!(detail["landed"], json!(["new.md"]));
    assert_eq!(detail["unresolved"][0]["reason"]["kind"], "part_landed");
    assert_eq!(fs::read_to_string(root.join("new.md")).unwrap(), source);
    assert_eq!(fs::read_to_string(root.join("beta.md")).unwrap(), source);
    assert_eq!(fs::read(root.join("delta.md")).unwrap(), untouched);
    assert_eq!(
        fs::read_to_string(root.join("alpha.md")).unwrap(),
        "---\nstatus: draft\n---\nchanged\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn invalid_link_requests_stop_before_connecting() {
    let fixture = Fixture::new("cli-links-usage");
    let port = free_port();
    for args in [
        &["move", "doc.md", "folder"][..],
        &["move", "folder", "doc.md"],
        &["delete", "../doc.md"],
        &["delete", "doc.md", "--rewrite-to", "a#part"],
        &[
            "delete",
            "doc.md",
            "--rewrite-to",
            "a",
            "--allow-broken-links",
        ],
        &["rewrite-wikilink", "a#part", "b"],
        &["rewrite-wikilink", "a", "b#^part"],
    ] {
        cli(&fixture, port, args, 2);
    }
}

/// A heading ending in a backslash is reached through either spelling of the
/// escaped bar, a missing one is reported under the anchor as read, and repair
/// and move write the bar the author escaped, over the CLI and MCP alike.
#[test]
fn an_escaped_bar_reaches_a_heading_ending_in_a_backslash() {
    let (fixture, served, port, bearer) = host("cli-escaped-bar", "");
    let root = a_vault(&fixture, "notes");
    let holder = root.join("links.md");
    let before = concat!(
        r"[[target#Release notes for C:\|a]] [[target#Release notes for C:\\|b]]",
        "\n\n| x | y |\n| --- | --- |\n",
        r"| [[target#Release note for C:\|c]] | [[target#Nope\|d]] |",
        "\n\n",
        r"[[target#Release notes for C|e]] [[target#Nope\\|f]]",
        "\n",
    );
    fs::write(&holder, before).unwrap();
    fs::write(root.join("target.md"), "## Release notes for C:\\\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);

    let missing = [
        r"target#Release note for C:",
        r"target#Nope",
        r"target#Release notes for C",
        r"target#Nope\",
    ];
    let page = |args: &[&str]| -> Value {
        let asked = [&["--vault", "notes", "--format", "json"][..], args].concat();
        serde_json::from_slice(&cli(&fixture, port, &asked, 0).stdout).unwrap()
    };
    let validate = page(&["validate", "--path", "links.md"]);
    let native = mcp(
        port,
        &bearer,
        "validate",
        &json!({"vault":address("notes"), "kinds":[], "summary":false, "predicates":[{"op":"path","glob":"links.md"}]}),
    );
    for answer in [&validate, &native] {
        let text = answer.to_string();
        let targets: Vec<_> = answer["report"]["page"]["rows"]
            .as_array()
            .unwrap_or_else(|| panic!("{text}"))
            .iter()
            .map(|row| {
                assert_eq!(row["kind"], "link/missing-heading", "{text}");
                row["target"].as_str().unwrap()
            })
            .collect();
        assert_eq!(targets, missing, "{text}");
    }

    let resolved = page(&["get", "links.md", "--col", "links"]);
    let native = mcp(
        port,
        &bearer,
        "get",
        &json!({"vault":address("notes"), "targets":["links.md"], "columns":[{"col":"links"}]}),
    );
    for answer in [&resolved, &native] {
        let text = answer.to_string();
        assert_eq!(text.matches(r#""health":"healthy""#).count(), 6, "{text}");
    }

    let kind = [
        "repair",
        "--kind",
        "link/missing-heading",
        "--threshold",
        "suggested",
    ];
    let preview = report(&fixture, port, &[&kind[..], &["--dry-run"]].concat());
    let native = mcp_preview(
        port,
        &bearer,
        "repair",
        &json!({"vault":address("notes"), "kinds":["link/missing-heading"], "threshold":"suggested"}),
    );
    assert_eq!(
        support::unapproved(preview.clone()),
        support::unapproved(native)
    );
    assert_eq!(fs::read_to_string(&holder).unwrap(), before);
    // The link in the table stays: a doubled backslash would end its cell.
    let skipped = preview["report"]["plan"]["provenance"]["skipped"].to_string();
    assert!(skipped.contains("link_not_rewritable"), "{skipped}");
    report(&fixture, port, &[&kind[..], &["--yes"]].concat());
    let repaired = before.replace("notes for C|e", r"notes for C:\\|e");
    assert_eq!(fs::read_to_string(&holder).unwrap(), repaired);
    let left = page(&["validate", "--path", "links.md"]);
    let text = left.to_string();
    assert_eq!(
        left["report"]["page"]["rows"].as_array().unwrap().len(),
        3,
        "{text}"
    );

    report(&fixture, port, &["move", "--yes", "target.md", "first.md"]);
    let moved = repaired.replace("[[target", "[[first");
    assert_eq!(fs::read_to_string(&holder).unwrap(), moved);
    mcp_in_full(
        port,
        &bearer,
        "move",
        &json!({"vault":address("notes"), "from":"first.md", "to":"second.md"}),
    );
    assert_eq!(
        fs::read_to_string(&holder).unwrap(),
        moved.replace("[[first", "[[second")
    );
    // An edit of the heading alone judges the untouched links again, the
    // escaped one that reaches it through its backslash included.
    let missing_once = |count: usize| {
        let started = std::time::Instant::now();
        loop {
            let answer = page(&["validate", "--path", "links.md"]);
            let found = answer["report"]["page"]["rows"].as_array().map(Vec::len);
            if found == Some(count) {
                return;
            }
            assert!(started.elapsed().as_secs() < 20, "{count}: {answer}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    fs::write(root.join("second.md"), "## Gone\n").unwrap();
    missing_once(6);
    fs::write(root.join("second.md"), "## Release notes for C:\\\n").unwrap();
    missing_once(3);
    assert_eq!(served.terminate().0.code(), Some(0));
}
