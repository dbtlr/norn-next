//! The vault schema's content model: sections, tag folding, refusals, typed
//! ordering, glob patterns, and wire vocabulary parity.

use std::cmp::Ordering;

use norn_config::schema::typed::{Comparison, ComparisonSignal, Offset};
use norn_config::schema::{
    CaseFold, FieldType, Pattern, Shape, TypedValue, UndeclaredTags, VaultSchema, VaultSchemaError,
};

const WHOLE: &[u8] = b"version: 1
fields:
  title:
    type: text
  created:
    type: date
  rating:
    type: number
  draft:
    type: boolean
  status:
    type: text
    shape: single
tags:
  declared: [area, project]
  patterns: [\"person/**\"]
  undeclared: report
paths:
  ambiguity_ignore: [\"archive/**\", \"attachments/*\"]
rules:
  draft:
    match:
      frontmatter: { draft: true }
    required:
      title:
";

#[test]
fn whole_schema_reads_every_section_and_is_pure() {
    let schema = VaultSchema::parse(WHOLE).expect("a whole schema");
    assert_eq!(schema, VaultSchema::parse(WHOLE).expect("same bytes again"));

    let fields: Vec<(&str, FieldType)> = schema
        .fields()
        .map(|(key, field)| (key, field.kind()))
        .collect();
    assert_eq!(
        fields,
        vec![
            ("created", FieldType::Date),
            ("draft", FieldType::Boolean),
            ("rating", FieldType::Number),
            ("status", FieldType::Text),
            ("title", FieldType::Text),
        ]
    );
    assert_eq!(
        schema.tags().declared().collect::<Vec<_>>(),
        vec!["area", "project"]
    );
    assert_eq!(
        schema
            .tags()
            .patterns()
            .iter()
            .map(Pattern::as_str)
            .collect::<Vec<_>>(),
        vec!["person/**"]
    );
    assert_eq!(schema.tags().undeclared(), UndeclaredTags::Report);
    assert_eq!(
        schema
            .ambiguity_ignore()
            .iter()
            .map(Pattern::as_str)
            .collect::<Vec<_>>(),
        vec!["archive/**", "attachments/*"]
    );
    assert_eq!(
        schema.field("status").and_then(|field| field.shape()),
        Some(Shape::Single)
    );
    assert_eq!(
        schema.rules().map(|rule| rule.name()).collect::<Vec<_>>(),
        ["draft"]
    );
}

/// `paths.exclude` reads the shared pattern grammar, stays apart from
/// `paths.ambiguity_ignore`, and refuses a pattern that names nothing with a
/// located error.
#[test]
fn path_exclusions_read_the_shared_grammar_and_refuse_located() {
    let schema = VaultSchema::parse(
        b"version: 1\npaths:\n  exclude: [\"archive/**\", \"**/*.pdf\"]\n  ambiguity_ignore: [\"old/**\"]\n",
    )
    .expect("a schema declaring exclusions");
    let spelled = |patterns: &[Pattern]| {
        patterns
            .iter()
            .map(Pattern::as_str)
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(spelled(schema.exclude()), ["archive/**", "**/*.pdf"]);
    assert_eq!(spelled(schema.ambiguity_ignore()), ["old/**"]);
    // An exclusion is no per-document declaration: it changes which
    // documents the vault holds, not what any one of them derives.
    assert!(!schema.rederives_documents());
    let bare = VaultSchema::parse(b"version: 1\n").unwrap();
    assert!(bare.exclude().is_empty());
    let ignore_only =
        VaultSchema::parse(b"version: 1\npaths:\n  ambiguity_ignore: [\"a/**\"]\n").unwrap();
    assert!(ignore_only.exclude().is_empty());

    assert_eq!(
        VaultSchema::parse(b"version: 1\npaths:\n  exclude: [\"\"]\n").unwrap_err(),
        VaultSchemaError::Section {
            at: "paths.exclude".to_string(),
            wanted: "a pattern",
            found: "a pattern cannot be empty".to_string(),
        }
    );
    assert_eq!(
        VaultSchema::parse(b"version: 1\npaths:\n  exclude: archive\n").unwrap_err(),
        VaultSchemaError::Section {
            at: "paths.exclude".to_string(),
            wanted: "a sequence of patterns",
            found: "a string".to_string(),
        }
    );
    for glob in ["archive//old", "/archive", "archive/"] {
        let bytes = format!("version: 1\npaths:\n  exclude: [\"{glob}\"]\n");
        let error = VaultSchema::parse(bytes.as_bytes()).unwrap_err();
        assert_eq!(
            error,
            VaultSchemaError::Glob {
                at: "paths.exclude".to_string(),
                glob: glob.to_string(),
                problem: norn_config::schema::GlobProblem::EmptySegment,
            },
            "{glob}"
        );
        assert!(
            error
                .to_string()
                .starts_with("`paths.exclude` holds the glob")
        );
    }
    // A `.` or `..` segment names nothing either: no vault path holds one.
    for (glob, segment) in [
        ("./archive/**", "."),
        ("archive/./old", "."),
        ("archive/../old", ".."),
    ] {
        let bytes = format!("version: 1\npaths:\n  exclude: [\"{glob}\"]\n");
        assert_eq!(
            VaultSchema::parse(bytes.as_bytes()).unwrap_err(),
            VaultSchemaError::Glob {
                at: "paths.exclude".to_string(),
                glob: glob.to_string(),
                problem: norn_config::schema::GlobProblem::DotSegment {
                    segment: segment.to_string(),
                },
            },
            "{glob}"
        );
    }
}

/// `paths.validation_exempt` reads the grammar `paths.exclude` reads, with
/// the same located refusals, and names a place exactly as an exclusion
/// does: the path or a folder above it, by whole segments, under the
/// caller's fold. A schema stating no exemption exempts nothing.
#[test]
fn validation_exemptions_read_and_match_as_exclusions_do() {
    let schema = VaultSchema::parse(
        b"version: 1\npaths:\n  exclude: [\"archive/**\"]\n  validation_exempt: [\"templates/**\", \"drafts/*\", \"**/*.tpl.md\"]\n",
    )
    .expect("a schema declaring exemptions");
    let spelled: Vec<&str> = schema
        .validation_exempt()
        .iter()
        .map(Pattern::as_str)
        .collect();
    assert_eq!(spelled, ["templates/**", "drafts/*", "**/*.tpl.md"]);
    assert_eq!(
        schema
            .exclude()
            .iter()
            .map(Pattern::as_str)
            .collect::<Vec<_>>(),
        ["archive/**"]
    );
    for case in [CaseFold::Exact, CaseFold::Ascii] {
        assert!(schema.exempts("templates/meeting.md", case));
        assert!(schema.exempts("templates/deep/meeting.md", case));
        assert!(!schema.exempts("templates-old/meeting.md", case));
        assert!(schema.exempts("drafts/one.md", case));
        assert!(schema.exempts("drafts/one/two.md", case));
        assert!(schema.exempts("notes/weekly.tpl.md", case));
        assert!(!schema.exempts("notes/weekly.md", case));
        assert_eq!(
            schema.exempts("Templates/meeting.md", case),
            case == CaseFold::Ascii
        );
    }
    // Where a document is judged at all reads where it stands, so a move
    // that carries a document byte for byte is judged again.
    assert!(schema.reads_document_paths());

    let bare = VaultSchema::parse(b"version: 1\n").unwrap();
    assert!(bare.validation_exempt().is_empty());
    assert!(!bare.exempts("templates/meeting.md", CaseFold::Ascii));
    assert!(!bare.reads_document_paths());

    assert_eq!(
        VaultSchema::parse(b"version: 1\npaths:\n  validation_exempt: templates\n").unwrap_err(),
        VaultSchemaError::Section {
            at: "paths.validation_exempt".to_string(),
            wanted: "a sequence of patterns",
            found: "a string".to_string(),
        }
    );
    for glob in ["templates//old", "/templates", "templates/"] {
        let bytes = format!("version: 1\npaths:\n  validation_exempt: [\"{glob}\"]\n");
        assert_eq!(
            VaultSchema::parse(bytes.as_bytes()).unwrap_err(),
            VaultSchemaError::Glob {
                at: "paths.validation_exempt".to_string(),
                glob: glob.to_string(),
                problem: norn_config::schema::GlobProblem::EmptySegment,
            },
            "{glob}"
        );
    }
    for glob in ["./templates/**", "templates/../x"] {
        let bytes = format!("version: 1\npaths:\n  validation_exempt: [\"{glob}\"]\n");
        assert!(
            matches!(
                VaultSchema::parse(bytes.as_bytes()).unwrap_err(),
                VaultSchemaError::Glob {
                    problem: norn_config::schema::GlobProblem::DotSegment { .. },
                    ..
                }
            ),
            "{glob}"
        );
    }
}

#[test]
fn rederives_documents_boundaries() {
    let bare = VaultSchema::parse(b"version: 1\n").unwrap();
    assert_eq!(bare.fields().count(), 0);
    assert_eq!(bare.tags().declared().count(), 0);
    assert!(bare.ambiguity_ignore().is_empty());
    assert_eq!(bare.rules().count(), 0);
    assert!(!bare.rederives_documents());

    let listed_only = VaultSchema::parse(b"version: 1\ntags:\n  declared: [area]\n").unwrap();
    assert!(listed_only.tags().admits("area") && !listed_only.tags().admits("project"));
    assert!(!listed_only.tags().reports_undeclared() && !listed_only.rederives_documents());

    let empty_report = VaultSchema::parse(b"version: 1\ntags:\n  undeclared: report\n").unwrap();
    assert!(!empty_report.tags().reports_undeclared() && !empty_report.rederives_documents());

    for kind in FieldType::ALL {
        let bytes = format!("version: 1\nfields:\n  rating:\n    type: {kind}\n");
        let schema = VaultSchema::parse(bytes.as_bytes()).unwrap();
        assert!(!schema.tags().reports_undeclared());
        assert!(schema.rederives_documents(), "{kind}");
    }
    assert!(FieldType::Text.orders_as_text() && FieldType::Tags.orders_as_text());
    for kind in [FieldType::Number, FieldType::Boolean, FieldType::Date] {
        assert!(!kind.orders_as_text(), "{kind}");
    }

    let with_rule =
        VaultSchema::parse(b"version: 1\nrules:\n  r: { required: { owner: } }\n").unwrap();
    assert_eq!(with_rule.fields().count(), 0);
    assert!(!with_rule.tags().reports_undeclared() && with_rule.rederives_documents());
}

#[test]
fn tag_facet_folding_and_deduplication() {
    let whole = VaultSchema::parse(WHOLE).unwrap();
    for admitted in [
        "area",
        "project",
        "person/ada",
        "person/ada/notes",
        "person",
    ] {
        assert!(whole.tags().admits(admitted), "`{admitted}`");
    }
    assert!(!whole.tags().admits("ephemeral"));
    assert!(whole.tags().reports_undeclared() && whole.rederives_documents());

    let folded = VaultSchema::parse(
        "version: 1\ntags:\n  declared: [Work, über, café]\n  patterns: [\"area/**\", \"Person/*\"]\n  undeclared: report\n"
            .as_bytes(),
    )
    .unwrap();
    for admitted in [
        "Work",
        "work",
        "WORK",
        "Über",
        "ÜBER",
        "café",
        "CAFÉ",
        "Area/Work",
        "AREA",
        "person/Ada",
    ] {
        assert!(folded.tags().admits(admitted), "`{admitted}`");
    }
    for refused in ["cafe", "uber", "Person/Ada/Notes", "Work/Area"] {
        assert!(!folded.tags().admits(refused), "`{refused}`");
    }

    // Sigma and dotted-I fold character-by-character around wildcards.
    let wild = VaultSchema::parse(
        "version: 1\ntags:\n  patterns: [\"ΑΣ*\", \"*Σ\", \"a?b\", \"x/?\"]\n  undeclared: report\n"
            .as_bytes(),
    )
    .unwrap();
    for admitted in ["ΑΣΒ", "ΒΣ", "aİb", "x/İ", "ασβ", "βσ"] {
        assert!(wild.tags().admits(admitted), "`{admitted}`");
    }

    let dup_patterns = VaultSchema::parse(
        b"version: 1\ntags:\n  patterns: [\"Area/**\", \"person/*\", \"area/**\", \"AREA/**\"]\n",
    )
    .unwrap();
    assert_eq!(
        dup_patterns
            .tags()
            .patterns()
            .iter()
            .map(Pattern::as_str)
            .collect::<Vec<_>>(),
        ["Area/**", "person/*"]
    );

    let dup_names =
        VaultSchema::parse(b"version: 1\ntags:\n  declared: [work, Alpha, Work, WORK, alpha]\n")
            .unwrap();
    assert_eq!(
        dup_names.tags().declared().collect::<Vec<&str>>(),
        ["Alpha", "work"]
    );
}

#[test]
fn schema_parse_refusals_and_unknown_keys() {
    assert!(matches!(
        VaultSchema::parse(&[0xff, 0xfe]).unwrap_err(),
        VaultSchemaError::NotUtf8 { .. }
    ));
    assert!(matches!(
        VaultSchema::parse(b"\tversion: 1\n").unwrap_err(),
        VaultSchemaError::NotYaml { .. }
    ));
    assert_eq!(
        VaultSchema::parse(b"- version\n").unwrap_err(),
        VaultSchemaError::NotAMapping {
            found: "a sequence"
        }
    );
    assert!(matches!(
        VaultSchema::parse(b"fields: {}\n").unwrap_err(),
        VaultSchemaError::Version { .. }
    ));
    assert!(matches!(
        VaultSchema::parse(b"version: 9\n").unwrap_err(),
        VaultSchemaError::Version { detail } if detail.contains("version 9")
    ));
    assert_eq!(
        VaultSchema::parse(b"version: 1\nfields:\n  created:\n    type: instant\n").unwrap_err(),
        VaultSchemaError::Section {
            at: "fields.created.type".to_string(),
            wanted: "a declared type",
            found: "a string".to_string(),
        }
    );
    assert!(matches!(
        VaultSchema::parse(b"version: 1\npaths:\n  ambiguity_ignore: [\"\"]\n").unwrap_err(),
        VaultSchemaError::Section { at, .. } if at == "paths.ambiguity_ignore"
    ));

    let unknown_cases: &[(&[u8], &str, &str)] = &[
        (b"version: 1\nunknown_section: {}\n", "", "unknown_section"),
        (b"version: 1\ntagz:\n  declared: [area]\n", "", "tagz"),
        (
            b"version: 1\ntags:\n  declared: [area]\n  undecalred: report\n",
            "tags",
            "undecalred",
        ),
        (
            b"version: 1\nfields:\n  title:\n    typo: true\n",
            "fields.title",
            "typo",
        ),
        (b"version: 1\nfolders:\n  - path: journal\n", "", "folders"),
        (
            b"version: 1\nfields:\n  title:\n    required: true\n",
            "fields.title",
            "required",
        ),
        (
            b"version: 1\nfields:\n  status:\n    one_of: [draft, live]\n",
            "fields.status",
            "one_of",
        ),
        (
            b"version: 1\npaths:\n  ambiguity_ignor: [\"archive/**\"]\n",
            "paths",
            "ambiguity_ignor",
        ),
    ];
    for (bytes, section, key) in unknown_cases {
        let error = VaultSchema::parse(bytes).unwrap_err();
        let VaultSchemaError::UnknownKey {
            section: refused_section,
            key: refused_key,
            ..
        } = &error
        else {
            panic!("{error}");
        };
        assert_eq!(
            (refused_section.as_str(), refused_key.as_str()),
            (*section, *key)
        );
        assert!(error.to_string().contains(key), "{error}");
    }
}

#[test]
fn no_malformed_schema_panics() {
    for bytes in [
        &b""[..],
        b"version: 1\nfields: []\n",
        b"version: 1\ntags: 4\n",
        b"version: 1\ntags:\n  undeclared: maybe\n",
        b"version: 1\npaths: []\n",
        b"version: true\n",
        b"version: 1\nfields:\n  title: text\n",
        b"version: 1\nrules: []\n",
        b"version: 1\nrules:\n  r: 4\n",
        b"version: 1\nrules:\n  r: { severity: fatal }\n",
        b"version: 1\nrules:\n  r: { match: { path: '' } }\n",
        b"version: 1\nrules:\n  r: { match: { path: '<a>/<a>/**' } }\n",
        b"version: 1\nrules:\n  r: { match: { path: '<' } }\n",
        b"version: 1\nrules:\n  r: { match: { frontmatter: { kind: [[], {}] } } }\n",
        b"version: 1\nrules:\n  r: { required: { a: { default: '{{seq' } } }\n",
        b"version: 1\nrules:\n  r: { required: { a: { default: '{{path.nope}}' } } }\n",
        b"version: 1\nrules:\n  r: { one_of: { s: { values: 3 } } }\n",
        b"version: 1\nrules:\n  r: { one_of: { s: { values: [], synonyms: { a: b } } } }\n",
        b"version: 1\nrules:\n  r: { max_length: { t: -1 } }\n",
        b"version: 1\nrules:\n  r: { forbidden: { x: { rename_to: 5 } } }\n",
        b"version: 1\nrules:\n  r: { allowed_paths: { paths: [], route: 'x/' } }\n",
        b"version: 1\nrules:\n  r: { allowed_paths: { paths: ['**'], route: '{{path.p}}/' } }\n",
        b"version: 1\nrules:\n  r: { exclude: 5 }\n",
    ] {
        let _ = VaultSchema::parse(bytes);
    }
}

#[test]
fn integer_bounds_refused_rather_than_wrapped() {
    for (bytes, at) in [
        (&b"version: 18446744073709551617\n"[..], "version"),
        (
            b"version: 1\nrules:\n  r: { max_length: { title: 18446744073709551621 } }\n",
            "rules.r.max_length.title",
        ),
    ] {
        let error = VaultSchema::parse(bytes).unwrap_err();
        assert!(
            matches!(&error, VaultSchemaError::NotYaml { message } if message.starts_with(at)),
            "{error}"
        );
    }
    for version in [&b"version: 1.0\n"[..], b"version: 1e30\n"] {
        let error = VaultSchema::parse(version).unwrap_err();
        assert!(
            matches!(&error, VaultSchemaError::Version { detail } if detail.contains("an integer")),
            "{error}"
        );
    }
    for limit in ["1e30", "4.5"] {
        let bytes = format!("version: 1\nrules:\n  r: {{ max_length: {{ title: {limit} }} }}\n");
        let error = VaultSchema::parse(bytes.as_bytes()).unwrap_err();
        assert!(
            matches!(&error, VaultSchemaError::Section { at, .. } if at == "rules.r.max_length.title"),
            "{error}"
        );
    }
    let schema = VaultSchema::parse(
        b"version: 1\nrules:\n  r: { max_length: { title: 18446744073709551615 } }\n",
    )
    .unwrap();
    assert_eq!(
        schema.rule("r").unwrap().max_length().collect::<Vec<_>>(),
        [("title", u64::MAX)]
    );
}

#[test]
fn typed_undeclared_number_and_boolean_ordering() {
    let bare = VaultSchema::parse(b"version: 1\n").unwrap();
    assert_eq!(bare.declared_type("anything"), FieldType::Text);
    assert_eq!(
        bare.typed("anything", "10").unwrap(),
        TypedValue::Text("10".to_string())
    );

    let schema = VaultSchema::parse(WHOLE).unwrap();
    let numbers: Vec<TypedValue> = ["-12.5", "-0.5", "0", "0.5", "2", "10", "12.5", "1000"]
        .iter()
        .map(|raw| schema.typed("rating", raw).unwrap())
        .collect();
    for pair in numbers.windows(2) {
        assert_eq!(pair[0].cmp(&pair[1]), Ordering::Less, "{pair:?}");
        assert!(pair[0].sort_key() < pair[1].sort_key(), "{pair:?}");
    }
    assert_eq!("10".cmp("2"), Ordering::Less);

    let no = schema.typed("draft", "false").unwrap();
    let yes = schema.typed("draft", "true").unwrap();
    assert_eq!(no.cmp(&yes), Ordering::Less);
    assert!(no.sort_key() < yes.sort_key());
}

#[test]
fn date_ordering_offsets_and_mixed_offset_signal() {
    let schema = VaultSchema::parse(WHOLE).unwrap();
    let read = |raw: &str| schema.typed("created", raw).unwrap();

    let values: Vec<TypedValue> = [
        "1969-07-20",
        "2026-03-04",
        "2026-03-04T09:00:00",
        "2026-03-04T09:00:00Z",
        "2026-03-04T10:00:00+01:00",
        "2026-03-05",
    ]
    .iter()
    .map(|raw| read(raw))
    .collect();
    for pair in values.windows(2) {
        assert!(pair[0].cmp(&pair[1]) != Ordering::Greater, "{pair:?}");
        assert!(pair[0].sort_key() <= pair[1].sort_key(), "{pair:?}");
    }
    assert_eq!(values[3].cmp(&values[4]), Ordering::Equal);
    assert_eq!(values[0].cmp(&values[1]), Ordering::Less);

    // Chronological order overrides text order.
    let noon = read("2026-03-04T12:00:00+05:00");
    let evening = read("2026-03-04T09:00:00Z");
    assert_eq!(
        "2026-03-04T12:00:00+05:00".cmp("2026-03-04T09:00:00Z"),
        Ordering::Greater
    );
    assert_eq!(noon.cmp(&evening), Ordering::Less);

    // Mixed offset is signalled in both directions; alike offsets are not.
    let stated = read("2026-03-04T09:00:00Z");
    let unstated = read("2026-03-04T09:00:00");
    assert_eq!(
        stated.compare(&unstated),
        Comparison {
            ordering: Ordering::Equal,
            signal: Some(ComparisonSignal::MixedOffset),
        }
    );
    assert_eq!(
        unstated.compare(&stated).signal,
        Some(ComparisonSignal::MixedOffset)
    );
    assert_eq!(
        stated.compare(&read("2026-03-04T10:00:00+02:00")).signal,
        None
    );
    assert_eq!(
        read("2026-03-04")
            .compare(&read("2026-03-05T09:00:00"))
            .signal,
        None
    );

    let offset = |raw: &str| match read(raw) {
        TypedValue::Date(date) => date.offset(),
        other => panic!("expected date: {other:?}"),
    };
    assert_eq!(offset("2026-03-04"), Offset::Unstated);
    assert_eq!(offset("2026-03-04T09:00:00"), Offset::Unstated);
    assert_eq!(offset("2026-03-04T09:00:00Z"), Offset::Stated(0));
    assert_eq!(offset("2026-03-04T09:00:00+02:30"), Offset::Stated(150));
    assert_eq!(offset("2026-03-04T09:00:00-08:00"), Offset::Stated(-480));
}

#[test]
fn typed_value_refusals_calendar_days_and_leap_seconds() {
    let schema = VaultSchema::parse(WHOLE).unwrap();
    assert_eq!(
        schema.typed("rating", "high").unwrap_err().declared,
        FieldType::Number
    );
    assert_eq!(
        schema.typed("created", "soon").unwrap_err().declared,
        FieldType::Date
    );
    assert_eq!(
        schema.typed("draft", "yes").unwrap_err().declared,
        FieldType::Boolean
    );
    assert!(schema.typed("rating", "NaN").is_err());
    assert!(schema.typed("rating", "inf").is_err());

    for invalid_date in [
        "2026-02-29",
        "1900-02-29",
        "2026-02-30",
        "2026-04-31",
        "2026-06-31",
        "2026-09-31",
        "2026-11-31",
        "2026-01-32",
        "2026-13-01",
        "2026-01-00",
        "20261-01-01",
        "2026-1-1",
        "2026-01-01T23:59:60Z",
        "2026-01-01T24:00:00",
        "2026-01-01T23:60:00",
    ] {
        assert!(
            schema.typed("created", invalid_date).is_err(),
            "{invalid_date}"
        );
    }
    for valid_date in [
        "2026-02-28",
        "2024-02-29",
        "2000-02-29",
        "2026-04-30",
        "2026-01-31",
        "2026-12-31",
        "2026-01-01T23:59:59Z",
    ] {
        assert!(schema.typed("created", valid_date).is_ok(), "{valid_date}");
    }
}

#[test]
fn equality_ordering_and_sort_key_are_one_relation() {
    let schema = VaultSchema::parse(WHOLE).unwrap();
    let read = |raw: &str| schema.typed("rating", raw).unwrap();

    assert_eq!(read("0"), read("-0"));
    assert_eq!(read("0").cmp(&read("-0")), Ordering::Equal);
    assert_eq!(read("0").sort_key(), read("-0").sort_key());
    assert_eq!(read("1e3"), read("1000"));

    let values = [
        read("-0"),
        read("0"),
        read("0.0"),
        read("1e3"),
        read("1000"),
        read("-12.5"),
        schema.typed("title", "note").unwrap(),
        schema.typed("draft", "true").unwrap(),
        schema.typed("created", "2026-03-04").unwrap(),
    ];
    for left in &values {
        for right in &values {
            assert_eq!(
                left == right,
                left.cmp(right) == Ordering::Equal,
                "{left:?} vs {right:?}"
            );
            assert_eq!(
                left.cmp(right),
                left.sort_key().cmp(&right.sort_key()),
                "{left:?} vs {right:?}"
            );
        }
    }
}

#[test]
fn pattern_matching_case_sensitivity_and_linear_time() {
    let cases: &[(&str, &str, bool)] = &[
        ("archive", "archive", true),
        ("archive", "archive/notes.md", false),
        ("archive/**", "archive/notes.md", true),
        ("archive/**", "archive/deep/notes.md", true),
        ("archive/**", "archive/", true),
        ("archive/**", "archive", true),
        ("archive/*", "archive/notes.md", true),
        ("archive/*", "archive/deep/notes.md", false),
        ("**/notes.md", "notes.md", true),
        ("**/notes.md", "a/b/notes.md", true),
        ("note?.md", "note1.md", true),
        ("note?.md", "note.md", false),
        ("*.md", "notes.md", true),
        ("*.md", "a/notes.md", false),
        ("person/**", "person/ada", true),
        ("person/**", "person", true),
        ("Archive/**", "Archive/notes.md", true),
        ("Archive/**", "archive/notes.md", false),
    ];
    for (pattern, subject, expected) in cases {
        let p = Pattern::parse(pattern).unwrap();
        assert_eq!(
            p.matches(subject, CaseFold::Exact),
            *expected,
            "{pattern} vs {subject}"
        );
    }

    let pattern = Pattern::parse(&format!("{}b", "a*".repeat(12))).unwrap();
    let subject = "a".repeat(64);
    let segments = Pattern::parse(&format!("{}b", "a/**/".repeat(12))).unwrap();
    let deep = vec!["a"; 64].join("/");
    let started = std::time::Instant::now();
    assert!(!pattern.matches(&subject, CaseFold::Exact));
    assert!(!segments.matches(&deep, CaseFold::Exact));
    assert!(pattern.matches(&format!("{subject}b"), CaseFold::Exact));
    assert!(segments.matches(&format!("{deep}/b"), CaseFold::Exact));
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
}

#[test]
fn wire_vocabulary_parity() {
    assert_eq!(
        FieldType::ALL
            .iter()
            .map(|k| k.as_str())
            .collect::<Vec<_>>(),
        norn_wire::FieldType::ALL
            .iter()
            .map(norn_wire::FieldType::as_str)
            .collect::<Vec<_>>()
    );
    for kind in FieldType::ALL {
        assert_eq!(FieldType::named(kind.as_str()), Some(kind));
    }

    assert_eq!(
        Shape::ALL.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
        norn_wire::FieldShape::ALL
            .iter()
            .map(norn_wire::FieldShape::as_str)
            .collect::<Vec<_>>()
    );
    for shape in Shape::ALL {
        assert_eq!(Shape::named(shape.as_str()), Some(shape));
    }

    assert_eq!(
        UndeclaredTags::ALL
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>(),
        norn_wire::TagStance::ALL
            .iter()
            .map(norn_wire::TagStance::as_str)
            .collect::<Vec<_>>()
    );
}

// An alias in a schema reads the most recent node with its anchor (YAML 1.2.2,
// section 7.1). Each schema below reuses a name and then anchors a third node,
// which must not change what the reused name reads.

#[test]
fn an_alias_reads_the_most_recent_scalar_of_a_reused_anchor() {
    let schema = VaultSchema::parse(
        b"version: 1\nfields:\n  a: { type: &x text }\n  b: { type: &x date }\n  c: { type: *x }\n  d: { type: &y number }\n",
    )
    .expect("a schema reusing a scalar anchor");
    assert_eq!(
        schema.field("c").map(|field| field.kind()),
        Some(FieldType::Date)
    );
}

#[test]
fn an_alias_reads_the_most_recent_list_of_a_reused_anchor() {
    let schema = VaultSchema::parse(
        b"version: 1\npaths:\n  exclude: &x [\"a/**\"]\n  ambiguity_ignore: &x [\"b/**\"]\n  validation_exempt: *x\ntags:\n  declared: &y [other]\n",
    )
    .expect("a schema reusing a list anchor");
    assert_eq!(
        schema
            .validation_exempt()
            .iter()
            .map(Pattern::as_str)
            .collect::<Vec<_>>(),
        ["b/**"]
    );
}

#[test]
fn an_alias_reads_the_most_recent_mapping_of_a_reused_anchor() {
    let schema = VaultSchema::parse(
        b"version: 1\nfields:\n  a: &x { type: text }\n  b: &x { type: date }\n  c: *x\n  d: &y { type: number }\n",
    )
    .expect("a schema reusing a mapping anchor");
    assert_eq!(
        schema.field("c").map(|field| field.kind()),
        Some(FieldType::Date)
    );
}
