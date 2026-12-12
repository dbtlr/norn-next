//! Repair advisories computed on the repair's snapshot.

use std::path::Path;

use norn_testkit::process::Sandbox;
use norn_wire::{ApplyMode, ApplyReport, RepairParams, VaultAddress};
use serde_json::{Value, json};

use crate::attach;

fn a_vault_under(
    label: &str,
    schema: &str,
    documents: &[(&str, &str)],
) -> (Sandbox, attach::Vault, attach::ServingHost) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    let vault_dir = root.join("vault");
    std::fs::create_dir_all(vault_dir.join(".norn")).expect("create .norn");
    std::fs::write(vault_dir.join(".norn/schema.yaml"), schema).expect("write the schema");
    for (name, text) in documents {
        let at = vault_dir.join(name);
        std::fs::create_dir_all(at.parent().expect("a parent")).expect("make the folder");
        std::fs::write(at, text).expect("write a document");
    }
    let vault = attach::Vault::adopt(&root).unmeasured();
    let host = vault.host();
    (sandbox, vault, host)
}

fn advisories(host: &attach::ServingHost, vault: &attach::Vault) -> Value {
    let _lease = attach::attach_and_wait(host, vault.name());
    let answer = host
        .repair(RepairParams::new(
            VaultAddress::name(vault.name().clone()),
            ApplyMode::Preview,
        ))
        .expect("repair starts")
        .wait()
        .expect("repair answers");
    let ApplyReport::Previewed { plan, .. } = answer.report else {
        panic!("repair previews");
    };
    serde_json::to_value(
        plan.provenance
            .expect("provenance")
            .advisories
            .expect("advisories"),
    )
    .expect("serialize advisories")["computed"]
        .clone()
}

fn item<'a>(advisories: &'a Value, kind: &str, key: &str) -> &'a Value {
    advisories["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["kind"] == kind && item["key"] == key)
        .expect("the advisory")
}

fn near_duplicate(advisories: &Value) -> Option<&Value> {
    advisories["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["kind"] == "near_duplicate_fields")
}

fn reload(host: &attach::ServingHost, vault: &attach::Vault, schema: &str) {
    std::fs::write(vault.path().join(".norn/schema.yaml"), schema).expect("rewrite schema");
    norn_testkit::wait::wait_until(
        "the schema reload",
        attach::reload_budget(attach::READY_LIMIT),
        || match host.reload(vault.name()) {
            Ok(_) => norn_testkit::wait::Observed::Met(()),
            Err(norn_host::ReloadRefusal::Unavailable(state)) => {
                norn_testkit::wait::Observed::pending(format!("{state:?}"))
            }
            Err(refused) => panic!("reload refused: {refused:?}"),
        },
    )
    .expect("reload converges");
}

fn apply_and_count_findings(host: &attach::ServingHost, vault: &attach::Vault) -> usize {
    let address = VaultAddress::name(vault.name().clone());
    host.repair(RepairParams::new(address.clone(), ApplyMode::Apply))
        .expect("repair starts")
        .wait()
        .expect("repair applies");
    let answer = host
        .validate(&norn_wire::ValidateParams::new(address))
        .expect("the findings");
    let norn_wire::ValidateReport::Findings { page, .. } = answer.answer.report else {
        panic!("the validate names findings");
    };
    page.rows.len()
}

const LEGACY_SPELLINGS: [(&str, &str); 3] = [
    ("a.md", "---\nlegacy key: one\n---\n"),
    ("b.md", "---\nlegacy key: two\n---\n"),
    ("c.md", "---\nlegacy_key: three\n---\n"),
];

#[test]
fn mixed_types_shapes_and_list_containers() {
    let (_sandbox, vault, host) = a_vault_under(
        "advisory-types-shapes-containers",
        "version: 1\n",
        &[
            (
                "zz-advisory/a.md",
                "---\nzz_kind: [one, one, 1, 1]\nzz_shape: one\nzz_n: [{k: v}, {k: w}]\nzz_map: [{k: v}, {k: w}]\n---\n",
            ),
            (
                "zz-advisory/b.md",
                "---\nzz_kind: 2\nzz_shape: [one, two]\nzz_n: [x]\nzz_map: x\n---\n",
            ),
            (
                "zz-advisory/c.md",
                "---\nzz_kind: 1.5\nzz_shape: {}\nzz_list: [[x], [y], z]\n---\n",
            ),
            (
                "zz-advisory/d.md",
                "---\nzz_kind: true\nzz_map: {k: v}\n---\n",
            ),
            ("zz-advisory/e.md", "---\nzz_kind: null\n---\n"),
            ("zz-advisory/f.md", "---\nzz_kind: {inside: value}\n---\n"),
        ],
    );
    let found = advisories(&host, &vault);
    let types = item(&found, "mixed_types", "zz_kind");
    assert_eq!(
        types["types"],
        json!([
            {"type":"boolean","documents":1}, {"type":"integer","documents":2},
            {"type":"map","documents":1}, {"type":"null","documents":1},
            {"type":"real","documents":1}, {"type":"string","documents":1}
        ])
    );
    assert_eq!(
        types["sample"],
        json!({"paths":["zz-advisory/a.md","zz-advisory/b.md","zz-advisory/c.md","zz-advisory/d.md","zz-advisory/e.md"],"total":6})
    );
    let shapes = item(&found, "mixed_shapes", "zz_shape");
    assert_eq!(
        shapes["shapes"],
        json!([
            {"shape":"scalar","documents":1}, {"shape":"sequence","documents":1},
            {"shape":"map","documents":1}
        ])
    );
    assert_eq!(
        shapes["sample"],
        json!({"paths":["zz-advisory/a.md","zz-advisory/b.md","zz-advisory/c.md"],"total":3})
    );
    assert_eq!(
        item(&found, "mixed_types", "zz_n")["types"],
        json!([{"type":"map","documents":1}, {"type":"string","documents":1}])
    );
    assert_eq!(
        item(&found, "mixed_types", "zz_list")["types"],
        json!([{"type":"sequence","documents":1}, {"type":"string","documents":1}])
    );
    assert_eq!(
        item(&found, "mixed_types", "zz_map")["types"],
        json!([{"type":"map","documents":2}, {"type":"string","documents":1}])
    );
    assert!(
        !found["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|item| item["kind"] == "undeclared_uniform" && item["key"] == "zz_n")
    );
}

#[test]
fn uniform_declarations_existing_rule_compatibility_and_escaping() {
    for (label, rules, total) in [
        (
            "selector",
            "rules:\n  existing:\n    match: {frontmatter: {zz_count: word}}\n",
            1,
        ),
        (
            "member",
            "rules:\n  existing:\n    one_of: {zz_count: {values: [word]}}\n",
            1,
        ),
        (
            "shape",
            "rules:\n  existing:\n    required: {zz_count: {default: [1]}}\n",
            0,
        ),
    ] {
        let (_sandbox, vault, host) = a_vault_under(
            &format!("advisory-declaration-refused-{label}"),
            &format!("version: 1\n{rules}"),
            &[("a.md", "---\nzz_count: 42\n---\n")],
        );
        let found = advisories(&host, &vault);
        assert!(
            !found["items"]
                .as_array()
                .expect("items")
                .iter()
                .any(|item| item["kind"] == "undeclared_uniform" && item["key"] == "zz_count"),
            "the {label} rule refuses the declaration"
        );
        assert_eq!(found["total"], total);
    }

    let rules = "rules:\n  existing:\n    match: {frontmatter: {zz_count: 42}}\n";
    let key = "zz: \"owner\"\u{7f}\u{85}\u{fffe}";
    let (_sandbox, vault, host) = a_vault_under(
        "advisory-declaration-admitted",
        &format!("version: 1\n{rules}"),
        &[
            (
                "zz-advisory/a.md",
                "---\nzz_count: 42\n\"zz: \\\"owner\\\"\\u007f\\u0085\\ufffe\": ['yes', 'no']\n---\n",
            ),
            (
                "zz-advisory/b.md",
                "---\n\"zz: \\\"owner\\\"\\u007f\\u0085\\ufffe\": ['yes']\n---\n",
            ),
        ],
    );
    let found = advisories(&host, &vault);
    let declaration = item(&found, "undeclared_uniform", "zz_count");
    assert_eq!(
        declaration["yaml"],
        "fields:\n  ? \"zz_count\"\n  : {type: number, shape: single}\n"
    );
    let uniform = item(&found, "undeclared_uniform", key);
    assert_eq!(uniform["type"], "string");
    assert_eq!(uniform["documents"], 2);
    assert_eq!(
        uniform["sample"],
        json!({"paths":["zz-advisory/a.md","zz-advisory/b.md"],"total":2})
    );
    assert_eq!(
        uniform["yaml"],
        concat!(
            "fields:\n  ? ",
            r#""zz: \"owner\"\u007f\u0085\ufffe""#,
            "\n  : {type: text, shape: list}\n"
        )
    );
    let decl_a = declaration["yaml"].as_str().expect("yaml");
    let decl_b = uniform["yaml"]
        .as_str()
        .expect("yaml")
        .strip_prefix("fields:\n")
        .expect("fields header");
    let schema = format!("version: 1\n{decl_a}{decl_b}{rules}");
    let parsed =
        norn_config::schema::VaultSchema::parse(schema.as_bytes()).expect("the declarations load");
    assert!(parsed.field(key).is_some());
    reload(&host, &vault, &schema);
    let next = advisories(&host, &vault);
    assert!(
        !next["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|item| item["kind"] == "undeclared_uniform")
    );
}

#[test]
fn near_duplicate_targets_from_creation_default_tag_carrier_and_required_rule() {
    {
        let creation = "creatable:\n  named:\n    target: 'new/{{seq}}.md'\n    frontmatter_defaults: {zz_name: saved}\n";
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-creation-target",
            &format!("version: 1\n{creation}"),
            &[
                ("a.md", "---\nZZ Name: one\n---\n"),
                ("b.md", "---\nZZ Name: two\n---\n"),
                ("c.md", "---\nzz_name: three\n---\n"),
            ],
        );
        let found = advisories(&host, &vault);
        let yaml = "rules:\n  near_duplicate_1:\n    forbidden:\n      ? \"ZZ Name\"\n      : {rename_to: \"zz_name\"}\n";
        assert_eq!(
            near_duplicate(&found).expect("near duplicates")["yaml"],
            yaml
        );
        let schema = format!("version: 1\n{creation}{yaml}");
        norn_config::schema::VaultSchema::parse(schema.as_bytes()).expect("the rename loads");
        reload(&host, &vault, &schema);
        assert_eq!(apply_and_count_findings(&host, &vault), 0);
        assert!(near_duplicate(&advisories(&host, &vault)).is_none());
    }
    {
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-tag-carrier-target",
            "version: 1\n",
            &[
                ("a.md", "---\nTags: []\n---\n"),
                ("b.md", "---\nTags: []\n---\n"),
                ("c.md", "---\ntags: []\n---\n"),
            ],
        );
        let found = advisories(&host, &vault);
        let yaml = "rules:\n  near_duplicate_1:\n    forbidden:\n      ? \"Tags\"\n      : {rename_to: \"tags\"}\n";
        assert_eq!(
            near_duplicate(&found).expect("near duplicates")["yaml"],
            yaml
        );
        let schema = format!("version: 1\n{yaml}");
        norn_config::schema::VaultSchema::parse(schema.as_bytes()).expect("the rename loads");
        reload(&host, &vault, &schema);
        assert_eq!(apply_and_count_findings(&host, &vault), 0);
        assert!(near_duplicate(&advisories(&host, &vault)).is_none());
    }
    {
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-required-target",
            "version: 1\nrules:\n  named:\n    required: {zz_name: null}\n",
            &[
                ("a.md", "---\nZZ Name: one\n---\n"),
                ("b.md", "---\nZZ Name: two\n---\n"),
                ("c.md", "---\nzz_name: three\n---\n"),
            ],
        );
        let found = advisories(&host, &vault);
        let yaml = "rules:\n  near_duplicate_1:\n    forbidden:\n      ? \"ZZ Name\"\n      : {rename_to: \"zz_name\"}\n";
        assert_eq!(
            near_duplicate(&found).expect("near duplicates")["yaml"],
            yaml
        );
        let schema = format!("version: 1\n{yaml}  named:\n    required: {{zz_name: null}}\n");
        norn_config::schema::VaultSchema::parse(schema.as_bytes()).expect("the rename loads");
        reload(&host, &vault, &schema);
        assert_eq!(apply_and_count_findings(&host, &vault), 0);
        assert!(near_duplicate(&advisories(&host, &vault)).is_none());
    }
}

#[test]
fn near_duplicate_forbidden_target_exclusions() {
    {
        let fields = "fields:\n  zz_name: {type: text}\n";
        let rules = "  required:\n    match: {path: 'required/**'}\n    required: {'ZZ Name': null}\n  forbidden:\n    match: {path: 'forbidden/**'}\n    forbidden: {'ZZ Name': null}\n";
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-forbidden-named-target",
            &format!("version: 1\n{fields}rules:\n{rules}"),
            &[
                ("required/a.md", "---\nZZ Name: one\n---\n"),
                ("b.md", "---\nzz.name: two\n---\n"),
                ("c.md", "---\nzz.name: three\n---\n"),
                ("d.md", "---\nzz_name: four\n---\n"),
            ],
        );
        let found = advisories(&host, &vault);
        let yaml = "rules:\n  near_duplicate_1:\n    forbidden:\n      ? \"zz.name\"\n      : {rename_to: \"zz_name\"}\n";
        assert_eq!(
            near_duplicate(&found).expect("near duplicates")["yaml"],
            yaml
        );
        let schema = format!("version: 1\n{fields}{yaml}{rules}");
        norn_config::schema::VaultSchema::parse(schema.as_bytes()).expect("the rename loads");
    }
    {
        let schema =
            "version: 1\nrules:\n  old:\n    forbidden: {'ZZ Name': null, zz_name: null}\n";
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-every-spelling-forbidden",
            schema,
            &[
                ("a.md", "---\nZZ Name: one\n---\n"),
                ("b.md", "---\nzz_name: two\n---\n"),
            ],
        );
        let found = advisories(&host, &vault);
        assert_eq!(
            near_duplicate(&found).expect("near duplicates")["yaml"],
            "rules: {}\n"
        );
        assert_eq!(apply_and_count_findings(&host, &vault), 2);
        assert_eq!(
            near_duplicate(&advisories(&host, &vault)).expect("the group remains")["spellings"],
            json!([{"key":"ZZ Name","documents":1},{"key":"zz_name","documents":1}])
        );
    }
    {
        let schema = "version: 1\nrules:\n  old:\n    match: {path: 'scoped/**'}\n    forbidden: {zz_name: remove}\n";
        let outside = "---\nzz_name: kept\n---\n";
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-scoped-forbidden-fix",
            schema,
            &[
                ("scoped/a.md", "---\nzz_name: removed\n---\n"),
                ("outside/a.md", outside),
                ("outside/b.md", "---\nZZ Name: one\n---\n"),
                ("outside/c.md", "---\nZZ Name: two\n---\n"),
            ],
        );
        assert_eq!(
            near_duplicate(&advisories(&host, &vault)).expect("near duplicates")["yaml"],
            "rules: {}\n"
        );
        assert_eq!(apply_and_count_findings(&host, &vault), 0);
        assert_eq!(
            std::fs::read_to_string(vault.path().join("outside/a.md")).expect("outside"),
            outside
        );
        assert_eq!(
            near_duplicate(&advisories(&host, &vault)).expect("the group remains")["spellings"],
            json!([{"key":"ZZ Name","documents":2},{"key":"zz_name","documents":1}])
        );
    }
    {
        let schema = "version: 1\nrules:\n  req:\n    match: {path: 'a/**'}\n    required: {zz_name: null}\n  ban:\n    match: {path: 'b/**'}\n    forbidden: {zz_name: null}\n";
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-named-and-forbidden-spelling",
            schema,
            &[
                ("a/x.md", "---\nzz_name: one\n---\n"),
                ("other/y.md", "---\nZZ Name: two\n---\n"),
                ("other/z.md", "---\nZZ Name: three\n---\n"),
            ],
        );
        assert_eq!(
            near_duplicate(&advisories(&host, &vault)).expect("near duplicates")["yaml"],
            "rules: {}\n"
        );
        assert_eq!(apply_and_count_findings(&host, &vault), 0);
        assert_eq!(
            near_duplicate(&advisories(&host, &vault)).expect("the group remains")["spellings"],
            json!([{"key":"ZZ Name","documents":2},{"key":"zz_name","documents":1}])
        );
    }
}

#[test]
fn near_duplicate_unfixed_and_removed_forbidden_spellings() {
    {
        let old = "  old:\n    forbidden: {legacy_key: null}\n";
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-unfixed-forbidden",
            &format!("version: 1\nrules:\n{old}"),
            &LEGACY_SPELLINGS,
        );
        let found = advisories(&host, &vault);
        let yaml = "rules:\n  near_duplicate_1:\n    forbidden:\n      ? \"legacy_key\"\n      : {rename_to: \"legacy key\"}\n";
        assert_eq!(
            near_duplicate(&found).expect("near duplicates")["yaml"],
            yaml
        );
        let schema = format!("version: 1\n{yaml}{old}");
        norn_config::schema::VaultSchema::parse(schema.as_bytes()).expect("the rename loads");
        reload(&host, &vault, &schema);
        assert_eq!(apply_and_count_findings(&host, &vault), 0);
        assert_eq!(
            std::fs::read_to_string(vault.path().join("c.md")).expect("the document"),
            "---\nlegacy key: three\n---\n"
        );
        assert!(near_duplicate(&advisories(&host, &vault)).is_none());
    }
    {
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-removed-forbidden",
            "version: 1\nrules:\n  old:\n    forbidden: {legacy_key: remove}\n",
            &LEGACY_SPELLINGS,
        );
        let found = advisories(&host, &vault);
        assert_eq!(
            near_duplicate(&found).expect("near duplicates")["yaml"],
            "rules: {}\n"
        );
        assert_eq!(apply_and_count_findings(&host, &vault), 0);
        assert_eq!(
            std::fs::read_to_string(vault.path().join("a.md")).expect("the document"),
            "---\nlegacy key: one\n---\n"
        );
        assert!(near_duplicate(&advisories(&host, &vault)).is_none());
    }
}

#[test]
fn near_duplicate_skips_for_judge_refusal_and_occupied_field() {
    {
        let fields = "fields:\n  zz_name: {type: number}\n";
        let text = "---\nZZ Name: unparseable\n---\n";
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-target-type-refuses",
            &format!("version: 1\n{fields}"),
            &[("a.md", text), ("b.md", "---\nzz_name: 42\n---\n")],
        );
        let found = advisories(&host, &vault);
        let yaml = near_duplicate(&found).expect("near duplicates")["yaml"]
            .as_str()
            .expect("yaml")
            .to_string();
        assert_eq!(
            yaml,
            "rules:\n  near_duplicate_1:\n    forbidden:\n      ? \"ZZ Name\"\n      : {rename_to: \"zz_name\"}\n"
        );
        let schema = format!("version: 1\n{fields}{yaml}");
        norn_config::schema::VaultSchema::parse(schema.as_bytes()).expect("the rename loads");
        reload(&host, &vault, &schema);
        let answer = host
            .repair(RepairParams::new(
                VaultAddress::name(vault.name().clone()),
                ApplyMode::Preview,
            ))
            .expect("repair starts")
            .wait()
            .expect("repair previews");
        let ApplyReport::Previewed { plan, .. } = answer.report else {
            panic!("the repair previews");
        };
        assert!(plan.operations.is_empty());
        let skipped = plan.provenance.expect("provenance").skipped;
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].reason, norn_wire::SkipReason::JudgeWouldRefuse);
        assert_eq!(apply_and_count_findings(&host, &vault), 1);
        assert_eq!(
            std::fs::read_to_string(vault.path().join("a.md")).expect("the document"),
            text
        );
        assert_eq!(
            near_duplicate(&advisories(&host, &vault)).expect("the group remains")["spellings"],
            json!([{"key":"ZZ Name","documents":1},{"key":"zz_name","documents":1}])
        );
    }
    {
        let text = "---\nZZ Name: one\nzz_name: two\n---\n";
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-coholding-spellings",
            "version: 1\n",
            &[("a.md", text)],
        );
        let found = advisories(&host, &vault);
        let duplicate = near_duplicate(&found).expect("near duplicates");
        let schema = format!("version: 1\n{}", duplicate["yaml"].as_str().expect("yaml"));
        norn_config::schema::VaultSchema::parse(schema.as_bytes()).expect("the rename loads");
        reload(&host, &vault, &schema);
        let address = VaultAddress::name(vault.name().clone());
        host.repair(RepairParams::new(address.clone(), ApplyMode::Apply))
            .expect("repair starts")
            .wait()
            .expect("repair applies");
        assert_eq!(
            std::fs::read_to_string(vault.path().join("a.md")).expect("the document"),
            text
        );
        let answer = host
            .repair(RepairParams::new(address.clone(), ApplyMode::Preview))
            .expect("the next repair starts")
            .wait()
            .expect("the next repair answers");
        let ApplyReport::Previewed { plan, .. } = answer.report else {
            panic!("the next repair previews");
        };
        assert!(plan.operations.is_empty());
        let skipped = plan.provenance.expect("provenance").skipped;
        assert_eq!(skipped.len(), 1);
        assert_eq!(
            skipped[0].reason,
            norn_wire::SkipReason::RenameOntoOccupiedField
        );
        let validate = host
            .validate(&norn_wire::ValidateParams::new(address))
            .expect("the findings");
        let norn_wire::ValidateReport::Findings { page, .. } = validate.answer.report else {
            panic!("the validate names findings");
        };
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].id, skipped[0].finding);
        assert_eq!(page.rows[0].path.as_str(), "a.md");
    }
}

#[test]
fn near_duplicate_multiple_named_renames_and_removal_cycle() {
    {
        let fields = "fields:\n  'ZZ Name': {type: text}\n  'AA Empty': {type: text}\n";
        let named = "  named:\n    required: {zz_name: null, aa_empty: null}\n";
        let schema = format!("version: 1\n{fields}rules:\n{named}");
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-multiple-named-targets",
            &schema,
            &[(
                "a.md",
                "---\nZZ Name: one\nzz_name: two\nzz-name: three\nzz.name: four\nAA Empty: old\naa_empty: old\n---\n",
            )],
        );
        let found = advisories(&host, &vault);
        let groups: Vec<_> = found["items"]
            .as_array()
            .expect("items")
            .iter()
            .filter(|item| item["kind"] == "near_duplicate_fields")
            .collect();
        assert_eq!(groups.len(), 2);
        let yaml = "rules:\n  near_duplicate_1:\n    forbidden:\n      ? \"zz.name\"\n      : {rename_to: \"zz-name\"}\n";
        assert_eq!(groups[1]["yaml"], yaml);
        let merged = format!("version: 1\n{fields}{yaml}{named}");
        norn_config::schema::VaultSchema::parse(merged.as_bytes()).expect("the rename loads");
        assert_eq!(groups[0]["yaml"], "rules: {}\n");
    }
    {
        let (_sandbox, vault, host) = a_vault_under(
            "advisory-spellings",
            "version: 1\nrules:\n  near_duplicate_1: {}\n",
            &[
                ("zz-advisory/a.md", "---\n'ZZ Name': 'quoted: value'\n---\n"),
                ("zz-advisory/b.md", "---\n'ZZ Name': another\n---\n"),
                ("zz-advisory/c.md", "---\nzz_name: third\n---\n"),
                ("zz-advisory/d.md", "---\nzz.name: fourth\n---\n"),
            ],
        );
        let found = advisories(&host, &vault);
        let duplicate = found["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|item| {
                item["kind"] == "near_duplicate_fields" && item["spellings"][0]["key"] == "ZZ Name"
            })
            .expect("near duplicates");
        assert_eq!(
            duplicate["spellings"],
            json!([{"key":"ZZ Name","documents":2},{"key":"zz.name","documents":1},{"key":"zz_name","documents":1}])
        );
        assert_eq!(
            duplicate["sample"],
            json!({"paths":["zz-advisory/a.md","zz-advisory/b.md","zz-advisory/c.md","zz-advisory/d.md"],"total":4})
        );
        assert_eq!(
            duplicate["yaml"],
            "rules:\n  near_duplicate_2:\n    forbidden:\n      ? \"zz.name\"\n      : {rename_to: \"ZZ Name\"}\n  near_duplicate_3:\n    forbidden:\n      ? \"zz_name\"\n      : {rename_to: \"ZZ Name\"}\n"
        );
        let schema = format!(
            "version: 1\n{}  near_duplicate_1: {{}}\n",
            duplicate["yaml"].as_str().expect("yaml")
        );
        norn_config::schema::VaultSchema::parse(schema.as_bytes()).expect("the renames load");
        reload(&host, &vault, &schema);
        host.repair(RepairParams::new(
            VaultAddress::name(vault.name().clone()),
            ApplyMode::Apply,
        ))
        .expect("repair starts")
        .wait()
        .expect("repair applies");
        assert!(near_duplicate(&advisories(&host, &vault)).is_none());
    }
}

#[test]
fn near_duplicate_tie_breaking_ordering_and_determinism() {
    let (_sandbox, vault, host) = a_vault_under(
        "advisory-spelling-order-and-determinism",
        "version: 1\n",
        &[
            ("a.md", "---\nA-b: 1\nab: 2\nAa: 3\naa: 4\n---\n"),
            ("b.md", "---\nZZ B: [one, 1]\n---\n"),
            ("c.md", "---\nzz_b: 6\n---\n"),
        ],
    );
    let first = advisories(&host, &vault);
    let second = advisories(&host, &vault);
    assert_eq!(
        serde_json::to_vec(&first).expect("first bytes"),
        serde_json::to_vec(&second).expect("second bytes")
    );
    let groups: Vec<_> = first["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter(|item| item["kind"] == "near_duplicate_fields")
        .collect();
    assert_eq!(
        groups
            .iter()
            .map(|item| &item["spellings"][0]["key"])
            .collect::<Vec<_>>(),
        vec![&json!("A-b"), &json!("Aa"), &json!("ZZ B")]
    );
    assert_eq!(
        groups[2]["yaml"],
        "rules:\n  near_duplicate_3:\n    forbidden:\n      ? \"zz_b\"\n      : {rename_to: \"ZZ B\"}\n"
    );
}

#[test]
fn schema_hygiene_empty_rules_unused_one_of_synonyms_and_combinations() {
    let schema = "\
version: 1
fields:
  zz_kind: {type: text, shape: single}
  zz_n: {type: number, shape: single}
rules:
  excluded:
    match: {frontmatter: {zz_select: [task, issue]}, path: 'zz-advisory/<folder>/*.md'}
    exclude: {path: ['zz-advisory/**']}
  selected:
    match: {frontmatter: {zz_select: [task, issue]}, path: 'zz-advisory/<folder>/*.md'}
    exclude: {path: ['elsewhere/**']}
  statuses:
    match: {frontmatter: {zz_select: task}}
    one_of:
      zz_status: {values: ['done: \"yes\"', someday], synonyms: {'complete: \"yes\"': 'done: \"yes\"'}}
  numbered:
    one_of:
      zz_n: {values: ['1', '2'], synonyms: {one: '1'}}
  alpha:
    match: {frontmatter: {zz_kind: [a, common]}}
    required: {zz_required: null, zz_opt_status: null}
    one_of: {zz_opt_status: {values: [todo]}, zz_optional: {values: [left]}}
    allowed_paths: {paths: ['left/**']}
  beta:
    match: {frontmatter: {zz_kind: [b, common]}}
    forbidden: {zz_required: null}
    one_of: {zz_opt_status: {values: [done]}, zz_optional: {values: [right]}}
    allowed_paths: {paths: ['right/**']}
  gamma:
    match: {frontmatter: {zz_kind: other}}
    forbidden: {zz_required: null}
";
    let (_sandbox, vault, host) = a_vault_under(
        "advisory-hygiene",
        schema,
        &[
            (
                "zz-advisory/group/a.md",
                "---\nzz_select: task\nzz_status: 'complete: \"yes\"'\nzz_n: one\n---\n",
            ),
            ("left/x.md", "---\nzz_kind: a\n---\n"),
            ("right/y.md", "---\nzz_kind: b\n---\n"),
            ("other/z.md", "---\nzz_kind: other\n---\n"),
        ],
    );
    let found = advisories(&host, &vault);
    let items = found["items"].as_array().expect("items");
    let by_case = |case: &str| -> Vec<&Value> {
        items
            .iter()
            .filter(|item| item["hygiene"]["case"] == case)
            .collect()
    };
    assert_eq!(
        by_case("rule_matches_nothing"),
        vec![
            &json!({"kind":"schema_hygiene","hygiene":{"case":"rule_matches_nothing","rule":"excluded"}})
        ]
    );
    let unused = by_case("unused_one_of_value");
    assert!(unused.contains(&&json!({"kind":"schema_hygiene","hygiene":{"case":"unused_one_of_value","rule":"statuses","field":"zz_status","value":"someday"}})));
    assert!(unused.contains(&&json!({"kind":"schema_hygiene","hygiene":{"case":"unused_one_of_value","rule":"numbered","field":"zz_n","value":"2"}})));
    assert!(
        !unused.iter().any(|item| {
            item["hygiene"]["rule"] == "statuses" && item["hygiene"]["value"] == "done: \"yes\""
        }),
        "synonym counted as use"
    );
    assert!(
        !unused.iter().any(|item| {
            item["hygiene"]["rule"] == "numbered" && item["hygiene"]["value"] == "1"
        }),
        "synonym outside declared type counted as use"
    );
    assert_eq!(
        by_case("empty_combination"),
        vec![
            &json!({"kind":"schema_hygiene","hygiene":{"case":"empty_combination","rules":["alpha","beta"],"conflict":{"of":"empty_one_of","field":"zz_opt_status"}}}),
            &json!({"kind":"schema_hygiene","hygiene":{"case":"empty_combination","rules":["alpha","beta"],"conflict":{"of":"required_and_forbidden","field":"zz_required"}}}),
            &json!({"kind":"schema_hygiene","hygiene":{"case":"empty_combination","rules":["alpha","beta"],"conflict":{"of":"disjoint_placement"}}}),
        ]
    );
}

#[test]
fn the_entry_ceiling_keeps_the_first_sixty_four_items_and_the_exact_total() {
    let text = format!(
        "---\n{}---\n",
        (0..70)
            .map(|at| format!("key{at:02}: [one, 1]\n"))
            .collect::<String>()
    );
    let (_sandbox, vault, host) =
        a_vault_under("advisory-entry-ceiling", "version: 1\n", &[("a.md", &text)]);
    let found = advisories(&host, &vault);
    assert_eq!(found["total"], 70);
    let items = found["items"].as_array().expect("items");
    assert_eq!(items.len(), 64);
    for (at, item) in items.iter().enumerate() {
        assert_eq!(item["kind"], "mixed_types");
        assert_eq!(item["key"], format!("key{at:02}"));
    }
}

#[test]
fn the_byte_ceiling_keeps_the_longest_prefix_before_smaller_and_later_items() {
    let keys: Vec<_> = (0..12)
        .map(|at| format!("key{at:02}{}", "x".repeat(2000)))
        .collect();
    let mut documents: Vec<_> = keys
        .iter()
        .enumerate()
        .map(|(at, key)| {
            (
                format!("a{at:02}.md"),
                format!("---\n? {key}\n: value\n---\n"),
            )
        })
        .collect();
    documents.extend([
        ("z1.md".to_string(), "---\nzz_a: small\n---\n".to_string()),
        ("z2.md".to_string(), "---\nzz-a: small\n---\n".to_string()),
    ]);
    let borrowed: Vec<_> = documents
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .collect();
    let (_sandbox, vault, host) = a_vault_under(
        "advisory-prefix-after-byte-limit",
        "version: 1\n",
        &borrowed,
    );
    let found = advisories(&host, &vault);
    let items = found["items"].as_array().expect("items");
    assert_eq!(found["total"], 15);
    assert_eq!(items.len(), 7);
    for item in items {
        let schema = format!("version: 1\n{}", item["yaml"].as_str().expect("yaml"));
        norn_config::schema::VaultSchema::parse(schema.as_bytes())
            .expect("even the long declaration key loads");
    }
    let bytes = serde_json::to_vec(items).expect("item bytes").len();
    assert!(bytes <= 32 * 1024);
    let next = json!({"kind":"undeclared_uniform","key":keys[items.len()],"type":"string","documents":1,"sample":{"paths":[format!("a{:02}.md",items.len())],"total":1},"yaml":format!("fields:\n  ? \"{}\"\n  : {{type: text, shape: single}}\n",keys[items.len()])});
    assert!(bytes + 1 + serde_json::to_vec(&next).expect("next bytes").len() > 32 * 1024);
    let expected: Vec<_> = keys[..7]
        .iter()
        .enumerate()
        .map(|(at, key)| {
            json!({"kind":"undeclared_uniform","key":key,"type":"string","documents":1,"sample":{"paths":[format!("a{at:02}.md")],"total":1},"yaml":format!("fields:\n  ? \"{key}\"\n  : {{type: text, shape: single}}\n")})
        })
        .collect();
    assert_eq!(found["items"], json!(expected));
}

#[test]
fn narrowed_first_batches_omit_advisories_and_continuations_carry_no_slot() {
    let (_sandbox, vault, host) = a_vault_under(
        "advisory-continuation",
        "version: 1\n",
        &[
            ("a.md", "See [[missing-a]].\n"),
            ("b.md", "See [[missing-b]].\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let address = VaultAddress::name(vault.name().clone());
    let request = RepairParams::new(address, ApplyMode::Preview).with_limit(1);
    let preview = |params| {
        let answer = host
            .repair(params)
            .expect("repair starts")
            .wait()
            .expect("repair answers");
        let ApplyReport::Previewed { plan, .. } = answer.report else {
            panic!("repair previews");
        };
        plan.provenance.expect("provenance")
    };
    let narrowed = preview(
        request
            .clone()
            .with_predicates([norn_wire::Predicate::path("a.md")]),
    );
    assert_eq!(
        serde_json::to_value(narrowed.advisories.expect("omitted")).expect("json"),
        json!({"omitted":"narrowed"})
    );
    let first = preview(request.clone());
    assert!(first.advisories.is_some());
    let next = preview(request.with_after(*first.cursor.expect("the continuation")));
    assert!(next.advisories.is_none());
}
