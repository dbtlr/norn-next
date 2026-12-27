//! Standalone tool guidance on both transports.
use super::*;
use crate::support::cli_graph;

#[test]
fn help_examples_match_the_paired_skill_examples() {
    let (fixture, served, port, bearer) = host("help-pairs");
    let pairs: Vec<_> = cli_graph::installed_skill(&fixture)
        .into_iter()
        .flat_map(|(_, text)| cli_graph::paired_examples(&text))
        .map(|(_, name, args)| json!({"name":name,"arguments":args}))
        .collect();
    let mut client = Client::modern(port, &bearer);
    let index = client.call("help", json!({}));
    for topic in index["structuredContent"]["topics"].as_array().unwrap() {
        let guide = client.call("help", json!({"topic":topic}));
        for example in guide["structuredContent"]["examples"].as_array().unwrap() {
            assert!(
                pairs.contains(example),
                "no matching skill example for {example}"
            );
        }
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The caller receives only tools/list and a way to call listed tools.
/// The setup and the independent check of the files stay outside it.
fn workflow(tools: &[Value], mut call: impl FnMut(&str, Value) -> Value) {
    let tool = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap();
    let schema = &tool("help")["inputSchema"];
    let index = call("help", json!({}));
    let topics = &index["topics"];
    assert_eq!(topics, &schema["properties"]["topic"]["enum"]);
    let unknown = call("help", json!({"topic":"all"}));
    assert_eq!(unknown["error"]["code"], "serve/bad-request");
    // Check even dynamic handoffs against the actual advertised inputs.
    let mut call = |name: &str, args: Value| {
        validator(&tool(name)["inputSchema"])
            .validate(&args)
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        call(name, args)
    };
    let mut examples = std::collections::BTreeMap::new();
    for topic in topics.as_array().unwrap() {
        let guide = call("help", json!({"topic":topic}));
        for example in guide["examples"].as_array().unwrap() {
            let name = example["name"].as_str().unwrap();
            assert_eq!(tool(name)["annotations"]["readOnlyHint"], true);
            examples.insert(name.to_owned(), example["arguments"].clone());
        }
    }
    let listed = call("vault_list", examples["vault_list"].clone());
    let name = &listed["registrations"][0]["name"];
    assert_eq!(name, "projects");
    let args = |tool: &str| {
        let mut args = examples[tool].clone();
        args["vault"]["name"] = name.clone();
        args
    };
    let read = call("get", args("get"));
    let document = &read["report"]["document"];
    assert_eq!(document["fields"]["value"]["status"]["raw"], "draft");
    assert!(document.get("body").is_none());

    check_pages(&mut call, args("find"));
    review_repairs(&mut call, args("validate"), args("repair_preview"));
    review_edit(
        &mut call,
        args("set_preview"),
        args("edit_preview"),
        args("vault_status"),
    );
    let mut init = args("init_preview");
    init["vault"]["name"] = listed["registrations"][1]["name"].clone();
    confirm_setup(&mut call, init, args("vault_migrate_preview"));
}

fn check_pages(call: &mut impl FnMut(&str, Value) -> Value, mut find: Value) {
    let mut bad = find.clone();
    let first = call("find", find.clone());
    let page = &first["report"]["page"];
    assert_eq!(page["rows"][0]["path"], "projects/plan.md");
    assert!(page["next"].is_string());
    find["after"] = page["next"].clone();
    let second = call("find", find);
    let page = &second["report"]["page"];
    assert_eq!(page["rows"][0]["path"], "retro.md");
    assert_eq!(page["moved"], json!([]));
    assert!(page["next"].is_null());
    bad["predicates"][0]["key"] = json!("unknown");
    assert_eq!(call("find", bad)["unsatisfied"][0]["key"], "unknown");
}

fn review_repairs(call: &mut impl FnMut(&str, Value) -> Value, validate: Value, mut repair: Value) {
    let findings = call("validate", validate.clone());
    assert_eq!(findings["unsatisfied"], json!([]));
    assert_eq!(findings["report"]["has_errors"], true);
    let issue = findings["report"]["by_kind"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["severity"] == "error")
        .unwrap();
    assert_eq!(issue["kind"], "field/required-missing");
    let skipped = call("repair_preview", repair.clone());
    assert_eq!(skipped["report"]["plan"]["operations"], json!([]));
    assert_eq!(
        skipped["report"]["plan"]["provenance"]["skipped"][0]["reason"],
        "no_declared_fix"
    );
    repair["kinds"] = json!([issue["kind"]]);
    let proposal = call("repair_preview", repair);
    let report = &proposal["report"];
    assert_eq!(report["outcome"], "previewed");
    assert_eq!(report["forecast"]["links"], json!([]));
    let plan = &report["plan"];
    assert_eq!(plan["transitions"][0]["path"], "retro.md");
    assert_eq!(plan["operations"].as_array().unwrap().len(), 1);
    assert_eq!(plan["operations"][0]["fields"]["field"], "status");
    assert_eq!(plan["operations"][0]["fields"]["value"], "todo");
    assert_eq!(plan["provenance"]["skipped"], json!([]));
    assert_eq!(
        call("validate", validate.clone())["report"],
        findings["report"]
    );

    // Approve just this fixture's one declared fix and return its whole plan.
    let applied = call("apply", json!({"plan":plan}));
    assert_eq!(&applied["report"]["plan"], plan);
    assert_eq!(
        applied["report"]["targets"],
        json!([{"path":"retro.md","result":"wrote"}])
    );
    assert_eq!(applied["report"]["links"], json!([]));
    let checked = call("validate", validate);
    assert_eq!(checked["report"]["has_errors"], false);
    assert_eq!(
        checked["report"]["by_kind"],
        json!([{"kind":"link/broken","severity":"warning","count":1}])
    );
    let check = call("apply_preview", json!({"plan":plan}));
    assert_eq!(check["report"]["forecast"]["landed"], json!(["retro.md"]));
}

fn review_edit(
    call: &mut impl FnMut(&str, Value) -> Value,
    set: Value,
    edit: Value,
    status: Value,
) {
    let stale = call("set_preview", set);
    let edit = call("edit_preview", edit);
    let reviewed = &edit["report"]["plan"];
    assert_eq!(reviewed["transitions"][0]["path"], "projects/plan.md");
    assert_eq!(edit["report"]["forecast"]["links"], json!([]));
    assert_eq!(
        &call("apply", json!({"plan":reviewed}))["report"]["plan"],
        reviewed
    );
    let refused = call("apply", json!({"plan":stale["report"]["plan"]}));
    assert_eq!(refused["error"]["code"], "vault/plan-refused");
    assert_eq!(call("vault_status", status)["shape"], "vault");
}

fn confirm_setup(call: &mut impl FnMut(&str, Value) -> Value, init: Value, migrate: Value) {
    let shown = call("init_preview", init.clone());
    assert_eq!(shown["outcome"], "scaffolded");
    let reviewed = &shown["report"]["plan"];
    assert_eq!(reviewed["transitions"][0]["path"], ".norn/schema.yaml");
    let approval = &shown["report"]["approval"];
    let setup = call("init", json!({"vault":init["vault"],"approve":approval}));
    assert_eq!(&setup["report"]["plan"], reviewed);
    assert_eq!(setup["report"]["outcome"], "applied");
    assert!(setup["reload_refused"].is_null());
    let migration = call("vault_migrate_preview", migrate);
    assert_eq!(migration["outcome"], "already_current");
}

#[test]
fn a_tool_only_caller_can_follow_help_over_http_and_text_only_stdio() {
    for revision in [LEGACY, MODERN] {
        for stdio in [false, true] {
            let (fixture, served, port, bearer) = host("help-workflow");
            let root = fixture.sandbox.work_dir().join("projects");
            std::fs::create_dir_all(root.join("projects")).unwrap();
            std::fs::create_dir(root.join(".norn")).unwrap();
            std::fs::write(root.join(".norn/schema.yaml"),
                "version: 1\nrules:\n  notes:\n    severity: error\n    match: {frontmatter: {type: note}}\n    required:\n      status: {default: todo}\n").unwrap();
            std::fs::write(
                root.join("projects/plan.md"),
                "---\ntype: note\nstatus: draft\n---\nShip the release plan.\n",
            )
            .unwrap();
            std::fs::write(
                root.join("retro.md"),
                "---\ntype: note\n---\n# Retro\nSee [[missing]].\n",
            )
            .unwrap();
            let starter = fixture.sandbox.work_dir().join("starter");
            std::fs::create_dir(&starter).unwrap();
            let mut client = if revision == LEGACY {
                Client::legacy(port, &bearer)
            } else {
                Client::modern(port, &bearer)
            };
            for (name, path) in [("projects", &root), ("starter", &starter)] {
                let result = client.call(
                    "vault_register",
                    json!({"registration":{"name":name,"root":path}}),
                );
                assert!(result.get("isError").is_none(), "{result}");
            }
            if stdio {
                let mut bridge = Bridge::start(&fixture, port);
                let rpc = if revision == LEGACY {
                    bridge.ask(&legacy_init(1));
                    bridge.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
                    request
                } else {
                    modern
                };
                let list = bridge.ask(&rpc(2, "tools/list", json!({})));
                let mut id = 2;
                workflow(list["result"]["tools"].as_array().unwrap(), |name, args| {
                    id += 1;
                    let frame = bridge.ask(&rpc(
                        id,
                        "tools/call",
                        json!({"name":name,"arguments":args}),
                    ));
                    let result = &frame["result"];
                    let text: Value =
                        serde_json::from_str(result["content"][0]["text"].as_str().unwrap())
                            .unwrap();
                    assert_eq!(result["isError"] == true, text.get("error").is_some());
                    text
                });
                bridge.close_stdin();
                assert!(bridge.wait().success());
            } else {
                workflow(&client.tools(), |name, args| {
                    let result = client.call(name, args);
                    assert_eq!(
                        result["isError"] == true,
                        result["structuredContent"].get("error").is_some()
                    );
                    result["structuredContent"].clone()
                });
            }
            assert!(
                std::fs::read_to_string(root.join("retro.md"))
                    .unwrap()
                    .contains("status: todo")
            );
            assert_eq!(
                std::fs::read_to_string(root.join("projects/plan.md")).unwrap(),
                "---\ntype: note\nstatus: draft\n---\nShip tomorrow.\n"
            );
            assert!(starter.join(".norn/schema.yaml").is_file());
            assert_eq!(served.terminate().0.code(), Some(0));
        }
    }
}
