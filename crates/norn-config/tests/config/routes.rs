//! Repair routes that read the misplaced note: the tokens a route admits, the
//! file a route may name, and what each value refuses.

use norn_config::schema::{
    CaseFold, CreationProblem, FieldProblem, FillError, FillRefusal, PathBindings, RuleProblem,
    RuleWork, TemplateError, UnsafeValue, VaultSchema, VaultSchemaError,
};
use norn_wire::{AuthoredValue, PathProblem, ValueMap};

/// A schema whose rule `inbox` allows `paths` and routes by `route`.
fn routing(paths: &str, route: &str) -> Result<VaultSchema, VaultSchemaError> {
    VaultSchema::parse(
        format!(
            "version: 1\nrules:\n  inbox:\n    match: {{path: '<area>/**'}}\n    allowed_paths: {{paths: ['{paths}'], route: \"{route}\"}}\n"
        )
        .as_bytes(),
    )
}

/// Why `route` is refused at read, and the refusal in words.
fn refused(paths: &str, route: &str) -> (RuleProblem, String) {
    let error = routing(paths, route).expect_err("a route refused at read");
    let message = error.to_string();
    let VaultSchemaError::Rule { at, problem } = error else {
        panic!("{message}");
    };
    assert_eq!(at, "rules.inbox.allowed_paths.route");
    assert!(message.contains(&at), "{message}");
    (problem, message)
}

/// Where `route` sends the note at `path` holding `fields`; `None` for a note
/// whose frontmatter does not read.
fn sent(
    paths: &str,
    route: &str,
    path: &str,
    fields: Option<ValueMap>,
) -> Result<String, FillRefusal> {
    routing(paths, route)
        .unwrap_or_else(|error| panic!("{route}: {error}"))
        .rule("inbox")
        .unwrap()
        .fill_route(
            path,
            &mut || fields.clone(),
            CaseFold::Exact,
            &mut || panic!("no clock"),
            &mut || panic!("no format"),
            &mut PathBindings::default(),
            &mut RuleWork::default(),
        )
        .expect("a declared route")
        .map(|to| to.as_str().to_string())
}

fn fields(entries: &[(&str, AuthoredValue)]) -> Option<ValueMap> {
    Some(
        ValueMap::new(
            entries
                .iter()
                .map(|(name, value)| ((*name).to_string(), value.clone())),
        )
        .unwrap(),
    )
}

fn text(value: &str) -> AuthoredValue {
    AuthoredValue::string(value)
}

/// **A route ending in `/` keeps the file name and any other route names the
/// file**, from the note's fields, its stem and its path captures, each value
/// through the shared filters and in its one text form.
#[test]
fn a_route_fills_from_the_notes_fields_and_stem() {
    let note = || {
        fields(&[
            ("project", text("Rail")),
            ("title", text("Spring Launch")),
            ("Due Date", text("2026-10-01")),
            ("rank", AuthoredValue::Integer(7)),
            ("ready", AuthoredValue::Bool(true)),
            (
                "score",
                AuthoredValue::Float(norn_wire::FiniteFloat::new(1.5).unwrap()),
            ),
        ])
    };
    for (route, to) in [
        ("p/{{frontmatter.project}}/", "p/Rail/v1.2 draft.md"),
        (
            "p/{{frontmatter.project}}/{{frontmatter.title | slug}}.md",
            "p/Rail/spring-launch.md",
        ),
        ("p/{{stem}}.md", "p/v1.2 draft.md"),
        ("p/{{stem | slug}}/", "p/v1-2-draft/v1.2 draft.md"),
        (
            "p/{{path.area | lower}}-{{stem | titlecase}}.md",
            "p/inbox-V1.2 Draft.md",
        ),
        ("p/{{frontmatter.Due Date}}.md", "p/2026-10-01.md"),
        (
            "p/{{frontmatter.rank}}-{{frontmatter.ready}}-{{frontmatter.score}}.md",
            "p/7-true-1.5.md",
        ),
        ("p/README.md", "p/README.md"),
    ] {
        assert_eq!(
            sent("p/**", route, "Inbox/v1.2 draft.md", note()).as_deref(),
            Ok(to),
            "{route}"
        );
    }
    // A route reading no field never asks for the frontmatter.
    let schema = routing("p/**", "p/{{stem}}/").unwrap();
    let filled = schema.rule("inbox").unwrap().fill_route(
        "Inbox/a.md",
        &mut || panic!("no field is read"),
        CaseFold::Exact,
        &mut || panic!("no clock"),
        &mut || panic!("no format"),
        &mut PathBindings::default(),
        &mut RuleWork::default(),
    );
    assert_eq!(filled.unwrap().unwrap().as_str(), "p/a/a.md");
}

/// **A field that gives no one plain value fills nothing, naming the field**:
/// absent, null, a list, a map, a wikilink, or a frontmatter that does not
/// read; and so does one whose value is no file or folder name, naming the
/// token and the value.
#[test]
fn an_unusable_field_fills_no_route_and_is_named() {
    let to = |value: Option<AuthoredValue>| {
        let held = value.map(|value| ("project", value));
        sent(
            "p/**",
            "p/{{frontmatter.project}}/",
            "Inbox/a.md",
            fields(held.as_slice()),
        )
        .unwrap_err()
    };
    let map = AuthoredValue::map([("a".to_string(), text("b"))]).unwrap();
    for (value, problem, words) in [
        (None, FieldProblem::Missing, "does not hold"),
        (Some(AuthoredValue::Null), FieldProblem::Null, "is empty"),
        (
            Some(AuthoredValue::list([text("Rail")])),
            FieldProblem::List,
            "is a list",
        ),
        (Some(map), FieldProblem::Map, "is a map"),
        (
            Some(text("[[Rail]]")),
            FieldProblem::Link,
            "holds a wikilink",
        ),
        (
            Some(text("see [[Rail|x]]")),
            FieldProblem::Link,
            "holds a wikilink",
        ),
    ] {
        let FillRefusal::Unfillable(error) = to(value) else {
            panic!("{problem:?}");
        };
        assert_eq!(
            error,
            FillError::UnusableField {
                name: "project".to_string(),
                problem
            }
        );
        assert_eq!(error.field(), Some("project"));
        let message = error.to_string();
        assert!(
            message.contains("`project`") && message.contains(words),
            "{message}"
        );
    }
    for (value, unsafe_for) in [
        ("a/b", UnsafeValue::Separator),
        ("a\\b", UnsafeValue::Separator),
        ("a:b", UnsafeValue::Colon),
        ("..", UnsafeValue::DotSegment),
        ("", UnsafeValue::Empty),
        ("a\nb", UnsafeValue::ControlCharacter),
    ] {
        let FillRefusal::Unfillable(error) = to(Some(text(value))) else {
            panic!("{value}");
        };
        assert_eq!(
            error,
            FillError::UnsafeValue {
                token: "frontmatter.project".to_string(),
                value: value.to_string(),
                problem: unsafe_for
            }
        );
        assert_eq!(error.field(), Some("project"));
    }
    let unread = sent("p/**", "p/{{frontmatter.project}}/", "Inbox/a.md", None).unwrap_err();
    assert_eq!(
        unread,
        FillRefusal::Unfillable(FillError::UnusableField {
            name: "project".to_string(),
            problem: FieldProblem::Unread
        })
    );
    // The filters run before the value is judged; the whole path is judged too.
    assert_eq!(
        sent(
            "p/**",
            "p/{{frontmatter.project | slug}}/",
            "Inbox/a.md",
            fields(&[("project", text("a/b: c"))])
        )
        .as_deref(),
        Ok("p/a-b-c/a.md")
    );
    // A field declared `link` gives no value, whatever it holds.
    let declared = VaultSchema::parse(b"version: 1\nfields: {project: {type: link}}\nrules: {r: {allowed_paths: {paths: ['p/**'], route: 'p/{{frontmatter.project}}/'}}}\n").unwrap();
    let filled = declared.rule("r").unwrap().fill_route(
        "a.md",
        &mut || fields(&[("project", text("Rail"))]),
        CaseFold::Exact,
        &mut || panic!("no clock"),
        &mut || panic!("no format"),
        &mut PathBindings::default(),
        &mut RuleWork::default(),
    );
    assert_eq!(
        filled,
        Some(Err(FillRefusal::Unfillable(FillError::UnusableField {
            name: "project".to_string(),
            problem: FieldProblem::DeclaredLink
        })))
    );
    let long = |length: usize| {
        let title = text(&"é".repeat(length));
        let route = "p/{{frontmatter.t}}.md";
        sent("p/**", route, "Inbox/a.md", fields(&[("t", title)]))
    };
    long(126).expect("a name of 255 bytes");
    let refused = long(127).unwrap_err();
    assert!(
        matches!(
            refused,
            FillRefusal::Unfillable(FillError::NameTooLong { .. })
        ) && refused.to_string().contains("255 bytes"),
        "{refused}"
    );
    let stem = sent("p/**", "p/{{stem}}/", "Inbox/a:b.md", fields(&[])).unwrap_err();
    let FillRefusal::Unfillable(error) = stem else {
        panic!("{stem}");
    };
    assert_eq!(error.field(), None);
    assert!(error.to_string().contains("`{{stem}}`"), "{error}");
}

/// **A route gives a note no new file name a wikilink may not reach**, naming
/// the field whose value is at fault; a name the note already has, a folder's,
/// and one a filter mends all fill.
#[test]
fn a_route_gives_no_new_file_name_a_wikilink_may_not_reach() {
    let titled = |route: &str, path: &str, title: &str| {
        sent(
            "p/**",
            route,
            path,
            fields(&[
                ("title", text(title)),
                ("k", text("x ")),
                ("half", text("%")),
            ]),
        )
    };
    let by_title = "p/{{frontmatter.title}}.md";
    for title in [
        "C# notes",
        "p | q",
        "[x]",
        "a]",
        "z^1",
        "50%% off",
        "Rail ",
        " Rail",
        " ",
        "Rail\u{a0}",
        "Rail\u{2028}",
    ] {
        let refusal = titled(by_title, "Inbox/a.md", title).unwrap_err();
        let FillRefusal::Unfillable(error) = &refusal else {
            panic!("{title:?}: {refusal}");
        };
        assert_eq!(error.field(), Some("title"), "{title:?}");
        let message = error.to_string();
        assert!(
            message.contains("`title`") && message.contains("wikilink"),
            "{message}"
        );
        assert_eq!(
            titled("p/{{frontmatter.title}}/", "Inbox/a.md", title).as_deref(),
            Ok(format!("p/{title}/a.md").as_str()),
        );
    }
    for (route, path, title, to) in [
        (
            "p/{{frontmatter.title | slug}}.md",
            "Inbox/a.md",
            "C# notes",
            "p/c-notes.md",
        ),
        (by_title, "Inbox/C# notes.md", "C# notes", "p/C# notes.md"),
        ("p/{{stem}}.md", "Inbox/C# notes.md", "a", "p/C# notes.md"),
        (
            "p/{{frontmatter.title}}/",
            "Inbox/C# notes.md",
            "a",
            "p/a/C# notes.md",
        ),
        (by_title, "Inbox/a.md", "50% off", "p/50% off.md"),
        (
            "p/{{frontmatter.k}}{{frontmatter.title}}.md",
            "Inbox/a.md",
            "b",
            "p/x b.md",
        ),
    ] {
        assert_eq!(titled(route, path, title).as_deref(), Ok(to), "{route}");
    }
    // The value at fault is named, not the first one, even one that breaks the
    // name only beside its neighbour; a fault no field brought names none.
    for (route, path, field) in [
        (
            "p/{{frontmatter.k}}{{frontmatter.title}}.md",
            "Inbox/a.md",
            Some("title"),
        ),
        ("p/%{{frontmatter.half}}.md", "Inbox/a.md", Some("half")),
        (
            "p/{{stem}}-{{frontmatter.k}}y.md",
            "Inbox/C# notes.md",
            None,
        ),
    ] {
        let FillRefusal::Unfillable(error) = titled(route, path, "C#").unwrap_err() else {
            panic!("{route}");
        };
        assert_eq!(error.field(), field, "{route}: {error}");
    }
}

/// **A route reading the note never fills outside its own allowed paths**,
/// though the rule no longer selects the note there; a route of a fixed or
/// captured folder fills as it always has.
#[test]
fn a_filled_route_stays_in_its_own_allowed_paths() {
    let area = |value: &str| {
        sent(
            "projects/**",
            "{{frontmatter.area}}/",
            "Inbox/a.md",
            fields(&[("area", text(value))]),
        )
    };
    assert_eq!(area("projects").as_deref(), Ok("projects/a.md"));
    let outside = area("templates").unwrap_err();
    assert_eq!(
        outside,
        FillRefusal::OutsideAllowedPaths {
            path: "templates/a.md".to_string()
        }
    );
    assert!(
        outside.to_string().contains("`templates/a.md`"),
        "{outside}"
    );
    assert_eq!(
        sent(
            "red/blue/*.md",
            "{{path.area}}/{{path.area}}/",
            "green/a.md",
            None
        )
        .as_deref(),
        Ok("green/green/a.md")
    );
}

/// **What a route may hold is judged at read, and each refusal says what to
/// write.**
#[test]
fn a_route_is_refused_at_read_with_what_to_write() {
    for (route, problem, words) in [
        (
            "p/{{title}}.md",
            RuleProblem::InadmissibleRouteToken {
                token: "title".to_string(),
            },
            "`{{stem}}` is the note's current file name and `{{frontmatter.title}}` is its `title` field",
        ),
        (
            "p/{{var.title}}.md",
            RuleProblem::InadmissibleRouteToken {
                token: "var.title".to_string(),
            },
            "a route admits only `{{now}}`, `{{date}}`, `{{time}}`, `{{path.NAME}}`, `{{frontmatter.NAME}}` and `{{stem}}`",
        ),
        (
            "p/{{stem}}",
            RuleProblem::RouteNamesNoPlace,
            "end it in `/` to name a folder and keep the file name, or in `.md` to name the file",
        ),
        ("p/tasks", RuleProblem::RouteNamesNoPlace, "end it in `/`"),
        (
            "p/.md",
            RuleProblem::RouteFileNameEmpty,
            "nothing before its `.md`",
        ),
        (
            "/p/{{stem}}.md",
            RuleProblem::RoutePath(PathProblem::Absolute),
            "absolute",
        ),
        (
            "p//{{stem}}.md",
            RuleProblem::RoutePath(PathProblem::EmptySegment),
            "empty segment",
        ),
        (
            "p/a*{{stem}}.md",
            RuleProblem::RouteCharacter { character: '*' },
            "`*`",
        ),
        (
            "p/{{time}}-{{stem}}.md",
            RuleProblem::RouteClockWithColon {
                token: "time".to_string(),
            },
            "`{{time|slug}}`",
        ),
        (
            "p/{{frontmatter.}}/",
            RuleProblem::Template(TemplateError::FieldName {
                name: String::new(),
            }),
            "field",
        ),
        (
            "p/{{frontmatter. project}}/",
            RuleProblem::Template(TemplateError::FieldName {
                name: " project".to_string(),
            }),
            "field",
        ),
        (
            "p/{{frontmatter.project|slugify}}/",
            RuleProblem::Template(TemplateError::UnknownFilter {
                token: "frontmatter.project|slugify".to_string(),
                filter: "slugify".to_string(),
            }),
            "`slug`, not `slugify`",
        ),
    ] {
        let (held, message) = refused("**", route);
        assert_eq!(held, problem, "{route}");
        assert!(message.contains(words), "{route}: {message}");
    }
    // The file a route names is judged against the rule's own allowed paths.
    assert_eq!(
        refused("p/*/index.md", "p/{{stem}}/{{stem}}-x.md").0,
        RuleProblem::RouteOutsideAllowedPaths
    );
    routing("p/*/index.md", "p/{{stem}}/index.md").expect("a route its allowed paths admit");
}

/// **Only a route reads the note**: a creation rule, the inbox and a rule
/// default refuse both tokens, saying where they stand.
#[test]
fn no_other_template_reads_a_notes_stem_or_fields() {
    for (schema, node) in [
        (
            "creatable: {n: {target: 'a/TOKEN.md'}}",
            "creatable.n.target",
        ),
        (
            "creatable: {n: {target: 'a/b.md', body: 'TOKEN'}}",
            "creatable.n.body",
        ),
        (
            "creatable: {n: {target: 'a/b.md', frontmatter_defaults: {x: 'TOKEN'}}}",
            "creatable.n.frontmatter_defaults.x",
        ),
        ("inbox: {target: 'a/TOKEN-{{seq}}.md'}", "inbox.target"),
    ] {
        for token in ["stem", "frontmatter.project|slug"] {
            let schema = format!(
                "version: 1\n{}\n",
                schema.replace("TOKEN", &format!("{{{{{token}}}}}"))
            );
            let error = VaultSchema::parse(schema.as_bytes()).expect_err("refused");
            let message = error.to_string();
            let VaultSchemaError::Creation { at, problem } = error else {
                panic!("{message}");
            };
            assert_eq!(at, node);
            assert_eq!(
                problem,
                CreationProblem::ReadsMovedNote {
                    token: token.to_string()
                }
            );
            assert!(message.contains("`allowed_paths.route`"), "{message}");
        }
    }
    for token in ["stem", "frontmatter.project"] {
        let error = VaultSchema::parse(
            format!(
                "version: 1\nrules: {{t: {{required: {{a: {{default: '{{{{{token}}}}}'}}}}}}}}\n"
            )
            .as_bytes(),
        )
        .expect_err("refused");
        assert!(
            matches!(&error, VaultSchemaError::Rule { problem: RuleProblem::InadmissibleToken { token: held }, .. } if held == token),
            "{error}"
        );
    }
}
