//! The formatter against Moment's own answers
//! (`tests/fixtures/moment/known_answers.json`, written by
//! `scripts/moment/known_answers.mjs`).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde_json::Value;

use super::super::template::LocalTimestamp;
use super::format::{TOKENS, format, pieces};
use super::locale::Locale;

fn fixture() -> Value {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/moment/known_answers.json"
    )))
    .expect("the fixture is JSON")
}

/// `[zone, year, month, day, hour, minute, second, ms, offset]`.
fn reading(at: &Value) -> LocalTimestamp {
    let part = |index: usize| at[index].as_i64().expect("a number");
    let narrow = |index| u8::try_from(part(index)).expect("a small number");
    LocalTimestamp::new(
        i32::try_from(part(1)).expect("a year"),
        narrow(2),
        narrow(3),
        narrow(4),
        narrow(5),
        narrow(6),
        i16::try_from(part(8)).expect("an offset"),
    )
    .and_then(|read| read.with_millisecond(u16::try_from(part(7)).expect("milliseconds")))
    .expect("the fixture's instants are readings")
}

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .expect("a list")
        .iter()
        .map(|item| item.as_str().expect("a string"))
        .collect()
}

fn locale(name: &str) -> Locale {
    Locale::named(name).unwrap_or_else(|| panic!("no locale {name}"))
}

/// Fails naming the first few of `differences`.
fn none(differences: Vec<String>) {
    assert!(
        differences.is_empty(),
        "{} answers differ from Moment's:\n{}",
        differences.len(),
        differences[..differences.len().min(20)].join("\n")
    );
}

#[test]
fn every_en_answer_is_moments() {
    let fixture = fixture();
    let formats = strings(&fixture["en_formats"]);
    let mut differences = Vec::new();
    for entry in fixture["en"].as_array().expect("the instants") {
        let at = reading(&entry["at"]);
        for (form, expected) in formats.iter().zip(strings(&entry["answers"])) {
            let written = format(form, &at, Locale::english());
            if written != expected {
                differences.push(format!(
                    "{form:?} at {}: {written:?}, Moment {expected:?}",
                    entry["at"]
                ));
            }
        }
    }
    none(differences);
}

/// FNV-1a, 64 bits, over each answer and a line break, as the script digests.
fn digest(answers: impl Iterator<Item = String>) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for answer in answers {
        for byte in answer.bytes().chain(*b"\n") {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    let mut written = String::new();
    let _ = write!(written, "{hash:016x}");
    written
}

#[test]
fn every_locales_answers_are_moments() {
    let fixture = fixture();
    let sample_formats = strings(&fixture["sample_formats"]);
    let sample_at = reading(&fixture["sample_at"]);
    let groups = fixture["groups"].as_object().expect("the groups");
    let mut differences = Vec::new();
    for entry in fixture["locales"].as_array().expect("the locales") {
        let name = entry["name"].as_str().expect("a name");
        let locale = locale(name);
        for (form, expected) in sample_formats.iter().zip(strings(&entry["sample"])) {
            let written = format(form, &sample_at, locale);
            if written != expected {
                differences.push(format!("{name} {form:?}: {written:?}, Moment {expected:?}"));
            }
        }
        for (group, cases) in groups {
            let instants: Vec<LocalTimestamp> = cases["instants"]
                .as_array()
                .expect("instants")
                .iter()
                .map(reading)
                .collect();
            let written = digest(strings(&cases["formats"]).into_iter().flat_map(|form| {
                instants
                    .iter()
                    .map(move |at| format(form, at, locale))
                    .collect::<Vec<_>>()
            }));
            if entry["digests"][group] != written.as_str() {
                differences.push(format!(
                    "{name}: the group {group} digests otherwise; see `node scripts/moment/known_answers.mjs --full {name}`"
                ));
            }
        }
    }
    none(differences);
}

/// A token of [`TOKENS`] or a locale with no known answer is unproven, and
/// fails. The localized formats are no part of `TOKENS`: the `words` digests
/// prove them.
#[test]
fn every_token_and_locale_has_a_known_answer() {
    let fixture = fixture();
    let answered: BTreeSet<&str> = strings(&fixture["en_formats"])
        .into_iter()
        .filter(|form| pieces(form).count() == 1)
        .collect();
    let unanswered: Vec<&&str> = TOKENS
        .iter()
        .filter(|token| !answered.contains(**token))
        .collect();
    assert!(unanswered.is_empty(), "no known answer for {unanswered:?}");

    let known: Vec<&str> = fixture["locales"]
        .as_array()
        .expect("the locales")
        .iter()
        .map(|entry| entry["name"].as_str().expect("a name"))
        .collect();
    let held: Vec<&str> = Locale::all().map(Locale::name).collect();
    assert_eq!(known, held);
    let mut sorted = held.clone();
    sorted.sort_unstable();
    assert_eq!(held, sorted, "the data is searched by name");
}

/// Every line of `known_answers.mjs --full`, where one is handed over.
#[test]
#[allow(clippy::disallowed_methods)] // A developer's own dump, no vault file.
fn a_full_dump_answers_as_moment_does() {
    let Ok(path) = std::env::var("NORN_MOMENT_FULL") else {
        return;
    };
    let dump = std::fs::read_to_string(path).expect("the dump reads");
    let mut differences = Vec::new();
    let mut lines = 0;
    for line in dump.lines() {
        let case: Value = serde_json::from_str(line).expect("a line of JSON");
        let (name, form) = (case[0].as_str().unwrap(), case[1].as_str().unwrap());
        let written = format(form, &reading(&case[2]), locale(name));
        lines += 1;
        if case[3] != written.as_str() {
            differences.push(format!(
                "{name} {form:?} at {}: {written:?}, Moment {}",
                case[2], case[3]
            ));
        }
    }
    assert!(lines > 0, "the dump holds no line");
    none(differences);
}
