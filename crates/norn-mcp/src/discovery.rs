//! Shorten the schema a client sees without changing how a call is read.
use norn_wire::Verb;
use schemars::Schema;
use schemars::transform::{RecursiveTransform, Transform, transform_subschemas};
use serde_json::{Map, Value, json};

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
    while let Some(name) = pending.pop() {
        if kept.contains_key(&name) {
            continue;
        }
        let mut value = defs.remove(&name).ok_or(SchemaError(verb))?;
        let definition: &mut Schema = (&mut value).try_into().map_err(|_| SchemaError(verb))?;
        if name == "ResolvedPlan" && matches!(verb, Verb::Apply | Verb::Init | Verb::VaultMigrate) {
            preview_envelope(verb, definition)?;
        } else {
            trim_descriptions(&name, definition);
        }
        references(definition, &mut pending);
        kept.insert(name, value);
    }
    if !kept.is_empty() {
        root.insert("$defs".into(), Value::Object(kept));
    }
    Ok(())
}

// Wire schemas use local references to named definitions. Visit schema
// positions only: a property name or literal object is not a keyword.
fn references(schema: &mut Schema, pending: &mut Vec<String>) {
    RecursiveTransform(|node: &mut Schema| {
        if let Some(reference) = node.get("$ref").and_then(Value::as_str)
            && let Some(name) = reference.strip_prefix("#/$defs/")
        {
            pending.push(name.to_owned());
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
