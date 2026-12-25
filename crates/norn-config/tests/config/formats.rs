//! `{{date:FORMAT}}` and `{{time:FORMAT}}`: the grammar, what a target or a
//! route refuses at read, the schema's `locale`, and how a host's locale name
//! resolves. What each format writes is judged against Moment itself in the
//! library's own tests.

use std::collections::BTreeMap;

use norn_config::schema::{
    CreationProblem, FillError, LocalTimestamp, Locale, Template, TemplateError, TemplateValues,
    UnsafeValue, VaultSchema, VaultSchemaError,
    rules::{PathBindings, RuleProblem, RuleWork},
};
use norn_wire::{AuthoredValue, CaseFold, ValueMap};

/// Thursday 2026-10-01 at 19:00:05.045, two hours east.
fn evening() -> LocalTimestamp {
    LocalTimestamp::new(2026, 10, 1, 19, 0, 5, 120)
        .and_then(|read| read.with_millisecond(45))
        .expect("a local timestamp")
}

fn values() -> TemplateValues {
    TemplateValues::new(BTreeMap::new(), evening()).with_locale(Locale::english())
}

fn filled(source: &str) -> Result<String, FillError> {
    Template::parse(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"))
        .fill(&values())
}

#[test]
fn a_format_runs_to_the_first_bar_outside_a_bracket() {
    for (source, expected) in [
        ("{{date:YYYY-MM}}", "2026-10"),
        ("{{time:YYYY-MM}}", "2026-10"),
        ("{{date:HH:mm:ss.SSS}}", "19:00:05.045"),
        ("{{time:HH[h]mm}}", "19h00"),
        ("{{date:MMMM | lower}}", "october"),
        ("{{date:MMMM|upper|lower}}", "october"),
        ("{{time:HH:mm | slug}}", "19-00"),
        // Every other space is text.
        ("{{date: D MMM }}", " 1 Oct "),
        ("{{date:D  [|]  MMM |upper}}", "1  |  OCT"),
        ("{{date:[a|b]}}", "a|b"),
        ("{{date:w|lower}}", "40"),
        // An escaped bracket opens no run, and one never closed is text.
        ("{{date:\\[D|lower}}", "[1"),
        ("{{date:[D|lower}}", "[1"),
        ("{{date:\\\\[D|] D}}", "D| 1"),
        // `}}` ends a token wherever it stands.
        ("{{date:[D}}]", "[1]"),
        ("on {{date:dddd}}, at {{time:h a}}", "on Thursday, at 7 pm"),
        // Unformatted tokens are what they were.
        (
            "{{date}} {{time}} {{now}}",
            "2026-10-01 19:00 2026-10-01T19:00:05+02:00",
        ),
    ] {
        assert_eq!(filled(source).as_deref(), Ok(expected), "{source}");
    }
}

#[test]
fn an_empty_format_a_format_on_now_and_an_unknown_filter_are_refused() {
    for source in ["{{date:}}", "{{time:|slug}}", "{{date: |slug}}"] {
        let refused = Template::parse(source).expect_err(source);
        assert!(
            matches!(refused, TemplateError::EmptyFormat { .. }),
            "{source}: {refused:?}"
        );
    }
    let refused = Template::parse("{{now:YYYY}}").expect_err("a format on now");
    assert!(
        matches!(refused, TemplateError::NowFormat { .. }),
        "{refused:?}"
    );
    assert!(refused.to_string().contains("{{date:FORMAT}}"), "{refused}");
    for source in ["{{date:YYYY|short}}", "{{date:YYYY|lower }}"] {
        let refused = Template::parse(source).expect_err(source);
        assert!(
            matches!(refused, TemplateError::UnknownFilter { .. }),
            "{source}: {refused:?}"
        );
    }
    for source in ["{{date :YYYY}}", "{{seq:00}}", "{{var.a:b}}"] {
        assert!(Template::parse(source).is_err(), "{source}");
    }
}

#[test]
fn a_formatted_token_reads_the_clock_and_needs_a_locale() {
    let formatted = Template::parse("{{date:YYYY}}").unwrap();
    assert!(formatted.reads_clock() && formatted.needs_locale());
    let plain = Template::parse("{{date}} {{now}}").unwrap();
    assert!(plain.reads_clock() && !plain.needs_locale());
    let without = TemplateValues::new(BTreeMap::new(), evening());
    assert_eq!(formatted.fill(&without), Err(FillError::NoLocale));
}

fn creation_problem(target: &str) -> Option<(CreationProblem, String)> {
    let bytes = format!("version: 1\ncreatable:\n  task:\n    target: '{target}'\n");
    match VaultSchema::parse(bytes.as_bytes()) {
        Ok(_) => None,
        Err(error) => {
            let message = error.to_string();
            let VaultSchemaError::Creation { problem, .. } = error else {
                panic!("{message}");
            };
            Some((problem, message))
        }
    }
}

#[test]
fn a_target_refuses_a_format_that_can_never_fill() {
    for (target, token, holds) in [
        ("log/{{date:YYYY/MM}}.md", "date:YYYY/MM", '/'),
        ("log/{{date:[a\\b]}}.md", "date:[a\\b]", '\\'),
        ("log/{{time:HH:mm}}.md", "time:HH:mm", ':'),
        ("log/{{date:HH\\:mm | lower}}.md", "date:HH\\:mm|lower", ':'),
        ("log/{{date:YYYYZ}}.md", "date:YYYYZ", 'Z'),
    ] {
        let (problem, message) = creation_problem(target).expect(target);
        assert_eq!(
            problem,
            CreationProblem::FormatNeverFills {
                token: token.to_string(),
                holds,
            },
            "{target}"
        );
        assert!(
            message.contains("{{date:YYYY}}/{{date:MM}}") && message.contains("`slug`"),
            "{message}"
        );
        assert!(message.contains(token), "{message}");
    }
    for target in [
        "log/{{date:YYYY}}/{{date:MM}}.md",
        "log/{{time:HHmm}}.md",
        "log/{{time:HH:mm | slug}}.md",
        "log/{{date:YYYY/MM|slug}}.md",
        "log/{{date:ZZ}}.md",
        "log/{{date:[Z]}}.md",
        "log/{{date:\\Z}}.md",
        // The locale writes a localized format, so it is judged when it fills.
        "log/{{date:L}}.md",
        "log/{{time:LT}}.md",
    ] {
        assert_eq!(creation_problem(target), None, "{target}");
    }
}

#[test]
fn a_format_cannot_put_a_document_outside_its_folder() {
    let target = |source: &str| {
        let bytes = format!("version: 1\ncreatable:\n  task:\n    target: '{source}'\n");
        VaultSchema::parse(bytes.as_bytes())
            .expect("a schema")
            .creation_rule("task")
            .unwrap()
            .target()
            .fill(&values())
    };
    for (source, value, problem) in [
        ("log/{{date:L}}.md", "10/01/2026", UnsafeValue::Separator),
        ("log/{{time:LT}}.md", "7:00 PM", UnsafeValue::Colon),
        ("log/{{date:[..]}}/a.md", "..", UnsafeValue::DotSegment),
        ("log/{{date:[]}}/a.md", "", UnsafeValue::Empty),
    ] {
        let refused = target(source).expect_err(source);
        assert!(
            matches!(&refused, FillError::UnsafeValue { value: held, problem: why, .. }
                if held == value && *why == problem),
            "{source}: {refused:?}"
        );
    }
    assert!(target("log/.{{date:[.]}}/a.md").is_err());
    assert_eq!(
        target("log/{{date:L|slug}}.md").map(|path| path.as_str().to_string()),
        Ok("log/10-01-2026.md".to_string())
    );
}

#[test]
fn a_route_refuses_the_same_formats_and_fills_the_rest() {
    let routed = |route: &str| {
        let bytes = format!(
            "version: 1\nrules:\n  t: {{ allowed_paths: {{ paths: ['**'], route: '{route}' }} }}\n"
        );
        VaultSchema::parse(bytes.as_bytes())
    };
    let refused = routed("log/{{time:HH:mm}}/").expect_err("a colon");
    let VaultSchemaError::Rule { problem, .. } = &refused else {
        panic!("{refused}");
    };
    assert_eq!(
        *problem,
        RuleProblem::RouteFormatNeverFills {
            token: "time:HH:mm".to_string(),
            holds: ':',
        }
    );
    let schema = routed("log/{{date:MMMM|lower}}/").expect("a route");
    let to = schema.rule("t").unwrap().fill_route(
        "a.md",
        &mut || panic!("no field"),
        CaseFold::Exact,
        &mut || Ok(evening()),
        &mut Locale::english,
        &mut PathBindings::default(),
        &mut RuleWork::default(),
    );
    assert_eq!(to.unwrap().unwrap().as_str(), "log/october/a.md");
}

#[test]
fn a_rule_default_takes_a_format_and_asks_for_the_locale_only_then() {
    let fill = |default: &str| {
        let bytes = format!(
            "version: 1\nrules:\n  t: {{ required: {{ day: {{ default: '{default}' }} }} }}\n"
        );
        let mut asked = 0;
        let filled = VaultSchema::parse(bytes.as_bytes())
            .expect("a schema")
            .fill_rule_defaults(
                &ValueMap::default(),
                "a.md",
                &mut || Ok(evening()),
                &mut || {
                    asked += 1;
                    Locale::named("de").unwrap()
                },
                CaseFold::Exact,
                &mut RuleWork::default(),
            )
            .expect("the default fills");
        (filled, asked > 0)
    };
    let day = |text: &str| vec![("day".to_string(), AuthoredValue::string(text))];
    assert_eq!(fill("{{date:dddd}}"), (day("Donnerstag"), true));
    assert_eq!(fill("{{date}}"), (day("2026-10-01"), false));
}

#[test]
fn the_schema_names_its_locale_in_any_letter_case() {
    let locale = |written: &str| {
        VaultSchema::parse(format!("version: 1\nlocale: {written}\n").as_bytes())
            .map(|schema| schema.locale().map(Locale::name))
    };
    for (written, name) in [
        ("en", "en"),
        ("en-US", "en"),
        ("EN-GB", "en-gb"),
        ("pt-br", "pt-br"),
        ("zh-CN", "zh-cn"),
        ("x-pseudo", "x-pseudo"),
    ] {
        assert_eq!(locale(written), Ok(Some(name)), "{written}");
    }
    assert_eq!(locale("~"), Ok(None));
    for (written, close) in [
        ("en_GB", "`en-gb`"),
        ("de-DE", "`de`"),
        ("english", "`en`"),
        ("qq", "`ja`"),
    ] {
        let message = locale(written).expect_err(written).to_string();
        assert!(
            message.contains(&format!("`{written}`")) && message.contains(close),
            "{written}: {message}"
        );
    }
    assert!(locale("[en]").is_err());

    let named = VaultSchema::parse(b"version: 1\nlocale: de\n").unwrap();
    assert!(!named.rederives_documents());
    assert_eq!(
        named.effective_locale(|| panic!("the schema names one")),
        Locale::named("de").unwrap()
    );
    assert_eq!(
        VaultSchema::default().effective_locale(|| Locale::named("fr").unwrap()),
        Locale::named("fr").unwrap()
    );
}

#[test]
fn a_hosts_locale_name_resolves_as_moment_resolves_it() {
    for (host, name) in [
        ("de_DE.UTF-8", "de"),
        ("en_GB.utf8", "en-gb"),
        ("en_US.UTF-8", "en"),
        ("pt_BR", "pt-br"),
        ("pt_PT@euro", "pt"),
        ("ca_ES@valencia", "ca"),
        ("de-AT", "de-at"),
        ("C", "en"),
        ("C.UTF-8", "en"),
        ("POSIX", "en"),
        ("", "en"),
        ("xx_YY", "en"),
        ("no_NO.UTF-8", "nb"),
        ("zh_CN.UTF-8", "zh-cn"),
        ("zh_TW", "zh-tw"),
        ("zh_HK", "zh-hk"),
        ("zh_SG", "zh-cn"),
        ("zh-Hans-CN", "zh-cn"),
        ("zh-Hans-HK", "zh-cn"),
        ("zh-Hant-TW", "zh-tw"),
        ("zh-Hant-HK", "zh-hk"),
        ("zh-Hant-US", "zh-tw"),
        ("sr_RS", "sr"),
        ("sr_RS@latin", "sr"),
        ("sr-Latn-RS", "sr"),
        ("sr_RS@cyrl", "sr-cyrl"),
        ("sr-Cyrl-RS", "sr-cyrl"),
    ] {
        assert_eq!(Locale::of_host(host).name(), name, "{host}");
    }
}
