//! One vault as a record block: its registration, and what `vault status`
//! and its neighbours add to it, each a field under the key that holds it in
//! the report, or a plain word where the value is put in words here.
use norn_console::{Entries, literal};
use norn_wire::{
    AuditDetail, AuditMaxAge, AuditSettings, EngineStatus, Published, Registration, TrustState,
    VaultStatus,
};
use serde_json::{Value, json};

use super::{data, standing};
use crate::token::utc;

/// The fields of one record block, in order.
pub(crate) type Fields = Vec<(&'static str, String)>;

/// `fields` as one row of a record set.
pub(crate) fn row(fields: Fields) -> Entries {
    let owned = |(label, value): (&str, String)| (label.to_owned(), value);
    fields.into_iter().map(owned).collect()
}

/// A registration under the labels every command shows it by.
pub(super) fn registration(registration: &Registration) -> Fields {
    let schema = registration
        .schema_source
        .as_ref()
        .map_or_else(|| "(in-vault default)".to_owned(), |s| literal(s.as_str()));
    let watch = registration
        .poll_backend
        .map_or_else(|| "native".to_owned(), |b| b.to_string());
    vec![
        ("name", literal(registration.name.as_str())),
        ("root", literal(registration.root.as_str())),
        ("schema", schema),
        ("watch", watch),
    ]
}

/// A registration and where its vault stands.
pub(super) fn standing_registration(entry: &Registration, published: &Published) -> Fields {
    let mut fields = registration(entry);
    fields.push(("state", state(published)));
    fields
}

/// Everything the host holds for one vault, but for its advisories, which are
/// warnings after the block. `command` starts each command a next step names.
pub(super) fn status(status: &VaultStatus, command: Option<&str>) -> Fields {
    let name = &status.registration.name;
    let published = &status.published;
    let mut fields = standing_registration(&status.registration, published);
    if let Some(reason) = &status.reads_refusing {
        let reason = literal(reason);
        let reason = reason.trim_end_matches('.');
        let next = standing::READS_REFUSING_NEXT;
        fields.push(("reads_refusing", format!("{reason}. {next}")));
    }
    fields.push((
        "control_files",
        standing::drift_text(name, &status.drift, published, command),
    ));
    if let Some(failure) = &status.last_reload_failure {
        fields.push((
            "last_reload_failure",
            standing::reload_failed_text(name, failure, Some(published), command),
        ));
    }
    if let Some(fingerprints) = &status.fingerprints {
        fields.push(("fingerprints", facts(&json!(fingerprints))));
    }
    fields.push((
        "engine",
        match &status.engine {
            EngineStatus::SelfDisabled { detail, .. } => {
                standing::engine_stopped_text(&literal(detail))
            }
            engine => facts(&json!(engine)),
        },
    ));
    fields.push(("section", facts(&json!(status.section))));
    if let Some(heal) = &status.rolling_heal {
        fields.push(("rolling_heal", facts(&json!(heal))));
    }
    if let Some(transition) = &status.transition {
        if let Some(build) = &transition.activated {
            fields.push(("activated", format!("norn {}", literal(build))));
        }
        if let Some(pending) = &transition.pending {
            fields.push(("pending", standing::pending_text(pending)));
        }
    }
    if let Some(settings) = &status.audit {
        fields.extend(audit(settings));
    }
    if let Some(trouble) = &status.audit_trouble {
        fields.push((
            "audit_trouble",
            format!(
                "{}. {}",
                standing::audit_trouble_label(trouble),
                standing::audit_trouble_text(name, trouble, command)
            ),
        ));
    }
    fields
}

/// A vault's audit settings, as `vault set` and `vault status` show them.
pub(super) fn audit(audit: &AuditSettings) -> Fields {
    let detail = match audit.detail {
        AuditDetail::Metadata => "metadata (no field values or note text)",
        AuditDetail::Full => "full (stores the whole text of each changed note)",
    };
    let mut fields = vec![
        ("audit", detail.to_owned()),
        ("kept", kept(audit.max_age_days)),
    ];
    if let Some(history) = &audit.history {
        fields.push(("history", history.to_string()));
    }
    fields
}

/// How long audit records are kept.
pub(crate) fn kept(max_age: Option<AuditMaxAge>) -> String {
    match max_age {
        None => "forever".to_owned(),
        Some(limit) if limit.days() == 1 => "for 1 day".to_owned(),
        Some(limit) => format!("for {} days", limit.days()),
    }
}

fn state(published: &Published) -> String {
    match published {
        Published::State {
            state: TrustState::Untrusted { reason, .. },
            ..
        } => format!("untrusted. {}", standing::untrusted_text(reason)),
        Published::State { state, .. } => facts(&json!(state)),
        Published::Parked { refusal, .. } => format!(
            "parked ({}): {}",
            json!(refusal.code()).as_str().unwrap_or_default(),
            literal(refusal.message())
        ),
        _ => data(&json!(published)),
    }
}

/// A nested report value, one line for each key that holds something: the
/// word of its `state` alone, a time as a date, and any other key with its
/// value.
fn facts(value: &Value) -> String {
    match value {
        Value::Object(_) => told(value).join("\n"),
        other => plain(other),
    }
}

fn told(value: &Value) -> Vec<String> {
    let entries = value.as_object().into_iter().flatten();
    entries
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| {
            let time = key.strip_suffix("_unix_seconds").zip(value.as_u64());
            match (key.as_str(), time) {
                ("state", _) => plain(value),
                (_, Some((key, seconds))) => format!("{} {}", literal(key), utc(seconds)),
                _ => format!("{} {}", literal(key), plain(value)),
            }
        })
        .collect()
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => literal(text),
        Value::Object(_) => told(value).join(", "),
        other => data(other),
    }
}
