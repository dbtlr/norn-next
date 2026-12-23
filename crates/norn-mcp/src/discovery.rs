//! Shorten the schema a client sees without changing how a call is read.
use norn_wire::Verb;
use schemars::Schema;
use schemars::transform::{RecursiveTransform, Transform, transform_subschemas};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

use crate::SchemaError;

/// Walk from the parameters after mode removal. Move each reachable definition
/// once, even when several fields share it or a value refers to itself.
pub(super) fn compact(verb: Verb, schema: &mut Value) -> Result<(), SchemaError> {
    let root: &mut Schema = schema.try_into().map_err(|_| SchemaError(verb))?;
    let mut defs = match root.remove("$defs") {
        Some(Value::Object(defs)) => defs,
        None => Map::new(),
        _ => return Err(SchemaError(verb)),
    };
    let mut pending = Vec::new();
    references(root, &mut pending);
    let mut kept = Map::new();
    let mut single = BTreeMap::<String, Schema>::new();
    while let Some((name, bare)) = pending.pop() {
        if kept.contains_key(&name) {
            continue;
        }
        // A second edge (including a self-reference) makes this shared.
        if let Some(value) = single.remove(&name) {
            kept.insert(name, value.to_value());
            continue;
        }
        let value = defs.remove(&name).ok_or(SchemaError(verb))?;
        let mut definition = Schema::try_from(value).map_err(|_| SchemaError(verb))?;
        if name == "ResolvedPlan" && matches!(verb, Verb::Apply | Verb::Init | Verb::VaultMigrate) {
            preview_envelope(verb, &mut definition)?;
        } else {
            trim_descriptions(&name, &mut definition);
        }
        references(&mut definition, &mut pending);
        if bare {
            single.insert(name, definition);
        } else {
            // Replacing a reference with siblings could lose constraints.
            kept.insert(name, definition.to_value());
        }
    }
    if !kept.is_empty() {
        root.insert("$defs".into(), Value::Object(kept));
    }
    // Walk the root and retained definitions together. Follow a chain of
    // aliases before descending into the replacement's own subschemas.
    RecursiveTransform(|node: &mut Schema| {
        while let Some(value) = local_ref(node).and_then(|name| single.remove(name)) {
            *node = value;
        }
        // Each string discriminator already admits exactly one string.
        if node.get("const").is_some_and(Value::is_string)
            && node.get("type").and_then(Value::as_str) == Some("string")
        {
            node.remove("type");
        }
    })
    .transform(root);
    Ok(())
}

fn local_ref(schema: &Schema) -> Option<&str> {
    schema.get("$ref")?.as_str()?.strip_prefix("#/$defs/")
}

// Wire schemas use local references to named definitions. Visit schema
// positions only: a property name or literal object is not a keyword.
fn references(schema: &mut Schema, pending: &mut Vec<(String, bool)>) {
    RecursiveTransform(|node: &mut Schema| {
        if let Some(name) = local_ref(node) {
            let bare = node.as_object().is_some_and(|map| map.len() == 1);
            pending.push((name.to_owned(), bare));
        }
    })
    .transform(schema);
}

/// The client writes operations, but only ever returns a resolved plan. Keep
/// its native tag, allowed and required keys, and closed object boundary.
/// The native reader still checks every value behind that boundary.
fn preview_envelope(verb: Verb, schema: &mut Schema) -> Result<(), SchemaError> {
    let fields = schema
        .get_mut("properties")
        .and_then(Value::as_object_mut)
        .ok_or(SchemaError(verb))?;
    for (name, field) in fields {
        if name != "plan" {
            *field = json!({});
        }
    }
    schema.insert(
        "description".into(),
        json!("Return the reviewed plan from the preview unchanged, including number spellings. The host validates every field."),
    );
    Ok(())
}

fn trim_descriptions(name: &str, schema: &mut Schema) {
    let mut trim = RecursiveTransform(|node: &mut Schema| {
        node.remove("description");
    });
    match name {
        // Retain plan instructions and the numeric grammar JSON Schema
        // cannot express. Each operation kind also keeps its own guidance.
        "AuthoredPlan" | "AuthoredValue" | "Cursor" => {}
        "Operation" => transform_subschemas(
            &mut |kind: &mut Schema| {
                transform_subschemas(&mut trim, kind);
            },
            schema,
        ),
        // Retain guidance for values such as paths, but skip prose that
        // repeats a pattern already in the schema.
        _ if schema.get("type").is_some()
            && schema.get("properties").is_none()
            && schema.get("pattern").is_none() =>
        {
            transform_subschemas(&mut trim, schema);
        }
        _ => trim.transform(schema),
    }
}

/// Keep the effect and approval path visible even to clients that load
/// only one tool. The two names share the same argument schema.
pub(super) fn description(verb: Verb, preview: bool, removed: bool) -> Result<String, SchemaError> {
    let mut text = if verb.takes_mode() {
        write_description(verb, preview)
    } else {
        read_or_registry_description(verb)
    };
    if removed {
        text.push_str(match verb {
            Verb::New => " Use either `path` with `content` only, `as` with optional `variables`, `fields` and `body`, or inbox `fields` and `body` without `path`, `as`, `content` or `variables`.",
            Verb::Get => " Give exactly one of `target` or `targets`.",
            Verb::Set => " Give exactly one of `path` or `where`.",
            Verb::Delete => " Never give `rewrite_to` together with `allow_broken_links: true`.",
            _ => return Err(SchemaError(verb)),
        });
    }
    Ok(text)
}

fn write_description(verb: Verb, preview: bool) -> String {
    let summary = match verb {
        Verb::Apply => "Accepts authored operations or a resolved plan.",
        Verb::Set => "Change frontmatter.",
        Verb::Edit => "Edit text. For `str_replace`, `old_str` must match exactly once.",
        Verb::New => {
            "Create a document. Run `validate` after creation to catch broken links the preview can miss."
        }
        Verb::Move => "Move a document or folder. Check link rewrites and warnings.",
        Verb::RewriteWikilink => "Retarget wikilinks, including broken ones. Check skipped links.",
        Verb::Repair => {
            "Fix one batch of findings. Check `report.plan.provenance` for `skipped` and pass `cursor` as `after` for more."
        }
        _ => verb.summary(),
    };
    let control = matches!(verb, Verb::Init | Verb::VaultMigrate);
    let mut text = if preview {
        let approval = if control {
            format!(
                "If a plan is returned and approved, call `{verb}` with the plan's `vault` and unchanged `structuredContent.report.plan` as `expected`."
            )
        } else {
            "Review targets and forecast warnings. After approval, pass `structuredContent.report.plan` unchanged as `plan` to `apply`.".to_owned()
        };
        format!("This preview writes nothing. {summary} {approval}")
    } else {
        let approval = if control {
            "Pass the approved plan unchanged as `expected` or this replans."
        } else if verb == Verb::Apply {
            "Pass the approved `structuredContent.report.plan` unchanged as `plan`. Check the vault before retrying an uncertain write."
        } else {
            "This replans. For an approved preview, use `apply` with the unchanged `plan`."
        };
        format!("Writes immediately. {summary} Preview with `{verb}_preview`. {approval}")
    };
    if verb == Verb::Repair && preview {
        text.push_str(r#" Try `{"vault":{"by":"name","name":"notes"}}`."#);
    }
    text
}

fn read_or_registry_description(verb: Verb) -> String {
    let summary = match verb {
        Verb::VaultList => {
            r#"List registrations with `{}`. Use a listed name for `vault`, e.g. `{"by":"name","name":"notes"}`."#
        }
        Verb::Get => {
            r#"Read one field with `{"vault":{"by":"name","name":"notes"},"target":"alpha.md","columns":[{"col":"field","key":"status"}]}`. An empty `columns` array requests the whole record. `{"col":"content_hash"}` returns the token a `content_hash` condition takes. Check body text bytes against `byte_length` for truncation. List up to 100 `targets` to read them in one call from one snapshot: `report.results` has one entry each, in order, and a `missing` or `ambiguous` one keeps its place. List up to 20 headings in `sections` to read them beside each note's record, or beside its path alone when `columns` is empty."#
        }
        Verb::Cat => {
            r#"Return one whole document exactly as its file holds it, e.g. `{"vault":{"by":"name","name":"notes"},"target":"alpha.md"}`. Read the source from `structuredContent.report.text`. `report.content_hash` is the hash of exactly that text, for a `content_hash` condition. The file is read now, so it can be newer than the index. A file over 8 MiB, not UTF-8 or seen changing is refused, never cut to fit. An in-place save that pauses part-way can still be read part-written; a write guarded by that hash is refused once it completes. Use `get` for fields or a section."#
        }
        Verb::Find => {
            r#"List paths matching all predicates, e.g. `{"vault":{"by":"name","name":"notes"},"predicates":[],"columns":[],"limit":1}`."#
        }
        Verb::Search => {
            r#"Rank hits with lexical search, e.g. `{"vault":{"by":"name","name":"notes"},"query":"alpha","predicates":[],"columns":[],"rungs":{"select":"exactly","rungs":["lexical"]}}`. Check `advisories`."#
        }
        Verb::Count => {
            "Count matches, optionally grouped. Set `summary` for the total and each `by` key's own largest groups, with the date range of a field the schema declares a date. `resolves` is unsatisfied here. Use `find` to resolve a target."
        }
        Verb::Validate => {
            "List findings or summarize by kind and severity. `resolves` is unsatisfied here. Use `find` to resolve a target."
        }
        _ => verb.summary(),
    };
    let (page, cursor) = match verb {
        Verb::Find | Verb::Search | Verb::Validate => ("page", "report.page.next"),
        Verb::Count | Verb::Describe => ("page", "report.next"),
        Verb::Get => ("collection page", "report.page.page.value.next"),
        _ => return summary.to_owned(),
    };
    format!(
        "{summary} Nonempty `structuredContent.unsatisfied` means a partial answer. For another {page}, pass `{cursor}` unchanged as `after`."
    )
}
