//! The `link` field type: which strings read as a link, and the one equality
//! key link values compare by.

use norn_config::schema::typed::{
    link_key, requested_link_address, requested_link_end, requested_link_key, requested_link_start,
    requested_link_text,
};
use norn_config::schema::{
    Breach, CaseFold, FieldType, RuleFinding, TypedValue, VaultSchema, VaultSchemaError,
};
use norn_wire::{AuthoredValue, ValueMap};

fn schema(bytes: &str) -> VaultSchema {
    VaultSchema::parse(bytes.as_bytes()).expect("a schema that reads")
}

fn declaring(shape: Option<&str>) -> VaultSchema {
    match shape {
        Some(shape) => schema(&format!(
            "version: 1\nfields:\n  project: {{ type: link, shape: {shape} }}\n"
        )),
        None => schema("version: 1\nfields:\n  project: { type: link }\n"),
    }
}

fn text(value: &str) -> AuthoredValue {
    AuthoredValue::string(value)
}

fn judged(schema: &VaultSchema, value: AuthoredValue) -> Vec<RuleFinding> {
    let frontmatter =
        ValueMap::new([("project".to_string(), value)]).expect("one key, written once");
    schema
        .judge("a.md", &frontmatter, CaseFold::Exact)
        .into_findings()
}

fn breaches_of(value: &str) -> Vec<Breach> {
    judged(&declaring(None), text(value))
        .iter()
        .map(RuleFinding::breach)
        .collect()
}

fn key_of(raw: &str) -> Option<String> {
    match FieldType::Link.read(raw) {
        Ok(TypedValue::Link(key)) => Some(key),
        Ok(other) => panic!("a link reads as a link key: {other:?}"),
        Err(_) => None,
    }
}

#[test]
fn link_declaration_ordering_and_tags_carrier_refusal() {
    for shape in [Some("single"), Some("list"), None] {
        assert_eq!(
            declaring(shape).declared_type("project"),
            FieldType::Link,
            "{shape:?}"
        );
    }
    assert!(FieldType::Link.orders_as_text());
    assert_eq!(FieldType::named("link"), Some(FieldType::Link));
    assert_eq!(FieldType::Link.as_str(), "link");

    // The `tags` carrier cannot be declared a link, while another key beside it may.
    let refused = VaultSchema::parse(b"version: 1\nfields:\n  tags: { type: link }\n")
        .expect_err("the carrier declared a link");
    match refused {
        VaultSchemaError::Section { at, .. } => assert_eq!(at, "fields.tags.type"),
        other => panic!("a section refusal: {other}"),
    }
    schema("version: 1\nfields:\n  tags: { type: tags }\n  project: { type: link }\n");
}

#[test]
fn link_spellings_that_read_and_non_links_that_mismatch() {
    for valid in [
        "[[t]]",
        "[[t#Heading]]",
        "[[t#^block]]",
        "[[t|alias]]",
        "[[t\\|alias]]",
        "[[folder/t#H|a]]",
        "[[vault://t]]",
        "[[https://example.com/page|Docs]]",
        "[[#H]]",
        "[[#^b]]",
    ] {
        assert_eq!(breaches_of(valid), [], "`{valid}` reads as a link");
    }

    for invalid in [
        "alpha",
        "see [[x]]",
        "[[a]] [[b]]",
        "![[x]]",
        "[x](x.md)",
        "",
        " [[x]]",
        "[[x]] ",
        "[[]]",
        "[[ ]]",
        "[[|x]]",
        "[[ |a]]",
        "[[ | ]]",
    ] {
        assert_eq!(breaches_of(invalid), [Breach::TypeMismatch], "`{invalid}`");
        assert_eq!(key_of(invalid), None, "`{invalid}`");
    }

    for non_string in [AuthoredValue::Integer(7), AuthoredValue::Bool(true)] {
        let breaches: Vec<_> = judged(&declaring(None), non_string)
            .iter()
            .map(RuleFinding::breach)
            .collect();
        assert_eq!(breaches, [Breach::TypeMismatch]);
    }
}

#[test]
fn unquoted_wikilinks_and_list_elements() {
    // Unquoted `[[x]]` in YAML arrives as a nested list.
    let nested = AuthoredValue::list([AuthoredValue::list([text("x")])]);
    for (shape, expected) in [
        (Some("single"), Breach::ShapeMismatch),
        (Some("list"), Breach::TypeMismatch),
        (None, Breach::TypeMismatch),
    ] {
        let breaches: Vec<_> = judged(&declaring(shape), nested.clone())
            .iter()
            .map(RuleFinding::breach)
            .collect();
        assert_eq!(breaches, [expected], "{shape:?}");
    }

    let list_value = AuthoredValue::list([text("[[a]]"), text("b"), text("[[c|C]]")]);
    let findings = judged(&declaring(Some("list")), list_value);
    assert_eq!(
        findings
            .iter()
            .map(|f| (f.breach(), f.value().and_then(|v| v.scalar_text())))
            .collect::<Vec<_>>(),
        [(Breach::TypeMismatch, Some("b".to_string()))]
    );
}

#[test]
fn link_equality_key_rules() {
    // Aliases and inner bracket padding are dropped; empty anchor/block refs are dropped.
    assert_eq!(key_of("[[alpha]]"), key_of("[[alpha|Alpha]]"));
    assert_eq!(key_of("[[alpha]]").as_deref(), Some("[[alpha]]"));
    assert_eq!(key_of("[[ alpha ]]"), key_of("[[alpha]]"));
    assert_eq!(key_of("[[a#]]"), key_of("[[a]]"));
    assert_eq!(key_of("[[a#|x]]"), key_of("[[a]]"));
    assert_eq!(key_of("[[vault://a#]]").as_deref(), Some("[[vault://a]]"));
    assert_eq!(key_of("[[a#^]]"), key_of("[[a]]"));

    // Anchors, block refs, same-note anchors, anchor leading space, and protocols are kept.
    assert_ne!(key_of("[[alpha#Plan]]"), key_of("[[alpha]]"));
    assert_eq!(
        key_of("[[alpha#Plan|x]]").as_deref(),
        Some("[[alpha#Plan]]")
    );
    assert_ne!(key_of("[[alpha#^b1]]"), key_of("[[alpha]]"));
    assert_ne!(key_of("[[alpha#^b1]]"), key_of("[[alpha#b1]]"));
    assert_eq!(key_of("[[alpha#^b1|x]]").as_deref(), Some("[[alpha#^b1]]"));
    assert_eq!(key_of("[[#H|x]]").as_deref(), Some("[[#H]]"));
    assert_eq!(key_of("[[a# H]]").as_deref(), Some("[[a# H]]"));
    assert_eq!(key_of("[[vault://t|x]]").as_deref(), Some("[[vault://t]]"));
    assert_ne!(key_of("[[vault://t]]"), key_of("[[t]]"));

    // Keys are case-sensitive and do not resolve targets.
    assert_ne!(key_of("[[Alpha]]"), key_of("[[alpha]]"));
    assert_ne!(key_of("[[alpha#plan]]"), key_of("[[alpha#Plan]]"));
    assert_ne!(key_of("[[alpha]]"), key_of("[[projects/alpha]]"));
    assert_ne!(key_of("[[alpha]]"), key_of("[[alpha.md]]"));
}

#[test]
fn link_key_is_idempotent() {
    for spelling in [
        "[[t]]",
        "[[t#Heading]]",
        "[[t#^block]]",
        "[[t|alias]]",
        "[[t\\|alias]]",
        "[[folder/t#H|a]]",
        "[[vault://t]]",
        "[[https://example.com/page|Docs]]",
        "[[ alpha ]]",
        "[[#H]]",
        "[[#^b]]",
        "[[a#]]",
        "[[a#^]]",
        "[[a# H]]",
        "[[a#b#c]]",
    ] {
        let key = key_of(spelling).unwrap_or_else(|| panic!("`{spelling}` reads as a link"));
        assert_eq!(
            key_of(&key),
            Some(key.clone()),
            "`{spelling}` keyed `{key}`"
        );
    }
}

#[test]
fn a_requested_value_keys_alike_bare_and_bracketed() {
    for (bare, bracketed) in [
        ("beta", "[[beta]]"),
        ("Beta", "[[Beta]]"),
        ("projects/beta", "[[projects/beta]]"),
        ("beta.md", "[[beta.md]]"),
        ("beta#h", "[[beta#h]]"),
        ("beta#^b", "[[beta#^b]]"),
        ("#h", "[[#h]]"),
        ("beta|x", "[[beta]]"),
        ("beta", "[[beta|x]]"),
        ("vault://beta", "[[vault://beta]]"),
    ] {
        let key = requested_link_key(bare);
        assert!(key.is_some(), "`{bare}` reads as a requested link");
        assert_eq!(
            key,
            requested_link_key(bracketed),
            "`{bare}` / `{bracketed}`"
        );
        assert_eq!(key, key_of(bracketed), "`{bracketed}` as a stored value");
    }
    assert_ne!(
        requested_link_key("beta"),
        requested_link_key("projects/beta")
    );
}

#[test]
fn a_malformed_requested_value_has_no_key() {
    for malformed in [
        "",
        " ",
        "|x",
        "[[",
        "]]",
        "[[]]",
        "[[beta",
        "beta]]",
        "[beta]",
        "[[a]] [[b]]",
        "see [[beta]]",
        "![[beta]]",
        " [[beta]]",
        "[beta](beta.md)",
    ] {
        assert_eq!(requested_link_key(malformed), None, "`{malformed}`");
    }
}

/// **A target a finding shows selects that finding**, unless the target itself
/// holds a link's syntax. Text that is one whole
/// wikilink names the address inside its brackets, without its alias. Any other
/// text is the address itself, kept to the byte, since a finding's address may
/// come from a Markdown link and hold a `|`, a bracket or an outer space.
#[test]
fn a_requested_target_is_a_whole_wikilinks_address_or_the_text_itself() {
    for (wikilink, address) in [
        ("[[gone]]", "gone"),
        ("[[gone|Lost]]", "gone"),
        ("[[gone#Part|Lost]]", "gone#Part"),
        ("[[gone#^id]]", "gone#^id"),
        ("[[#Part]]", "#Part"),
        ("[[vault://gone]]", "vault://gone"),
        ("[[x[y]]", "x[y"),
    ] {
        assert_eq!(
            requested_link_address(wikilink).as_deref(),
            Some(address),
            "`{wikilink}`"
        );
    }
    for verbatim in [
        "gone",
        "folder/gone.md",
        "gone#Part",
        "gone#^id",
        "vault://gone",
        "pi|pe.md",
        "br[2].md",
        "notes [2024].md",
        "n.md#[1.0]",
        "x[y",
        "note#Bracket [x",
        "gone .md#Part ",
        "trail .md ",
    ] {
        assert_eq!(
            requested_link_address(verbatim).as_deref(),
            Some(verbatim),
            "`{verbatim}`"
        );
    }
    for no_link in [
        "",
        " ",
        "[[",
        "]]",
        "[[]]",
        "[[|x]]",
        "[[gone",
        "gone]]",
        "[[a]] [[b]]",
        "see [[gone]]",
        "![[gone]]",
        " [[gone]]",
        "[gone](gone.md)",
    ] {
        assert_eq!(requested_link_address(no_link), None, "`{no_link}`");
    }
}

/// The bare reading is for a request's value alone: a stored one stays held
/// to the wikilink spelling.
#[test]
fn a_bare_value_is_still_no_stored_link() {
    assert_eq!(key_of("beta"), None);
    assert!(requested_link_key("beta").is_some());
}

#[test]
fn selector_matches_by_link_key() {
    let schema = schema(
        "version: 1
fields:
  project: { type: link }
rules:
  alpha:
    match: { frontmatter: { project: ['[[alpha|Alpha]]'] } }
    required: { owner: }
",
    );
    let rule = schema.rules().next().expect("the one rule");
    let selects = |value: &str| {
        let frontmatter =
            ValueMap::new([("project".to_string(), text(value))]).expect("one key, written once");
        schema.selects(rule, "a.md", &frontmatter, CaseFold::Exact)
    };
    assert!(selects("[[alpha]]"));
    assert!(selects("[[alpha|Other]]"));
    assert!(!selects("[[alpha#Plan]]"));
    assert!(!selects("[[Alpha]]"));
    assert!(!selects("alpha"));
}

/// **A partial match reads the text inside a link's brackets**, its target
/// and its fragment, without its display text. Each case names a text, and
/// the links of a known list whose key starts with it, ends with it and holds
/// it.
#[test]
fn a_partial_text_is_compared_inside_the_links_brackets() {
    let links = [
        "[[beta|B]]",
        "[[projects/beta]]",
        "[[beta#Plan]]",
        "[[#Plan]]",
        "[[Été%_]]",
    ];
    let keys = links.map(|link| link_key(link).expect("a link"));
    let kept = |test: &dyn Fn(&str) -> bool| -> Vec<&str> {
        links
            .iter()
            .zip(&keys)
            .filter(|(_, key)| test(key))
            .map(|(link, _)| *link)
            .collect()
    };
    for (text, starts, ends, holds) in [
        (
            "be",
            &["[[beta|B]]", "[[beta#Plan]]"][..],
            &[][..],
            &["[[beta|B]]", "[[projects/beta]]", "[[beta#Plan]]"][..],
        ),
        (
            "beta",
            &["[[beta|B]]", "[[beta#Plan]]"],
            &["[[beta|B]]", "[[projects/beta]]"],
            &["[[beta|B]]", "[[projects/beta]]", "[[beta#Plan]]"],
        ),
        (
            "#Plan",
            &["[[#Plan]]"],
            &["[[beta#Plan]]", "[[#Plan]]"],
            &["[[beta#Plan]]", "[[#Plan]]"],
        ),
        ("B", &[], &[], &[]),
        ("%_", &[], &["[[Été%_]]"], &["[[Été%_]]"]),
        ("é", &[], &[], &["[[Été%_]]"]),
    ] {
        let (start, end, held) = (
            requested_link_start(text).expect("a start"),
            requested_link_end(text).expect("an end"),
            requested_link_text(text).expect("a text"),
        );
        assert_eq!(kept(&|key| key.starts_with(&start)), starts, "{text}");
        assert_eq!(kept(&|key| key.ends_with(&end)), ends, "{text}");
        assert_eq!(kept(&|key| key.contains(&held)), holds, "{text}");
    }
}

/// A bracket and the `|` before display text stand in no link's target, so a
/// text holding one could match nothing and is refused, as a half-written
/// link is under an equality.
#[test]
fn a_partial_text_no_link_target_can_hold_is_refused() {
    for text in ["", "[[be", "ta]]", "[[beta]]", "be[", "]", "beta|B", "|"] {
        assert_eq!(requested_link_start(text), None, "`{text}`");
        assert_eq!(requested_link_end(text), None, "`{text}`");
        assert_eq!(requested_link_text(text), None, "`{text}`");
    }
}
