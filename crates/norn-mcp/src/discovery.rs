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
    // Join branches before counting references: a definition only repeated
    // branches shared then has one use left, and is moved to it.
    shorten_choices(root);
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
        shorten_choices(&mut definition);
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

/// Say each choice once. Branches that differ only in the string that tells
/// them apart become one branch listing those strings, and a choice left with
/// a single branch becomes that branch.
fn shorten_choices(schema: &mut Schema) {
    RecursiveTransform(|node: &mut Schema| {
        let Some(branches) = node.get_mut("oneOf").and_then(Value::as_array_mut) else {
            return;
        };
        branches.retain(|branch| !is_pinned_address(branch));
        let mut joined = Vec::<Value>::new();
        for branch in branches.drain(..) {
            if !joined.iter_mut().any(|held| join(held, &branch)) {
                joined.push(branch);
            }
        }
        *branches = joined;
        // A constraint beside the choice could read differently once the
        // branch's own keywords stand next to it. A description cannot, and
        // is kept wherever the branch brings another.
        if let [Value::Object(only)] = branches.as_slice() {
            let only = only.clone();
            let alone = node.as_object().is_some_and(|map| {
                map.keys()
                    .all(|key| key == "oneOf" || (key == "description" && !only.contains_key(key)))
            });
            if alone {
                node.remove("oneOf");
                for (key, value) in only {
                    node.insert(key, value);
                }
            }
        }
    })
    .transform(schema);
}

/// The address form that pins a whole registration. The host takes it, and
/// `docs/mcp.md` says so. Describing it would repeat a registration's fields
/// in nearly every tool, for a caller that selects its vault by name.
fn is_pinned_address(branch: &Value) -> bool {
    let fields = &branch["properties"];
    fields["by"]["const"] == "resolved" && fields.get("registration").is_some()
}

/// Join `next` into `held` where one branch admits exactly what the two did.
///
/// `oneOf` refuses a value that matches two branches, so the two must never
/// match together: they have to be told apart by a string that both require,
/// in an object. A branch with its own description keeps it, and stays apart.
fn join(held: &mut Value, next: &Value) -> bool {
    if let Some(either) = either_string(held, next) {
        *held = either;
        return true;
    }
    let (Some(ours), Some(theirs)) = (held.as_object(), next.as_object()) else {
        return false;
    };
    let same_but = |ours: &Map<String, Value>, theirs: &Map<String, Value>, except: &str| {
        ours.len() == theirs.len()
            && ours
                .iter()
                .all(|(key, value)| key == except || theirs.get(key) == Some(value))
    };
    if ours.contains_key("description")
        || ours.get("type").and_then(Value::as_str) != Some("object")
        || !same_but(ours, theirs, "properties")
    {
        return false;
    }
    let (Some(Value::Object(fields)), Some(Value::Object(others))) =
        (ours.get("properties"), theirs.get("properties"))
    else {
        return false;
    };
    let tag = ours
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find_map(|key| {
            let either = either_string(fields.get(key)?, others.get(key)?)?;
            same_but(fields, others, key).then(|| (key.to_owned(), either))
        });
    let Some((key, either)) = tag else {
        return false;
    };
    held["properties"][key] = either;
    true
}

/// One list of the strings two schemas admit, when they admit nothing else
/// and share none.
fn either_string(ours: &Value, theirs: &Value) -> Option<Value> {
    let (mut listed, more) = (strings(ours)?, strings(theirs)?);
    if more.iter().any(|text| listed.contains(text)) {
        return None;
    }
    listed.extend(more);
    Some(json!({"enum": listed}))
}

/// The strings `schema` lists, when that list is all it says.
fn strings(schema: &Value) -> Option<Vec<&str>> {
    let map = schema.as_object()?;
    let bare = map.iter().all(|(key, value)| match key.as_str() {
        "const" | "enum" => true,
        "type" => value == "string",
        _ => false,
    });
    match (bare, map.get("const"), map.get("enum")) {
        (true, Some(text), None) => Some(vec![text.as_str()?]),
        (true, None, Some(listed)) => listed.as_array()?.iter().map(Value::as_str).collect(),
        _ => None,
    }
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
                "If a plan is returned and approved, call `{verb}` with the same `vault` and unchanged `structuredContent.report.plan` as `expected`."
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
        Verb::Audit => {
            r#"List the changes Norn made or refused in one vault, newest first, e.g. `{"vault":{"by":"name","name":"notes"},"path":"projects/plan.md"}`. Give exactly one of `vault` or `history`, an archive's ID from `audit_archives`. Edits made outside Norn are not in it. A day or time without an offset is in the host's time zone. Outcome `unknown` means that Norn cannot say what it wrote: read the files. `holds_text` says that a record stores file text: name it in `record` to read that, and compare bytes with `byte_length` for truncation. For another page, pass `structuredContent.next` unchanged as `after`."#
        }
        Verb::AuditArchives => {
            "List the audit histories of unregistered vaults with `{}`. For another page, pass `structuredContent.next` unchanged as `after`. No tool deletes one: a person runs `norn audit purge`."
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
