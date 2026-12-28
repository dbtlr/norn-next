//! Editing a field, body, or list: byte-preserving splices, comment safety,
//! whole-document span guards, split refusal diagnostics, flow blocks, and
//! list push/pop fidelity.

use norn_text::{
    DiagnosticCode, Document, EditError, LineEnding, Mapping, RewriteSkip, SourceSpan,
    SplitRefusal, Tag, TagRewrite, Value, render_document,
};

fn set(source: &str, field: &str, value: Value) -> Result<String, EditError> {
    Document::parse(source).set_field(field, &value)
}

fn remove(source: &str, field: &str) -> Result<String, EditError> {
    Document::parse(source).remove_field(field)
}

fn string(text: &str) -> Value {
    Value::String(text.into())
}

fn refusal_and_detail(source: &str) -> (SplitRefusal, String) {
    let document = Document::parse(source);
    let cause = match document.remove_field("any") {
        Err(EditError::FrontmatterNotEditable { cause }) => cause,
        other => panic!("{source:?}: expected a refused split, got {other:?}"),
    };
    assert_eq!(document.split_refusal(), Some(&cause));
    let detail = document
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == DiagnosticCode::FrontmatterNotEditable)
        .unwrap_or_else(|| panic!("{source:?}: a note about the refusal"))
        .detail
        .clone()
        .unwrap_or_else(|| panic!("{source:?}: the note carries the cause"));
    (cause, detail)
}

#[test]
fn removing_fields_preserves_comments_blank_lines_and_block_scalar_chomping() {
    let standing = "---\ntitle: hello\n\n# a standing comment\nstatus: draft\n---\nbody\n";
    assert_eq!(
        remove(standing, "title"),
        Ok("---\n\n# a standing comment\nstatus: draft\n---\nbody\n".to_string())
    );
    assert_eq!(
        remove(standing, "status"),
        Ok("---\ntitle: hello\n\n# a standing comment\n---\nbody\n".to_string())
    );
    assert_eq!(
        remove("---\ntitle: hello\n# a trailing note\n---\nbody\n", "title"),
        Ok("---\n# a trailing note\n---\nbody\n".to_string())
    );

    // Folded scalar owns interior blank line; keep-chomping owns trailing blank lines only.
    let folded = "---\ndescription: >\n  line one\n\n  line two\nother: x\n---\n";
    assert_eq!(
        Document::parse(folded)
            .frontmatter()
            .and_then(Value::as_map)
            .and_then(|m| m.get("description"))
            .cloned(),
        Some(string("line one\nline two\n"))
    );
    assert_eq!(
        remove(folded, "description"),
        Ok("---\nother: x\n---\n".to_string())
    );
    assert_eq!(
        remove("---\ntext: |+\n  a\n\nother: x\n---\n", "text"),
        Ok("---\nother: x\n---\n".to_string())
    );
    assert_eq!(
        remove("---\ntext: |+\n  a\n\n\nother: x\n---\n", "text"),
        Ok("---\nother: x\n---\n".to_string())
    );

    // Every chomping indicator owns only what its value carries, never a comment or `+` in comment.
    for (header, expected) in [
        ("|", "---\n\n# note\nother: x\n---\n"),
        ("| # trailing +", "---\n\n# note\nother: x\n---\n"),
        ("|-", "---\n\n# note\nother: x\n---\n"),
        ("|- # trailing +", "---\n\n# note\nother: x\n---\n"),
        ("|+", "---\n# note\nother: x\n---\n"),
        ("|+ # trailing +", "---\n# note\nother: x\n---\n"),
        ("|2+", "---\n# note\nother: x\n---\n"),
        ("|+2 # trailing +", "---\n# note\nother: x\n---\n"),
    ] {
        let source = format!("---\ntext: {header}\n  a\n\n# note\nother: x\n---\n");
        assert_eq!(
            remove(&source, "text").as_deref(),
            Ok(expected),
            "for header {header:?}"
        );
    }

    // Column-0 sequence of mappings and multiline quoted key-like lines remove whole.
    assert_eq!(
        remove(
            "---\nitems:\n- name: one\n- name: two\ntitle: t\n---\n",
            "items"
        ),
        Ok("---\ntitle: t\n---\n".to_string())
    );
    assert_eq!(
        remove(
            "---\nnote: \"first\nkey: not a key\"\ntitle: t\n---\n",
            "note"
        ),
        Ok("---\ntitle: t\n---\n".to_string())
    );
}

#[test]
fn loose_fences_crlf_synthesis_and_bom_preservation_across_edits() {
    let loose = "---   \na: 1\n---\nbody\n";
    let edited_loose = set(loose, "k", string("v")).unwrap();
    assert_eq!(edited_loose, "---   \na: 1\nk: v\n---\nbody\n");
    let reread = Document::parse(&edited_loose);
    assert_eq!(
        reread.frontmatter(),
        Some(&Value::Map(
            [("a", Value::Int(1)), ("k", string("v"))]
                .into_iter()
                .collect()
        ))
    );
    assert_eq!(reread.body(), "body\n");

    // Every synthesis path over a CRLF document stays 100% CRLF.
    let existing = "---\r\ntitle: hello\r\n---\r\nbody\r\n";
    let stub = "---\r\ntags:\r\n---\r\nbody\r\n";
    let bodiless = "# heading\r\ntext\r\n";
    let sections = "---\r\ntitle: t\r\n---\r\n## Alpha\r\n\r\nold\r\n\r\n## Beta\r\n";
    assert_eq!(
        set(existing, "status", string("draft")),
        Ok("---\r\ntitle: hello\r\nstatus: draft\r\n---\r\nbody\r\n".to_string())
    );
    assert_eq!(
        set(
            existing,
            "tags",
            Value::Sequence(vec!["a".into(), "b".into()])
        ),
        Ok("---\r\ntitle: hello\r\ntags:\r\n  - a\r\n  - b\r\n---\r\nbody\r\n".to_string())
    );
    assert_eq!(
        set(stub, "tags", Value::Sequence(vec!["a".into()])),
        Ok("---\r\ntags:\r\n  - a\r\n---\r\nbody\r\n".to_string())
    );
    assert_eq!(
        set(bodiless, "title", string("t")),
        Ok("---\r\ntitle: t\r\n---\r\n# heading\r\ntext\r\n".to_string())
    );
    assert_eq!(
        Document::parse(sections).replace_section("Alpha", "one\ntwo\n\nthree"),
        Ok(
            "---\r\ntitle: t\r\n---\r\n## Alpha\r\n\r\none\r\ntwo\r\n\r\nthree\r\n\r\n## Beta\r\n"
                .to_string()
        )
    );
    let fields: Mapping = [("title", "t")].into_iter().collect();
    assert_eq!(
        render_document(&fields, "body\r\n", LineEnding::Crlf),
        Ok("---\r\ntitle: t\r\n---\r\nbody\r\n".to_string())
    );
    for out in [
        set(existing, "status", string("draft")),
        set(stub, "tags", Value::Sequence(vec!["a".into()])),
        set(bodiless, "title", string("t")),
        Document::parse(sections).replace_section("Alpha", "one\ntwo"),
        remove(existing, "title"),
    ] {
        let out = out.unwrap();
        assert_eq!(out.matches('\n').count(), out.matches("\r\n").count());
    }

    // BOM always stays the document's first bytes across synthesis, set, remove, and replace.
    let synthesized = set("\u{feff}# just a heading\n", "title", string("t")).unwrap();
    assert_eq!(
        synthesized,
        "\u{feff}---\ntitle: t\n---\n# just a heading\n"
    );
    assert!(Document::parse(&synthesized).has_byte_order_mark());
    assert_eq!(synthesized.matches("---").count(), 2);

    let marked = Document::parse("\u{feff}---\ntitle: old\nother: x\n---\n## Alpha\n\nbody\n");
    for edited in [
        marked.set_field("title", &string("new")),
        marked.remove_field("title"),
        marked.replace_section("Alpha", "rewritten"),
    ] {
        let edited = edited.unwrap();
        assert!(edited.starts_with('\u{feff}') && edited.matches('\u{feff}').count() == 1);
        let parsed = Document::parse(&edited);
        assert!(parsed.has_byte_order_mark() && parsed.frontmatter().is_some());
    }
}

#[test]
fn stubbed_empty_and_null_blocks_promote_and_stay_mutable() {
    assert_eq!(
        set("---\nstatus:\n---\n", "status", string("draft")),
        Ok("---\nstatus: draft\n---\n".to_string())
    );
    assert_eq!(
        set("---\nstatus:   \n---\n", "status", string("draft")),
        Ok("---\nstatus: draft\n---\n".to_string())
    );
    assert_eq!(
        set(
            "---\ntags:\n---\n",
            "tags",
            Value::Sequence(vec!["a".into()])
        ),
        Ok("---\ntags:\n  - a\n---\n".to_string())
    );

    for (source, promoted) in [
        ("---\n---\nbody\n", "---\ntitle: t\n---\nbody\n"),
        ("---\n~\n---\nbody\n", "---\ntitle: t\n---\nbody\n"),
        ("---\nnull\n---\nbody\n", "---\ntitle: t\n---\nbody\n"),
        ("---\nNull\n---\nbody\n", "---\ntitle: t\n---\nbody\n"),
        ("---\nNULL\n---\nbody\n", "---\ntitle: t\n---\nbody\n"),
        (
            "---\r\n~\r\n---\r\nbody\r\n",
            "---\r\ntitle: t\r\n---\r\nbody\r\n",
        ),
        (
            "---\n# kept\n~\n\n---\nbody\n",
            "---\n# kept\ntitle: t\n\n---\nbody\n",
        ),
    ] {
        assert_eq!(
            set(source, "title", string("t")),
            Ok(promoted.to_string()),
            "{source:?}"
        );
        assert_eq!(
            Document::parse(promoted).frontmatter(),
            Some(&Value::Map([("title", "t")].into_iter().collect()))
        );
    }

    assert_eq!(
        Document::parse("---\n~\n---\n").push_to_list("tags", &string("a")),
        Ok("---\ntags:\n  - a\n---\n".to_string())
    );
    assert_eq!(
        set("---\n~ # empty for now\n---\n", "title", string("t")),
        Err(EditError::CommentWouldBeLost {
            field: "title".to_string()
        })
    );

    let emptied = remove("---\ntitle: t\n---\nbody\n", "title").unwrap();
    assert_eq!(emptied, "---\n---\nbody\n");
    assert_eq!(
        Document::parse(&emptied).set_field("title", &string("again")),
        Ok("---\ntitle: again\n---\nbody\n".to_string())
    );
}

#[test]
fn whole_document_span_guard_refuses_ambiguous_or_unclean_blocks() {
    let source = "---\n\"\\x61\": 1\nx61: 2\ntitle: fine\n---\n";
    let document = Document::parse(source);
    let map = document.frontmatter().and_then(Value::as_map).unwrap();
    assert_eq!(map.keys().collect::<Vec<_>>(), ["a", "x61", "title"]);
    assert!(document.fields().is_empty());
    assert!(document.field("title").is_none());
    assert!(
        document
            .diagnostics()
            .iter()
            .any(|d| d.code == DiagnosticCode::FrontmatterNotEditable)
    );

    let unlocated = SplitRefusal::KeyNotLocated {
        key: "a".to_string(),
        candidates: 0,
    };
    for field in ["a", "x61", "title", "brand new"] {
        assert_eq!(
            document.set_field(field, &Value::Int(9)),
            Err(EditError::FrontmatterNotEditable {
                cause: unlocated.clone()
            })
        );
        assert_eq!(
            document.remove_field(field),
            Err(EditError::FrontmatterNotEditable {
                cause: unlocated.clone()
            })
        );
    }

    // Empty flow mapping vs unclean strip vs empty null block refuse/succeed distinctly.
    assert_eq!(
        set("---\n{}\n---\nbody\n", "title", string("t")),
        Err(EditError::PostImageMismatch {
            field: "title".to_string()
        })
    );
    assert_eq!(
        set("---\n1: x\n---\nbody\n", "title", string("t")),
        Err(EditError::FrontmatterNotEditable {
            cause: SplitRefusal::UncleanStrip { dropped_entries: 1 }
        })
    );
    assert_eq!(
        set("---\n---\nbody\n", "title", string("t")),
        Ok("---\ntitle: t\n---\nbody\n".to_string())
    );
}

#[test]
fn no_accepted_edit_over_hostile_documents_loses_a_field() {
    let corpus = [
        "---\n\"\\x61\": 1\nx61: 2\n---\n",
        "---\nitems:\n- name: one\n- name: two\ntitle: t\n---\n",
        "---\nnote: \"first\nkey: not a key\"\ntitle: t\n---\n",
        "---\nflow: [\"a,b\", \"c]d\"]\ntitle: t\n---\n",
        "---\nflow: [\n  \"a: b\",\n  \"c\"\n]\ntitle: t\n---\n",
        "---\nanchored: &base\n  k: 1\ntitle: t\n---\n",
        "---\naliased: *missing\n---\n",
        "---\nfolded: >-\n  one\n\n  two\ntitle: t\n---\n",
        "---\nliteral: |\n  key: not a key\ntitle: t\n---\n",
        "---\n<<: {a: 1}\ntitle: t\n---\n",
        "---\n? title\n: My Note\nk: 1\n---\n",
        "---\nbase: &b {title: x}\n? <<\n: *b\ntitle: t\n---\n",
        "---\nempty:\ntitle: t\n---\n",
        "---\ntime: 12:30\ntitle: t\n---\n",
        "---\ntrailing: hello   # note\ntitle: t\n---\n",
    ];
    for source in corpus {
        let document = Document::parse(source);
        let Some(map) = document.frontmatter().and_then(Value::as_map) else {
            continue;
        };
        for name in map.keys() {
            let before = map.clone();
            if let Ok(edited) = document.set_field(name, &string("sentinel")) {
                let reread = Document::parse(&edited);
                let after = reread
                    .frontmatter()
                    .and_then(Value::as_map)
                    .unwrap_or_else(|| panic!("{source:?}: setting {name:?} broke the block"));
                let mut expected = before.clone();
                expected.insert(name, string("sentinel"));
                assert_eq!(after, &expected, "{source:?}: setting {name:?}");
            }
            if let Ok(edited) = document.remove_field(name) {
                let mut expected = before.clone();
                expected.remove(name);
                let after = match Document::parse(&edited).frontmatter() {
                    Some(Value::Map(map)) => map.clone(),
                    Some(Value::Null) => Mapping::new(),
                    other => panic!("{source:?}: removing {name:?} produced {other:?}"),
                };
                assert_eq!(after, expected, "{source:?}: removing {name:?}");
            }
        }
    }
}

#[test]
fn split_refusal_causes_details_and_gate_priority() {
    let (c1, d1) = refusal_and_detail("---\n1: x\ntitle: t\n---\nbody\n");
    assert_eq!(c1, SplitRefusal::UncleanStrip { dropped_entries: 1 });
    assert_eq!(d1, "the value model dropped an entry the parser read");

    let (c2, d2) = refusal_and_detail("---\n1: x\n2: y\ntitle: t\n---\nbody\n");
    assert_eq!(c2, SplitRefusal::UncleanStrip { dropped_entries: 2 });
    assert_eq!(d2, "the value model dropped 2 entries the parser read");

    let nested_drop = "---\ntitle: t\nlist:\n  - 1: x\n---\nbody\n";
    let (cn, dn) = refusal_and_detail(nested_drop);
    assert_eq!(cn, SplitRefusal::UncleanStrip { dropped_entries: 1 });
    assert_eq!(dn, "the value model dropped an entry the parser read");
    let placed = Document::parse(nested_drop)
        .diagnostics()
        .iter()
        .find(|d| d.code == DiagnosticCode::FrontmatterNonStringKey)
        .and_then(|d| d.detail.clone());
    assert_eq!(placed.as_deref(), Some("at `list[0]`"));

    let (k0, dk0) = refusal_and_detail("---\n\"\\x61\": 1\nx61: 2\n---\nbody\n");
    assert_eq!(
        k0,
        SplitRefusal::KeyNotLocated {
            key: "a".into(),
            candidates: 0
        }
    );
    assert_eq!(dk0, "the parsed key \"a\" is on no candidate key line");

    let (k2, dk2) =
        refusal_and_detail("---\nq: 'a\nb'' c\nother: inside\nz'\nother: 2\n---\nbody\n");
    assert_eq!(
        k2,
        SplitRefusal::KeyNotLocated {
            key: "other".into(),
            candidates: 2
        }
    );
    assert_eq!(
        dk2,
        "the parsed key \"other\" is on 2 candidate key lines and belongs to one"
    );

    let explicit_src = "---\nk: 1\n? title\n: My Note\n---\nbody\n";
    let (ex, dex) = refusal_and_detail(explicit_src);
    assert_eq!(
        ex,
        SplitRefusal::ExplicitKeyIndicator {
            at: SourceSpan {
                line: 3,
                column: 1,
                byte_offset: explicit_src.find("? title").unwrap(),
            }
        }
    );
    assert_eq!(
        dex,
        "the scan reads line 3 as a top-level explicit-key `?` indicator"
    );

    let two_ex = "---\n? one\n: 1\n? two\n: 2\n---\nbody\n";
    assert_eq!(
        refusal_and_detail(two_ex).0,
        SplitRefusal::ExplicitKeyIndicator {
            at: SourceSpan {
                line: 2,
                column: 1,
                byte_offset: two_ex.find("? one").unwrap(),
            }
        }
    );

    // Three causes have three distinct problem messages; UncleanStrip takes priority over ExplicitKeyIndicator.
    let problems: std::collections::HashSet<_> =
        [c1, k0, ex].iter().map(SplitRefusal::problem).collect();
    assert_eq!(problems.len(), 3);

    let (both_cause, both_detail) = refusal_and_detail("---\n1: x\n? k\n: 1\n---\nbody\n");
    assert_eq!(
        both_cause,
        SplitRefusal::UncleanStrip { dropped_entries: 1 }
    );
    assert_eq!(
        both_detail,
        "the value model dropped an entry the parser read"
    );
    assert_eq!(
        refusal_and_detail("---\n? k\n: 1\n---\nbody\n").0,
        SplitRefusal::ExplicitKeyIndicator {
            at: SourceSpan {
                line: 2,
                column: 1,
                byte_offset: 4,
            }
        }
    );
}

#[test]
fn non_span_values_and_merge_editability_boundaries() {
    for source in [
        "---\nk: |\n  literal\nother: x\n---\n",
        "---\nk: >\n  folded\nother: x\n---\n",
        "---\nk: &anchor value\nother: x\n---\n",
        "---\nk: !tagged value\nother: x\n---\n",
        "---\nk: ---\nother: x\n---\n",
    ] {
        assert_eq!(
            set(source, "k", string("new")),
            Err(EditError::FieldNotEditable { field: "k".into() }),
            "{source:?}"
        );
        assert_eq!(
            remove(source, "k"),
            Ok("---\nother: x\n---\n".to_string()),
            "{source:?}"
        );
    }

    // Merge introducing a new key refuses edits while keeping value model; merge with no new key edits normally.
    let introducing = Document::parse("---\n<<: {a: 1}\ntitle: t\n---\nbody\n");
    assert!(introducing.fields().is_empty());
    for field in ["a", "title", "<<"] {
        assert!(introducing.set_field(field, &string("x")).is_err());
        assert!(introducing.remove_field(field).is_err());
    }
    assert_eq!(
        introducing.frontmatter(),
        Some(&Value::Map(
            [("title", string("t")), ("a", Value::Int(1))]
                .into_iter()
                .collect()
        ))
    );

    let no_new_key = "---\nbase: &b {title: x}\ntitle: t\n<<: *b\n---\nbody\n";
    assert_eq!(
        set(no_new_key, "title", string("new")),
        Ok("---\nbase: &b {title: x}\ntitle: new\n<<: *b\n---\nbody\n".to_string())
    );
    assert!(
        !Document::parse(no_new_key)
            .fields()
            .iter()
            .any(|f| f.name == "<<")
    );

    let append_merge = "---\nb: &m {x: 1}\n<<: *m\nx: 2\np: 3\nq: 4\nr: 5\n---\nbody\n";
    assert_eq!(
        set(append_merge, "zz", Value::Int(7)),
        Ok("---\nb: &m {x: 1}\n<<: *m\nx: 2\np: 3\nq: 4\nr: 5\nzz: 7\n---\nbody\n".to_string())
    );
}

#[test]
fn explicit_keys_and_explicit_merge_directives_refuse_edits_while_preserving_reads() {
    for (source, keys) in [
        (
            "---\n? title\n: My Note\nk: 1\n---\nbody\n",
            &["title", "k"],
        ),
        (
            "---\nk: 1\n? title\n: My Note\n---\nbody\n",
            &["k", "title"],
        ),
        (
            "---\n? title\n: |\n  one\n  two\nk: 1\n---\nbody\n",
            &["title", "k"],
        ),
        (
            "---\n? title\n: My Note\n? other\n: o\nk: 1\n---\nbody\n",
            &["title", "other"],
        ),
        ("---\n? title\nk: 1\n---\nbody\n", &["title", "k"]),
    ] {
        let doc = Document::parse(source);
        assert!(doc.fields().is_empty(), "{source:?}");
        for field in ["title", "k", "other", "absent"] {
            assert!(matches!(
                doc.set_field(field, &string("x")),
                Err(EditError::FrontmatterNotEditable {
                    cause: SplitRefusal::ExplicitKeyIndicator { .. }
                })
            ));
            assert!(matches!(
                doc.remove_field(field),
                Err(EditError::FrontmatterNotEditable {
                    cause: SplitRefusal::ExplicitKeyIndicator { .. }
                })
            ));
        }
        let map = doc.frontmatter().and_then(Value::as_map).unwrap();
        assert!(keys.iter().all(|k| map.contains_key(k)));
    }

    // Whole-block render from the value model still works.
    let doc = Document::parse("---\n? title\n: My Note\nk: 1\n---\nbody\n");
    assert_eq!(
        render_document(
            doc.frontmatter().and_then(Value::as_map).unwrap(),
            doc.body(),
            doc.line_ending()
        ),
        Ok("---\ntitle: My Note\nk: 1\n---\nbody\n".to_string())
    );

    // Explicit merge directive refuses edits at the indicator line.
    let exp_merge = "---\nbase: &b {title: x}\n? <<\n: *b\ntitle: t\n---\nbody\n";
    let em_doc = Document::parse(exp_merge);
    let indicator = EditError::FrontmatterNotEditable {
        cause: SplitRefusal::ExplicitKeyIndicator {
            at: SourceSpan::at(exp_merge, exp_merge.find("? <<").unwrap()),
        },
    };
    assert_eq!(em_doc.remove_field("base"), Err(indicator.clone()));
    assert_eq!(em_doc.set_field("title", &string("new")), Err(indicator));

    // Non-indicator `?` forms keep the block editable.
    for (source, edited) in [
        (
            "---\n?title: v\nk: 1\n---\nbody\n",
            "---\n?title: v\n---\nbody\n",
        ),
        (
            "---\n\"? title\": v\nk: 1\n---\nbody\n",
            "---\n\"? title\": v\n---\nbody\n",
        ),
        (
            "---\nq: \"one\n? two\n: three\"\nk: 1\n---\nbody\n",
            "---\nq: \"one\n? two\n: three\"\n---\nbody\n",
        ),
        (
            "---\nmeta:\n  ? a\n  : 1\nk: 1\n---\nbody\n",
            "---\nmeta:\n  ? a\n  : 1\n---\nbody\n",
        ),
        (
            "---\nnotes: |\n  ? a\n  : 1\nk: 1\n---\nbody\n",
            "---\nnotes: |\n  ? a\n  : 1\n---\nbody\n",
        ),
    ] {
        assert_eq!(remove(source, "k"), Ok(edited.to_string()), "{source:?}");
    }
}

#[test]
fn refused_block_reads_unplaced_tags_and_wikilinks_and_refuses_tag_rewrites_on_held_tags() {
    let source = "---\nbase: &b {title: x}\n? <<\n: *b\ntitle: t\ntags: [alpha]\n\
                  link: \"[[Note]]\"\n---\n#alpha #omega\n";
    let document = Document::parse(source);
    assert!(document.field_texts().is_empty());
    assert_eq!(
        document.frontmatter_tags(),
        [Tag {
            name: "alpha".into(),
            span: None
        }]
    );
    let links = document.frontmatter_wikilinks();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].target, "Note");
    assert!(links[0].span.is_none());

    // Tag rewrite on held frontmatter tag refuses; unrelated body tag rewrites cleanly.
    assert_eq!(
        document.rewrite_tags(&[TagRewrite::new("alpha", "beta")], str::to_lowercase),
        Err(RewriteSkip::WouldCorruptFrontmatter)
    );
    let ok = document
        .rewrite_tags(&[TagRewrite::new("omega", "sigma")], str::to_lowercase)
        .unwrap();
    assert_eq!(ok.rewritten, [Ok(1)]);
    assert_eq!(ok.text, source.replace("#omega", "#sigma"));

    // Refused block's tags follow the exact tags-field grammar, unplaced.
    let names = |tags: &str| {
        let src =
            format!("---\nbase: &b {{title: x}}\n? <<\n: *b\nother: [zeta]\n{tags}\n---\nbody\n");
        let doc = Document::parse(&src);
        assert!(doc.split_refusal().is_some());
        doc.frontmatter_tags()
            .into_iter()
            .map(|t| (t.name, t.span))
            .collect::<Vec<_>>()
    };
    let unplaced = |xs: &[&str]| -> Vec<(String, Option<SourceSpan>)> {
        xs.iter().map(|s| ((*s).to_string(), None)).collect()
    };
    assert_eq!(names("tags: alpha"), unplaced(&["alpha"]));
    assert_eq!(names("tags: '#alpha'"), unplaced(&["alpha"]));
    assert_eq!(
        names("tags:\n  - alpha\n  - '#beta'\n  - area/gamma"),
        unplaced(&["alpha", "beta", "area/gamma"])
    );
    assert_eq!(names("tags: [alpha, beta]"), unplaced(&["alpha", "beta"]));
    assert_eq!(names("tags: [alpha, 'not a tag']"), unplaced(&["alpha"]));
    assert_eq!(
        names("tags: [alpha, {k: beta}, [gamma], 3]"),
        unplaced(&["alpha"])
    );
    assert!(names("tags: {k: beta}").is_empty());
    assert!(names("tags: 3").is_empty());
    assert!(names("topics: [alpha]").is_empty());
}

#[test]
fn interior_quotes_reexposing_indicators_or_keys_are_caught_safely() {
    for source in [
        "---\nq: 'a\nb'' c\n? d\ne'\nk: 1\n---\nbody\n",
        "---\nq: \"a\n\\\"x\n? d\ne\"\nk: 1\n---\nbody\n",
    ] {
        let doc = Document::parse(source);
        assert!(doc.fields().is_empty());
        assert_eq!(
            doc.remove_field("k"),
            Err(EditError::FrontmatterNotEditable {
                cause: SplitRefusal::ExplicitKeyIndicator {
                    at: SourceSpan {
                        line: 4,
                        column: 1,
                        byte_offset: source.find("? d").unwrap(),
                    }
                }
            })
        );
        assert_eq!(
            doc.split_refusal().map(SplitRefusal::problem).as_deref(),
            Some("the scan reads line 4 as a top-level explicit-key `?` indicator")
        );
    }

    // Re-exposed colliding key refuses at split; re-exposed merge-supplied key refuses at post-image.
    let colliding = Document::parse("---\nq: 'a\nb'' c\nother: inside\nz'\nother: 2\n---\nbody\n");
    assert_eq!(
        colliding.remove_field("other"),
        Err(EditError::FrontmatterNotEditable {
            cause: SplitRefusal::KeyNotLocated {
                key: "other".into(),
                candidates: 2
            }
        })
    );

    let merged = Document::parse(
        "---\nbase: &b {title: real}\n<<: *b\nq: 'a\nb'' c\ntitle: inside\nz'\n---\nbody\n",
    );
    for field in ["base", "q", "title"] {
        assert_eq!(
            merged.remove_field(field),
            Err(EditError::PostImageMismatch {
                field: field.into()
            })
        );
        let expected = if field == "base" {
            EditError::PostImageMismatch {
                field: field.into(),
            }
        } else {
            EditError::FieldNotEditable {
                field: field.into(),
            }
        };
        assert_eq!(merged.set_field(field, &Value::Int(1)), Err(expected));
    }
}

#[test]
fn flow_written_blocks_refuse_unsafe_edits_and_multiline_braced_flows_edit_safely() {
    for source in [
        "---\n{k: 1, title: t}\n---\nbody\n",
        "---\n{k: 1,\n title: t}\n---\nbody\n",
        "---\n{k: 1}\n---\nbody\n",
        "---\n{\nk: 1}\n---\nbody\n",
        "---\n{}\n---\nbody\n",
    ] {
        let doc = Document::parse(source);
        for field in ["k", "title", "appended"] {
            assert!(doc.set_field(field, &Value::Int(2)).is_err(), "{source:?}");
            assert!(doc.remove_field(field).is_err(), "{source:?}");
        }
        assert!(doc.frontmatter().and_then(Value::as_map).is_some());
    }
    assert_eq!(
        remove("---\n{k: 1}\ntitle: t\n---\nbody\n", "k"),
        Err(EditError::FrontmatterUnreadable)
    );

    // Braces on their own lines allow safe removes and quoted single-line sets while refusing corruption.
    assert_eq!(
        remove("---\n{\nk: 1,\ntitle: t}\n---\nbody\n", "k"),
        Ok("---\n{\ntitle: t}\n---\nbody\n".to_string())
    );
    assert_eq!(
        remove("---\n{\na: 1,\nb: 2,\nc: 3}\n---\n", "b"),
        Ok("---\n{\na: 1,\nc: 3}\n---\n".to_string())
    );
    assert_eq!(
        remove("---\n{\na: {\nb: 1},\nc: 2}\n---\n", "a"),
        Ok("---\n{\nc: 2}\n---\n".to_string())
    );
    assert_eq!(
        remove("---\n{\nk: 1,\ntitle: t}\n---\nbody\n", "title"),
        Err(EditError::PostImageMismatch {
            field: "title".into()
        })
    );
    assert_eq!(
        set("---\n{\nk: 1,\ntitle: t}\n---\nbody\n", "k", Value::Int(2)),
        Err(EditError::FieldNotEditable { field: "k".into() })
    );
    assert_eq!(
        set(
            "---\n{\nk: 1,\ntitle: t}\n---\nbody\n",
            "appended",
            Value::Int(2)
        ),
        Err(EditError::PostImageMismatch {
            field: "appended".into()
        })
    );
    assert_eq!(
        set("---\n{\na: \"x}y\",\nb: 2}\n---\n", "a", string("NEW")),
        Ok("---\n{\na: \"NEW\",\nb: 2}\n---\n".to_string())
    );
    assert_eq!(
        remove("---\n{\na: \"x}y\",\nb: 2}\n---\n", "a"),
        Ok("---\n{\nb: 2}\n---\n".to_string())
    );
}

#[test]
fn unreadable_non_mapping_oversized_and_bound_crossing_edit_refusals() {
    for source in [
        "---\ntitle: : :\n---\nbody\n",
        "---\ntitle: hello\nno closing fence\n",
        "---\na: 1\na: 2\n---\n",
        "---\ntags:\n\t- a\n\t- b\ntitle: t\n---\nbody\n",
    ] {
        assert_eq!(
            set(source, "title", string("x")),
            Err(EditError::FrontmatterUnreadable),
            "{source:?}"
        );
        assert_eq!(
            remove(source, "title"),
            Err(EditError::FrontmatterUnreadable),
            "{source:?}"
        );
    }

    assert_eq!(
        set("---\n- one\n- two\n---\n", "title", string("x")),
        Err(EditError::FrontmatterNotAMapping { kind: "sequence" })
    );
    assert_eq!(
        remove("---\ntitle: t\n---\n", "missing"),
        Err(EditError::FieldAbsent {
            field: "missing".into()
        })
    );

    // Oversized block refuses edits rather than synthesizing a second block.
    let bound = norn_text::FRONTMATTER_MAX_BYTES;
    let over_src = format!("---\na: {}\n---\nbody\n", "x".repeat(bound));
    assert_eq!(
        set(&over_src, "title", string("x")),
        Err(EditError::FrontmatterUnreadable)
    );
    assert_eq!(
        remove(&over_src, "a"),
        Err(EditError::FrontmatterUnreadable)
    );

    // Growing past the bound names the bound; same-size edit and shrinking remove still succeed.
    let mut block = String::new();
    let mut index = 0;
    while block.len() + 17 <= bound {
        block.push_str(&format!("k{index:012}: 1\n"));
        index += 1;
    }
    let padding = bound - block.len();
    block.push('#');
    block.push_str(&"p".repeat(padding - 2));
    block.push('\n');
    let at_bound = format!("---\n{block}---\nbody\n");
    assert_eq!(block.len(), bound);
    let entry = "newfield: v\n";
    let err = set(&at_bound, "newfield", string("v")).unwrap_err();
    assert_eq!(
        err,
        EditError::FrontmatterPastBound {
            bytes: bound + entry.len(),
            bound,
        }
    );
    assert!(err.to_string().contains(&bound.to_string()));
    assert!(set(&at_bound, "k000000000000", Value::Int(2)).is_ok());
    let shortened = remove(&at_bound, "k000000000000").unwrap();
    assert!(Document::parse(&shortened).frontmatter().is_some());
}

#[test]
fn type_changing_sets_comment_guards_anchor_removal_and_sequence_spelling() {
    // Stub with comment accepts scalar splice, refuses sequence rewrite.
    let commented_stub = "---\ntags: # what goes here\nother: x\n---\n";
    assert_eq!(
        set(commented_stub, "tags", string("draft")),
        Ok("---\ntags: draft # what goes here\nother: x\n---\n".to_string())
    );
    assert_eq!(
        set(commented_stub, "tags", Value::Sequence(vec!["a".into()])),
        Err(EditError::CommentWouldBeLost {
            field: "tags".into()
        })
    );

    // Removing anchor definition referenced by alias refuses; removing alias succeeds.
    let anchored = "---\na: &x 1\nb: *x\n---\nbody\n";
    assert_eq!(
        remove(anchored, "a"),
        Err(EditError::PostImageMismatch { field: "a".into() })
    );
    assert_eq!(
        remove(anchored, "b"),
        Ok("---\na: &x 1\n---\nbody\n".to_string())
    );

    // Type-changing sets between scalar and list.
    assert_eq!(
        set(
            "---\ntitle: 'hello'\nafter: x # kept\n---\n",
            "title",
            Value::Sequence(vec!["a".into()])
        ),
        Ok("---\ntitle:\n  - a\nafter: x # kept\n---\n".to_string())
    );
    assert_eq!(
        set(
            "---\ntitle: hello\n---\n",
            "title",
            Value::Sequence(vec![Value::Sequence(vec!["a".into()])])
        ),
        Ok("---\ntitle:\n  - - a\n---\n".to_string())
    );
    assert_eq!(
        set("---\ntags: [a, b]\nafter: x\n---\n", "tags", string("one")),
        Ok("---\ntags: one\nafter: x\n---\n".to_string())
    );
    assert_eq!(
        set("---\ntags:\n  - a\nafter: x\n---\n", "tags", Value::Int(3)),
        Ok("---\ntags: 3\nafter: x\n---\n".to_string())
    );

    // Commented entries refuse type-changing sets.
    for (source, field, value) in [
        (
            "---\ntitle: hello # note\n---\n",
            "title",
            Value::Sequence(vec!["a".into()]),
        ),
        ("---\ntags: [a] # note\n---\n", "tags", string("one")),
        ("---\ntags:\n  # why\n  - a\n---\n", "tags", string("one")),
        (
            "---\nx: # c\n---\n",
            "x",
            Value::Sequence(vec![string("v")]),
        ),
        (
            "---\nx: null # c\n---\n",
            "x",
            Value::Sequence(vec![string("v")]),
        ),
        (
            "---\nx: ~ # c\n---\n",
            "x",
            Value::Sequence(vec![string("v")]),
        ),
    ] {
        assert_eq!(
            set(source, field, value),
            Err(EditError::CommentWouldBeLost {
                field: field.into()
            }),
            "{source:?}"
        );
    }

    // Order, sequence spelling, empty sequence, and comment boundary rules.
    assert_eq!(
        set("---\nzebra: 1\nalpha: 2\n---\n", "middle", Value::Int(3)),
        Ok("---\nzebra: 1\nalpha: 2\nmiddle: 3\n---\n".to_string())
    );
    assert_eq!(
        set(
            "---\ntags: [a, b]\n---\n",
            "tags",
            Value::Sequence(vec!["x".into(), "y".into()])
        ),
        Ok("---\ntags: [x, y]\n---\n".to_string())
    );
    assert_eq!(
        set(
            "---\ntags:\n  - a\n  - b\n---\n",
            "tags",
            Value::Sequence(vec!["x".into()])
        ),
        Ok("---\ntags:\n  - x\n---\n".to_string())
    );
    let empty_seq = set("---\ntags:\n  - a\n---\n", "tags", Value::Sequence(vec![])).unwrap();
    assert_eq!(empty_seq, "---\ntags: []\n---\n");
    assert_eq!(
        Document::parse(&empty_seq)
            .frontmatter()
            .and_then(Value::as_map)
            .and_then(|m| m.get("tags")),
        Some(&Value::Sequence(vec![]))
    );
    assert_eq!(
        set("---\ntitle: hello # note\n---\n", "title", string("new")),
        Ok("---\ntitle: new # note\n---\n".to_string())
    );
    assert_eq!(
        set(
            "---\ntags: [a] # note\nother: x\n---\n",
            "tags",
            Value::Sequence(vec!["z".into()])
        ),
        Ok("---\ntags: [z] # note\nother: x\n---\n".to_string())
    );
    assert_eq!(
        set(
            "---\ntags: [a]\n# a standing note\nother: x\n---\n",
            "tags",
            Value::Sequence(vec!["z".into()])
        ),
        Ok("---\ntags: [z]\n# a standing note\nother: x\n---\n".to_string())
    );
}

#[test]
fn byte_fidelity_invariant_across_lf_crlf_cr_bom_and_comments() {
    let corpus = [
        "---\ntitle: hello\nstatus: draft\n\n# note\ncount: 3\n---\nbody\n",
        "---\nquoted: \"a b\"\nsingle: 'c d'\n---\n",
        "---\ntitle: hello   # note\nother: x\n---\n",
        "\u{feff}---\ntitle: hello\nother: x\n---\nbody\n",
        "---\r\ntitle: hello\r\nother: x\r\n---\r\nbody\r\n",
        "---\rtitle: hello\rother: x\r---\rbody\r",
    ];
    for source in corpus {
        let document = Document::parse(source);
        assert!(!document.fields().is_empty(), "{source:?}");
        for field in document.fields() {
            if let Some(range) = &field.value_range {
                let edited = document
                    .set_field(&field.name, &string("sentinel"))
                    .unwrap();
                assert_eq!(&edited[..range.start], &source[..range.start]);
                assert_eq!(
                    &edited[edited.len() - (source.len() - range.end)..],
                    &source[range.end..]
                );
            }
            let line = field.line_range.clone();
            let removed = document.remove_field(&field.name).unwrap();
            assert_eq!(
                removed,
                format!("{}{}", &source[..line.start], &source[line.end..])
            );
        }
    }
}

#[test]
fn body_replace_preserves_frontmatter_bom_terminators_and_refuses_block_forging() {
    let block = "---\r\n# kept\r\ntitle: 'Quoted'\r\n\r\ntags: [a, b]\r\n---\r\n";
    let source = format!("{block}## Old\r\n\r\nold body\r\n");
    assert_eq!(
        Document::parse(&source).replace_body("# New\n\nnew body"),
        Ok(format!("{block}# New\r\n\r\nnew body\r\n"))
    );
    assert_eq!(
        Document::parse("old\n\nlines\n").replace_body("new"),
        Ok("new\n".to_string())
    );
    assert_eq!(
        Document::parse("\u{feff}old\n").replace_body("new"),
        Ok("\u{feff}new\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntitle: t\n---\nold\n").replace_body(""),
        Ok("---\ntitle: t\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\nt: 1\n---").replace_body("new"),
        Ok("---\nt: 1\n---\nnew\n".to_string())
    );
    assert_eq!(
        Document::parse("---\r\nt: 1\r\n---").replace_body("new"),
        Ok("---\r\nt: 1\r\n---\r\nnew\r\n".to_string())
    );

    assert_eq!(
        Document::parse("---\ntitle: t\nno close\n").replace_body("new"),
        Err(EditError::FrontmatterUnreadable)
    );
    for forged in [
        "---\ntitle: forged\n---\nbody",
        "---\n\nx",
        "---\nt: 2\n\n# H",
        "---",
    ] {
        assert_eq!(
            Document::parse("old\n").replace_body(forged),
            Err(EditError::BodyPostImageMismatch),
            "{forged:?}"
        );
    }
}

#[test]
fn list_push_splices_block_and_flow_lists_preserving_comments_indent_and_terminators() {
    assert_eq!(
        Document::parse("---\ntags:\n  - a\n  - b\n---\nbody\n").push_to_list("tags", &string("a")),
        Ok("---\ntags:\n  - a\n  - b\n  - a\n---\nbody\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags: [a, b]\n---\n").push_to_list("tags", &string("c")),
        Ok("---\ntags: [a, b, c]\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags:\n  - a # c1\n  # standalone\n  - b\n# after\n---\n")
            .push_to_list("tags", &string("c")),
        Ok("---\ntags:\n  - a # c1\n  # standalone\n  - b\n  - c\n# after\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\n\"yes\": # the list\n  - 'a'\n  - \"b\"\n---\n")
            .push_to_list("yes", &string("c")),
        Ok("---\n\"yes\": # the list\n  - 'a'\n  - \"b\"\n  - c\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags:\n  # why\n  - a\n  - \"two\n    lines\"\n---\n")
            .push_to_list("tags", &string("c")),
        Ok("---\ntags:\n  # why\n  - a\n  - \"two\n    lines\"\n  - c\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags:\n- a\n---\n").push_to_list("tags", &string("b")),
        Ok("---\ntags:\n- a\n- b\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\r\ntags:\r\n    - a\r\n---\r\n").push_to_list("tags", &string("b")),
        Ok("---\r\ntags:\r\n    - a\r\n    - b\r\n---\r\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags: ['a #b']\n---\n").push_to_list("tags", &string("c")),
        Ok("---\ntags: ['a #b', c]\n---\n".to_string())
    );
}

#[test]
fn list_push_on_absent_null_aliased_and_refused_fields() {
    assert_eq!(
        Document::parse("---\ntitle: t\n---\n").push_to_list("tags", &string("a")),
        Ok("---\ntitle: t\ntags:\n  - a\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags:\ntitle: t\n---\n").push_to_list("tags", &string("a")),
        Ok("---\ntags:\n  - a\ntitle: t\n---\n".to_string())
    );
    for null in ["null", "~", "Null", "NULL"] {
        assert_eq!(
            Document::parse(&format!("---\ntags: {null}\ntitle: t\n---\n"))
                .push_to_list("tags", &string("a")),
            Ok("---\ntags:\n  - a\ntitle: t\n---\n".to_string()),
            "{null:?}"
        );
    }

    // An aliased block list is pushed onto only when uncommented.
    assert_eq!(
        Document::parse("---\ntags:\n  - &x a\n  - *x\n---\n").push_to_list("tags", &string("c")),
        Ok("---\ntags:\n  - &x a\n  - *x\n  - c\n---\n".to_string())
    );
    for commented in [
        "---\ntags: [a] # keep\n---\n",
        "---\ntags: [a,\n  # inside\n  b]\n---\n",
        "---\ntags: null # later\n---\n",
        "---\ntags: # later\n---\n",
        "---\ntags:\n  # why\n  - &x a\n  - *x\n---\n",
    ] {
        assert_eq!(
            Document::parse(commented).push_to_list("tags", &string("c")),
            Err(EditError::CommentWouldBeLost {
                field: "tags".into()
            }),
            "{commented:?}"
        );
    }

    let typed = "---\ntitle: t\nmeta:\n  k: v\n---\n";
    for (field, kind) in [("title", "string"), ("meta", "map")] {
        assert_eq!(
            Document::parse(typed).push_to_list(field, &string("a")),
            Err(EditError::FieldNotAList {
                field: field.into(),
                kind
            })
        );
    }
}

#[test]
fn list_pop_removes_matches_preserves_comments_empties_to_flow_and_refuses_invalid() {
    assert_eq!(
        Document::parse("---\ntags:\n  - a\n  - b\n  - a\n---\n")
            .pop_from_list("tags", &string("a")),
        Ok("---\ntags:\n  - b\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags: [a]\n---\n").pop_from_list("tags", &string("a")),
        Ok("---\ntags: []\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\n\"yes\":\n- a\n# one\n- 'b'\n  # two\n- a\n- \"c\" # c\n---\n")
            .pop_from_list("yes", &string("a")),
        Ok("---\n\"yes\":\n# one\n- 'b'\n  # two\n- \"c\" # c\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags: # my tags\n  - a\n  # kept\n  - a\ntitle: t\n---\n")
            .pop_from_list("tags", &string("a")),
        Ok("---\ntags: [] # my tags\n  # kept\ntitle: t\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags:\n  - a\n---\n").pop_from_list("tags", &string("a")),
        Ok("---\ntags: []\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags:\n  - a # why\n  # standalone\n  - b # keep\n---\n")
            .pop_from_list("tags", &string("a")),
        Ok("---\ntags:\n  # standalone\n  - b # keep\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags:\n  - a\n  - b # why\n---\n")
            .pop_from_list("tags", &string("a")),
        Ok("---\ntags:\n  - b # why\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntags: [a, b] # keep\n---\n").pop_from_list("tags", &string("a")),
        Err(EditError::CommentWouldBeLost {
            field: "tags".into()
        })
    );

    let source = "---\ntags: [a]\ntitle: t\n---\n";
    assert_eq!(
        Document::parse(source).pop_from_list("tags", &string("z")),
        Err(EditError::ListValueAbsent {
            field: "tags".into(),
            value: string("z")
        })
    );
    assert_eq!(
        Document::parse(source).pop_from_list("aliases", &string("a")),
        Err(EditError::FieldAbsent {
            field: "aliases".into()
        })
    );
    assert_eq!(
        Document::parse(source).pop_from_list("title", &string("t")),
        Err(EditError::FieldNotAList {
            field: "title".into(),
            kind: "string"
        })
    );
}

fn strings(items: &[&str]) -> Value {
    Value::Sequence(items.iter().map(|item| string(item)).collect())
}

/// **A list set writes only the items it changes.** Comments on the key line,
/// on an item and between items stay, and so do the other items' quoting,
/// indent, order and terminators; a replaced item keeps its own quoting as a
/// floor, as a scalar set does.
#[test]
fn a_list_set_replaces_only_the_items_it_changes() {
    for (source, items, expected) in [
        // One item, with a comment on the key line, on it and on its neighbour.
        (
            "---\nk: # ask Sam\n  - crimson # from the audit\n  - 'blue' # keep\n---\n",
            &["red", "blue"][..],
            "---\nk: # ask Sam\n  - red # from the audit\n  - 'blue' # keep\n---\n",
        ),
        // Several items, a comment between two of them, CRLF throughout.
        (
            "---\r\nk:\r\n- \"a\"\r\n# between\r\n- b # b\r\n- 'c'\r\nz: 1\r\n---\r\n",
            &["x", "b", "y"][..],
            "---\r\nk:\r\n- \"x\"\r\n# between\r\n- b # b\r\n- 'y'\r\nz: 1\r\n---\r\n",
        ),
        // A flow list on one line, and one over several with comments inside.
        (
            "---\n\"k\": [ crimson,'blue' ,\"c\" ] # note\n---\n",
            &["red", "blue", "c"][..],
            "---\n\"k\": [ red,'blue' ,\"c\" ] # note\n---\n",
        ),
        (
            "---\r\nk: [a, # about a\r\n  'b', # about b\r\n  c d]\r\n---\r\n",
            &["x", "b", "y, z"][..],
            "---\r\nk: [x, # about a\r\n  'b', # about b\r\n  'y, z']\r\n---\r\n",
        ),
        (
            "---\nk:\n  # below\n  [a, 'b']\n---\n",
            &["x", "b"][..],
            "---\nk:\n  # below\n  [x, 'b']\n---\n",
        ),
        // Items taken away and moved around one that stays with its comment.
        (
            "---\nk:\n  - alice\n  # lead\n  - 'bob'\n  - carol\n---\n",
            &["carol", "bob"][..],
            "---\nk:\n  - carol\n  # lead\n  - 'bob'\n---\n",
        ),
        // A value over several lines gives them up; its neighbours stay.
        (
            "---\nk:\n  - \"two\n    lines\"\n  - 'b' # b\n---\n",
            &["x", "b"][..],
            "---\nk:\n  - x\n  - 'b' # b\n---\n",
        ),
        // A flow collection gives up its own bytes to a scalar.
        (
            "---\nk:\n  - [[s#h]] # lead\n  - 'b'\n---\n",
            &["[[s#h]]", "b"][..],
            "---\nk:\n  - '[[s#h]]' # lead\n  - 'b'\n---\n",
        ),
        // An aliased neighbour is not touched.
        (
            "---\nk:\n  - &x 'a' # a\n  - b\n  - *x\n---\n",
            &["a", "c", "a"][..],
            "---\nk:\n  - &x 'a' # a\n  - c\n  - *x\n---\n",
        ),
        // A `#` in content is no comment.
        (
            "---\nk: [C#, 'a # b', c]\n---\n",
            &["C#", "a # b", "d"][..],
            "---\nk: [C#, 'a # b', d]\n---\n",
        ),
        // Items added and taken away leave the rest as it stands.
        (
            "---\nk:\n  - 'a' # a\n  # on b\n  - b\n---\n",
            &["a", "n", "b", "z"][..],
            "---\nk:\n  - 'a' # a\n  - n\n  # on b\n  - b\n  - z\n---\n",
        ),
        // Items changing places leave a commented one beside its comment.
        (
            "---\nk:\n  - a # a\n  - b\n---\n",
            &["b", "a"][..],
            "---\nk:\n  - b\n  - a # a\n---\n",
        ),
        (
            "---\nk: [a, b] # note\n---\n",
            &["b", "a"][..],
            "---\nk: [b, a] # note\n---\n",
        ),
        (
            "---\nk:\n  - 'a' # a\n  # on b\n  - b\n---\n",
            &["a", "n", "b"][..],
            "---\nk:\n  - 'a' # a\n  - n\n  # on b\n  - b\n---\n",
        ),
        (
            "---\nk:\n  - 'a' # a\n  - b\n  - c\n---\n",
            &["a", "c"][..],
            "---\nk:\n  - 'a' # a\n  - c\n---\n",
        ),
        (
            "---\nk: ['a', b] # note\n---\n",
            &["a", "b", "c"][..],
            "---\nk: ['a', b, c] # note\n---\n",
        ),
        (
            "---\nk: [a, 'b'] # note\n---\n",
            &["n", "a", "b"][..],
            "---\nk: [n, a, 'b'] # note\n---\n",
        ),
        (
            "---\nk: [a, b, 'c'] # note\n---\n",
            &["c"][..],
            "---\nk: ['c'] # note\n---\n",
        ),
        (
            "---\nk: ['a', b,] # note\n---\n",
            &["a"][..],
            "---\nk: ['a',] # note\n---\n",
        ),
        (
            "---\nk: [a, b,] # note\n---\n",
            &[][..],
            "---\nk: [] # note\n---\n",
        ),
        (
            "---\nk: [] # note\n---\n",
            &["a", "b"][..],
            "---\nk: [a, b] # note\n---\n",
        ),
        (
            "---\nk: # note\n  - a\n---\n",
            &[][..],
            "---\nk: [] # note\n---\n",
        ),
        // An item that stands still while others move around it, in lists of
        // one length and of two, and among equal items.
        (
            "---\nk: # keep\n  - a\n  - b\n  - 'c' # c\n  - d\n  - e\n---\n",
            &["d", "e", "c", "a", "b"][..],
            "---\nk: # keep\n  - d\n  - e\n  - 'c' # c\n  - a\n  - b\n---\n",
        ),
        (
            "---\nk: ['a', \"b\", 'c']\n---\n",
            &["c", "b", "a"][..],
            "---\nk: [c, \"b\", a]\n---\n",
        ),
        (
            "---\nk: [a, 'b', \"a\"]\n---\n",
            &["b", "a"][..],
            "---\nk: ['b', \"a\"]\n---\n",
        ),
        (
            "---\nk:\n  - a\n  - 'b'\n  - \"a\" # keep\n---\n",
            &["b", "a"][..],
            "---\nk:\n  - 'b'\n  - \"a\" # keep\n---\n",
        ),
        // A value replaced by one that stands elsewhere has not moved.
        (
            "---\nk: [crimson, # audit\n  'red']\n---\n",
            &["red", "red"][..],
            "---\nk: [red, # audit\n  'red']\n---\n",
        ),
        // A comment indented past the `-` continues the item above it: an
        // item added lands below it, and one taken away below it leaves it.
        (
            "---\r\nk:\r\n  - a # first\r\n\r\n      # second\r\n  # on b\r\n  - b\r\n---\r\n",
            &["a", "n", "b"][..],
            "---\r\nk:\r\n  - a # first\r\n\r\n      # second\r\n  - n\r\n  # on b\r\n  - b\r\n---\r\n",
        ),
        (
            "---\nk:\n  - 'a' # first\n      # second\n  - b\n\n  - c\n---\n",
            &["a"][..],
            "---\nk:\n  - 'a' # first\n      # second\n\n---\n",
        ),
    ] {
        assert_eq!(
            set(source, "k", strings(items)),
            Ok(expected.to_string()),
            "{source:?}"
        );
    }
}

/// **A list set that cannot keep a comment with its item writes nothing**: one
/// taking away or moving an item with a comment on it, above it or indented
/// past its `-` below it, one replacing and resizing at once, and one
/// replacing an item whose own lines hold a comment. The same sets over an
/// uncommented list write.
#[test]
fn a_list_set_that_cannot_keep_a_comment_refuses() {
    for (source, items) in [
        ("---\nk:\n  - a # a\n  - b\n---\n", &["b"][..]),
        ("---\nk:\n  - a # a\n---\n", &[][..]),
        ("---\nk:\n  - b\n  - a # a\n---\n", &["a", "b"][..]),
        ("---\nk:\n  - a # a\n  - b\n---\n", &["x", "y", "z"][..]),
        ("---\nk: [a, # a\n  b]\n---\n", &["a"][..]),
        ("---\nk: [a, # a\n  b]\n---\n", &["b"][..]),
        ("---\nk:\n  - | # why\n    a\n  - b\n---\n", &["x", "b"][..]),
        ("---\nk:\n  - &x a # a\n  - *x\n---\n", &["x", "a"][..]),
        // Moved, where one item stands in the place of one.
        (
            "---\nk:\n  - a # a\n  - b\n  - c\n  - d\n---\n",
            &["d", "b", "c", "a"][..],
        ),
        (
            "---\nk: [a, # a\n  b, c, d]\n---\n",
            &["d", "b", "c", "a"][..],
        ),
        ("---\nk:\n  - a # a\n  - b\n  - c\n---\n", &["c", "b"][..]),
        // Above the item: taken away, moved, and the last one left.
        (
            "---\r\nk:\r\n  - a\r\n  # on b\r\n  - b\r\n  - c\r\n---\r\n",
            &["a", "c"][..],
        ),
        (
            "---\nk:\n  # on b\n  - b\n  # on a\n  - a\n---\n",
            &["a", "b"][..],
        ),
        ("---\nk:\n  # on b\n  - b\n---\n", &[][..]),
        // Below the item, indented past its `-`.
        ("---\nk:\n  - a\n      # a\n  - b\n---\n", &["b"][..]),
        ("---\nk:\n- b\n- a\n  # a\nz: 1\n---\n", &["b"][..]),
        // No item stands above such a comment for an added one to follow.
        ("---\nk:\n      # on a\n  - a\n---\n", &["n", "a"][..]),
    ] {
        assert_eq!(
            set(source, "k", strings(items)),
            Err(EditError::CommentWouldBeLost { field: "k".into() }),
            "{source:?} to {items:?}"
        );
        let bare: String = source
            .lines()
            .map(|line| line.split('#').next().unwrap_or_default().trim_end())
            .filter(|line| !line.is_empty())
            .map(|line| format!("{line}\n"))
            .collect();
        let written = set(&bare, "k", strings(items)).expect("an uncommented list is written");
        assert_eq!(
            Document::parse(&written)
                .frontmatter()
                .and_then(Value::as_map)
                .and_then(|map| map.get("k")),
            Some(&strings(items)),
            "{bare:?}"
        );
    }
}

/// **A comment is found after every line break the reader knows.** One after a
/// quoted flow item is not taken for the item, and one continuing a block item
/// stays with it.
#[test]
fn a_list_set_keeps_comments_after_every_line_break() {
    for end in ["\n", "\r\n", "\r", "\u{85}", "\u{2028}", "\u{2029}"] {
        let inside = |value: &str| {
            format!("---\nk: ['b',{end}  {value}{end}# audit{end}  , 'c'] # keep\n---\n")
        };
        assert_eq!(
            set(&inside("'crimson'"), "k", strings(&["b", "red", "c"])),
            Ok(inside("'red'")),
            "{end:?}"
        );
        assert_eq!(
            set(&inside("crimson"), "k", strings(&["b", "red", "c"])),
            Ok(inside("red")),
            "{end:?}"
        );
        assert_eq!(
            set(&inside("'crimson'"), "k", strings(&["b", "c"])),
            Err(EditError::CommentWouldBeLost { field: "k".into() }),
            "{end:?}"
        );
        let below = |added: &str| {
            format!("---\nk:{end}  - 'a' # a{end}      # more{end}{added}  - b{end}z: 1\n---\n")
        };
        assert_eq!(
            set(&below(""), "k", strings(&["a", "n", "b"])),
            Ok(below(&format!("  - n{end}"))),
            "{end:?}"
        );
    }
}

/// **An item edit past the bound tries the whole rewrite**, whose plain
/// spelling can fit, and answers for the bound where that cannot be written
/// either.
#[test]
fn a_list_set_past_the_bound_is_rewritten_whole_where_that_fits() {
    let filled = |list: &str| {
        let fill = "x".repeat(norn_text::FRONTMATTER_MAX_BYTES - list.len() - "d: \n".len());
        format!("---\n{list}d: {fill}\n---\n")
    };
    let source = filled("k: [\"a\", b]\n");
    let whole = source.replace("[\"a\", b]", "[red, b]");
    assert!(set(&source, "k", strings(&["red", "b"])) == Ok(whole));
    for (source, items) in [
        (filled("k: [\"a\", b] # c\n"), ["red", "b"]),
        (filled("k: [\"a\", b]\n"), ["crimson", "b"]),
    ] {
        assert!(matches!(
            set(&source, "k", strings(&items)),
            Err(EditError::FrontmatterPastBound { .. })
        ));
    }
}

/// **A document asked to write its flat lists whole writes the bytes a list
/// set once wrote**: every item respelled, and the comments in the entry gone.
/// A push onto a flow list writes through the same rewrite.
#[test]
fn a_document_writing_lists_whole_respells_every_item() {
    let source = "---\nk: # ask Sam\n- 'a' # a\n- b\nf: ['x', y]\n---\n";
    let whole = Document::parse(source).writing_lists_whole();
    assert_eq!(
        whole.set_field("k", &strings(&["a", "c"])),
        Ok("---\nk:\n  - a\n  - c\nf: ['x', y]\n---\n".to_string())
    );
    assert_eq!(
        whole.push_to_list("f", &string("z")),
        Ok("---\nk: # ask Sam\n- 'a' # a\n- b\nf: [x, y, z]\n---\n".to_string())
    );
}

/// **A rename writes the key and nothing else**: the value's text, the
/// comments and the field's place stay, whatever shape the value has. The key
/// keeps its quoting as a floor and gains one where the name needs it.
#[test]
fn a_rename_changes_the_key_alone() {
    for (source, to, expected) in [
        (
            "---\na: 1\nold: \"x\"  # agreed with Kim\nz: 2\n---\n",
            "new",
            "---\na: 1\nnew: \"x\"  # agreed with Kim\nz: 2\n---\n",
        ),
        (
            "---\r\n# above\r\n'old' : # list\r\n- 'a' # a\r\n# between\r\n- b\r\n---\r\n",
            "new",
            "---\r\n# above\r\n'new' : # list\r\n- 'a' # a\r\n# between\r\n- b\r\n---\r\n",
        ),
        (
            "---\nold: |+ # kept\n  text\n\nz: 2\n---\n",
            "a: b",
            "---\n'a: b': |+ # kept\n  text\n\nz: 2\n---\n",
        ),
        ("---\nold:\n---\n", "123", "---\n'123':\n---\n"),
        ("---\nold : 1\n---\n", "a:", "---\n'a:' : 1\n---\n"),
        (
            "---\nold: &x [a, b]\nz: *x\n---\n",
            "new",
            "---\nnew: &x [a, b]\nz: *x\n---\n",
        ),
    ] {
        assert_eq!(
            Document::parse(source).rename_field("old", to),
            Ok(expected.to_string()),
            "{source:?}"
        );
    }
    let refused = |source: &str, field: &str, to: &str| {
        Document::parse(source)
            .rename_field(field, to)
            .expect_err("a refused rename")
    };
    assert_eq!(
        refused("---\nold: 1\nnew: 2\n---\n", "old", "new"),
        EditError::FieldPresent {
            field: "new".into()
        }
    );
    assert_eq!(
        refused("---\nold: 1\n---\n", "gone", "new"),
        EditError::FieldAbsent {
            field: "gone".into()
        }
    );
    assert_eq!(
        refused("---\nold: [\n---\n", "old", "new"),
        EditError::FrontmatterUnreadable
    );
    assert!(matches!(
        refused("---\nold: 1\n? k\n: 2\n---\n", "old", "new"),
        EditError::FrontmatterNotEditable { .. }
    ));
}

/// **A comment is looked for only in the bytes a set gives up.** A long list
/// of values opening with `#`, more than a comment check judges one by one,
/// loses an item without being taken for a commented one.
#[test]
fn a_long_list_of_hash_values_gives_up_items_freely() {
    let names: Vec<String> = (0..100).map(|index| format!("#t{index}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let block: String = names.iter().map(|name| format!("  - '{name}'\n")).collect();
    let source = format!("---\nk: # note\n{block}---\n");
    assert_eq!(
        set(&source, "k", strings(&names[60..])),
        Ok(format!(
            "---\nk: # note\n{}---\n",
            &block[block.find("  - '#t60'").expect("the item")..]
        ))
    );
}

/// **A list written whole is refused for a comment, never for a `#` in its
/// content.** An edit that takes away an anchor writes the whole list. A `#`
/// inside an item is content there however many there are, and wherever the
/// item stands.
#[test]
fn a_list_written_whole_is_not_refused_for_a_hash_in_an_item() {
    let many: Vec<String> = (0..40).map(|index| format!("#t{index}")).collect();
    let quoted: Vec<String> = many.iter().map(|name| format!("'{name}'")).collect();
    let block: String = quoted.iter().map(|name| format!("  - {name}\n")).collect();
    let with = |first: &[&'static str]| -> Vec<String> {
        let first = first.iter().map(|item| item.to_string());
        first.chain(many.iter().cloned()).collect()
    };
    let short = |items: &[&str]| items.iter().map(|item| item.to_string()).collect();
    for (source, items) in [
        (
            "---\nk: [&t a, *t, b, C#,\n  ]\n---\n".to_string(),
            short(&["a", "n", "b", "C#"]),
        ),
        (
            "---\nk: [&t \"a, b\", *t, C#,\n  ]\n---\n".to_string(),
            short(&["x", "a, b", "C#"]),
        ),
        (
            "---\nk: [!!str 'a, b', &t c, *t, C#,\n  ]\n---\n".to_string(),
            short(&["a, b", "x", "c", "C#"]),
        ),
        (
            "---\nk: [&t a, *t, x\n  C#,\n  ]\n---\n".to_string(),
            short(&["n", "a", "x C#"]),
        ),
        (
            "---\nk: &l [a, C#,\n  ]\n---\n".to_string(),
            short(&["n", "C#"]),
        ),
        (
            format!("---\nk: [&t a, *t, {}]\n---\n", quoted.join(", ")),
            with(&["x", "a"]),
        ),
        (
            format!("---\nk: [&t \"a, b\", *t, {}]\n---\n", quoted.join(", ")),
            with(&["x", "a, b"]),
        ),
        (
            format!("---\nk:\n  - &t a\n  - *t\n{block}---\n"),
            with(&["x", "a"]),
        ),
    ] {
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        let written = set(&source, "k", strings(&items))
            .unwrap_or_else(|refused| panic!("{source:?} was refused: {refused:?}"));
        assert_eq!(
            Document::parse(&written)
                .frontmatter()
                .and_then(Value::as_map)
                .and_then(|map| map.get("k")),
            Some(&strings(&items)),
            "{source:?}"
        );
    }
}

/// **A comment beside such items still refuses the whole rewrite**, in every
/// place one can stand.
#[test]
fn a_list_written_whole_is_refused_for_a_comment_among_hashes() {
    let many: String = (0..40).map(|index| format!("'#t{index}', ")).collect();
    let many = format!("---\nk: [&t a, *t, C#, {many}b] # keep\n---\n");
    for source in [
        "---\nk: [&t a, *t, b, C#, # keep\n  ]\n---\n",
        "---\nk: [&t a, *t, b, C# # keep\n  ]\n---\n",
        "---\nk: [&t a, *t, b, 'C#'# keep\n  ]\n---\n",
        "---\nk: [&t a, # keep\n  *t, b, C#]\n---\n",
        "---\nk: [&t # keep\n  a, *t, b, C#]\n---\n",
        "---\nk: [&t \"a, #b\", *t, b, C#] # keep\n---\n",
        "---\nk: # keep\n  - &t a\n  - *t\n  - 'C #'\n---\n",
        "---\nk:\n  - &t a # keep\n  - *t\n  - 'C #'\n---\n",
        "---\nk:\n  - &t a\n  - *t\n  - 'C #' # keep\n---\n",
        "---\nk:\n  - &t a\n  - *t\n  # keep\n  - C#\n---\n",
        many.as_str(),
        "---\nk: &x [\"a\n  [p, 'b\", # keep']\n  'b\", # keep']\n---\n",
        "---\nk: !!seq [\"a\n  [p, 'b\", # keep']\n  'b\", # keep']\n---\n",
        "---\nk: [&t z, *t, \"a\":'xxx, '# keep,'\n  , \"# keep,\", \"c\":'x #', d\n  ]\n---\n",
        "---\nk: [&t a, *t, \"m\":'x, y'# keep\n  , \"y'# keep\", \"b\":'[z', \"d\":'w]z']\n---\n",
        "---\nk: &l [&t a, *t, \"m\":'x, y'# keep\n  , \"y'# keep\", \"b\":'[z', \"d\":'w]z']\n---\n",
    ] {
        let mut items = list_in(source);
        let pop = items[0].clone();
        items[0] = string("x");
        assert_eq!(
            set(source, "k", Value::Sequence(items)),
            Err(EditError::CommentWouldBeLost { field: "k".into() }),
            "{source:?}"
        );
        assert_eq!(
            set(source, "k", string("x")),
            Err(EditError::CommentWouldBeLost { field: "k".into() }),
            "{source:?}"
        );
        for edited in [
            Document::parse(source).push_to_list("k", &string("x")),
            Document::parse(source).pop_from_list("k", &pop),
        ] {
            assert!(
                edited
                    .as_ref()
                    .is_ok_and(|edited| edited.contains("# keep"))
                    || edited == Err(EditError::CommentWouldBeLost { field: "k".into() }),
                "{source:?} to {edited:?}"
            );
        }
        // One item for all of them can leave a comment beside the list.
        match set(source, "k", strings(&["x"])) {
            Ok(written) => assert!(written.contains("# keep"), "{source:?} to {written:?}"),
            refused => assert_eq!(
                refused,
                Err(EditError::CommentWouldBeLost { field: "k".into() }),
                "{source:?}"
            ),
        }
    }
}

/// **A list holding a map in the spelling of JSON is edited by its items**, so
/// the rest of it and a comment beside it stay.
#[test]
fn a_list_beside_a_json_map_changes_one_item() {
    for source in [
        "---\nk: [{\"title\":\"80s, & '90s\"}, b] # keep\n---\n",
        "---\nk: [{\"title\":\"80s, & '90s\"}, b]\n---\n",
        "---\nk: [{\"title\":\"Stop, ! 'tis late\"}, b] # keep\n---\n",
    ] {
        let mut items = list_in(source);
        items[1] = string("x");
        assert_eq!(
            set(source, "k", Value::Sequence(items)),
            Ok(source.replace(", b]", ", x]"))
        );
    }
}

/// The items of the list `k` holds in `source`.
fn list_in(source: &str) -> Vec<Value> {
    let document = Document::parse(source);
    let map = document.frontmatter().and_then(Value::as_map);
    match map.and_then(|map| map.get("k")) {
        Some(Value::Sequence(items)) => items.clone(),
        held => panic!("{source:?} holds {held:?}, not a list"),
    }
}
