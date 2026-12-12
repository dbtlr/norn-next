//! Migration ladders: stepwise rewrites, version/parse refusals, and YAML/TOML
//! comment preservation.

use norn_config::migration::{Format, Ladder, Step};
use norn_wire::MigrationRefusal;

fn three_rungs() -> Ladder {
    Ladder {
        format: Format::Yaml,
        current: 3,
        version_of: Ladder::schema().version_of,
        steps: vec![
            Step {
                from: 1,
                rewrite: |text| {
                    text.replace("version: 1", "version: 2")
                        .replace("old:", "mid:")
                },
            },
            Step {
                from: 2,
                rewrite: |text| {
                    text.replace("version: 2", "version: 3")
                        .replace("mid:", "new:")
                },
            },
        ],
    }
}

fn one_step(rewrite: fn(&str) -> String) -> Ladder {
    Ladder {
        format: Format::Yaml,
        current: 2,
        version_of: Ladder::schema().version_of,
        steps: vec![Step { from: 1, rewrite }],
    }
}

fn one_toml_step(rewrite: fn(&str) -> String) -> Ladder {
    Ladder {
        format: Format::Toml,
        current: 2,
        version_of: |text| {
            let table: toml::Table = text.parse().map_err(|e| format!("{e}"))?;
            table
                .get("version")
                .and_then(toml::Value::as_integer)
                .ok_or_else(|| "no version".to_string())
        },
        steps: vec![Step { from: 1, rewrite }],
    }
}

#[test]
fn current_files_shipped_ladders_and_stepwise_walk() {
    assert!(Ladder::schema().steps.is_empty() && Ladder::config().steps.is_empty());
    assert_eq!(
        Ladder::schema().current,
        norn_config::schema::SCHEMA_VERSION
    );

    for schema in [
        "version: 1\n",
        "",
        "# nothing yet\n",
        "version: 1\nfields: {}\n",
    ] {
        assert_eq!(
            Ladder::schema().migrate(schema.as_bytes()),
            Ok(None),
            "{schema:?}"
        );
    }
    for config in ["", "[engine.sample]\nlimit = 4\n", "# a comment\n"] {
        assert_eq!(
            Ladder::config().migrate(config.as_bytes()),
            Ok(None),
            "{config:?}"
        );
    }

    let ladder = three_rungs();
    let migrated = ladder
        .migrate(b"# owner: me\nversion: 1\nold: x # why\n")
        .unwrap()
        .unwrap();
    assert_eq!(migrated, "# owner: me\nversion: 3\nnew: x # why\n");
    assert_eq!(ladder.migrate(migrated.as_bytes()), Ok(None));
    assert_eq!(
        ladder.migrate(b"version: 2\nmid: y\n"),
        Ok(Some("version: 3\nnew: y\n".to_string()))
    );
}

#[test]
fn unreadable_ahead_and_missing_step_refusals() {
    for (ladder, bytes, says) in [
        (Ladder::schema(), b"version: 1\n\xff\n".as_slice(), "UTF-8"),
        (Ladder::schema(), b"version: [1\n", "YAML"),
        (Ladder::schema(), b"- a\n- b\n", "mapping"),
        (Ladder::schema(), b"fields: {}\n", "`version`"),
        (Ladder::schema(), b"version: one\n", "integer"),
        (Ladder::config(), b"[engine\n", "TOML"),
    ] {
        let Err(MigrationRefusal::Unreadable { detail, .. }) = ladder.migrate(bytes) else {
            panic!("{bytes:?} not refused as unreadable");
        };
        assert!(detail.contains(says), "{bytes:?}: {detail}");
    }

    assert_eq!(
        Ladder::schema().migrate(b"version: 2\n"),
        Err(MigrationRefusal::version_ahead(2, 1))
    );
    assert_eq!(
        Ladder::schema().migrate(b"version: 0\n"),
        Err(MigrationRefusal::no_step(0, 1))
    );
    assert_eq!(
        three_rungs().migrate(b"version: 0\n"),
        Err(MigrationRefusal::no_step(0, 3))
    );
}

#[test]
fn comment_loss_duplicates_and_movement() {
    let dropping = one_step(|text| {
        text.replace("version: 1", "version: 2")
            .replace("# the owner reads this\n", "")
            .replace(" # a trailing note", "")
    });
    assert_eq!(
        dropping.migrate(b"version: 1\n# the owner reads this\nkey: v # a trailing note\n"),
        Err(MigrationRefusal::comment_lost("# the owner reads this"))
    );
    assert_eq!(
        dropping.migrate(b"version: 1\nkey: v # a trailing note\n"),
        Err(MigrationRefusal::comment_lost("# a trailing note"))
    );

    let once = one_step(|text| {
        text.replace("version: 1", "version: 2")
            .replacen("# twice\n", "", 1)
    });
    assert_eq!(
        once.migrate(b"version: 1\n# twice\na: 1\n# twice\n"),
        Err(MigrationRefusal::comment_lost("# twice"))
    );

    let moving = one_step(|_| "# b\nversion: 2\n# a\n".to_string());
    assert_eq!(
        moving.migrate(b"# a   \nversion: 1\n# b\n"),
        Ok(Some("# b\nversion: 2\n# a\n".to_string()))
    );
}

#[test]
fn yaml_and_toml_non_comment_hashes_and_block_headers() {
    let yaml_file = "version: 1\n\
                     s: 'single # quoted'\n\
                     d: \"double # quoted\"\n\
                     m: \"spanning\n  # lines\"\n\
                     b: | # header note\n  # literal\n# after the block\n\
                     p: a#b\n";
    let rewrite_yaml = one_step(|text| {
        text.replace("version: 1", "version: 2")
            .replace("'single # quoted'", "'x'")
            .replace("\"double # quoted\"", "\"x\"")
            .replace("\"spanning\n  # lines\"", "\"x\"")
            .replace("  # literal\n", "  text\n")
            .replace("a#b", "ab")
    });
    assert_eq!(
        rewrite_yaml.migrate(yaml_file.as_bytes()),
        Ok(Some("version: 2\ns: 'x'\nd: \"x\"\nm: \"x\"\nb: | # header note\n  text\n# after the block\np: ab\n".to_string()))
    );
    assert_eq!(
        one_step(|t| t
            .replace("version: 1", "version: 2")
            .replace(" # header note", ""))
        .migrate(yaml_file.as_bytes()),
        Err(MigrationRefusal::comment_lost("# header note"))
    );
    assert_eq!(
        one_step(|t| t
            .replace("version: 1", "version: 2")
            .replace("# after the block\n", ""))
        .migrate(yaml_file.as_bytes()),
        Err(MigrationRefusal::comment_lost("# after the block"))
    );

    let toml_file = "version = 1\n\
                     a = \"basic # text\"\n\
                     b = 'literal # text'\n\
                     c = \"\"\"\nmulti # basic\n\"\"\"\n\
                     d = '''\nmulti # literal\n'''\n\
                     e = 1#note\n";
    let rewrite_toml = one_toml_step(|text| {
        text.replace("version = 1", "version = 2")
            .replace("\"basic # text\"", "\"x\"")
            .replace("'literal # text'", "'x'")
            .replace("\"\"\"\nmulti # basic\n\"\"\"", "\"x\"")
            .replace("'''\nmulti # literal\n'''", "'x'")
    });
    assert_eq!(
        rewrite_toml.migrate(toml_file.as_bytes()),
        Ok(Some(
            "version = 2\na = \"x\"\nb = 'x'\nc = \"x\"\nd = 'x'\ne = 1#note\n".to_string()
        ))
    );
    assert_eq!(
        one_toml_step(|t| t.replace("version = 1", "version = 2").replace("#note", ""))
            .migrate(toml_file.as_bytes()),
        Err(MigrationRefusal::comment_lost("#note"))
    );
}

#[test]
fn yaml_plain_scalar_quotes_leading_quotes_and_block_indent_indicators() {
    let dropping = one_step(|text| {
        text.replace("version: 1", "version: 2")
            .replace(" # keep me", "")
            .replace("# the owner reads this\n", "")
    });
    for file in [
        "version: 1\ntitle: rock 'n roll # keep me\n# the owner reads this\nb: 2\n",
        "version: 1\nheight: 5 \"tall # keep me\n# the owner reads this\nb: 2\n",
        "version: 1\ntitle: rock\n  'n roll # keep me\n# the owner reads this\nb: 2\n",
        "version: 1\nitems:\n- a 'b # keep me\n# the owner reads this\n",
        "version: 1\nflow: [a 'b, c] # keep me\n# the owner reads this\n",
        "version: 1\nsummary:\n  Music of the\n  '90s and beyond # keep me\n# the owner reads this\nb: 2\n",
        "version: 1\nitems:\n-\n  rock\n  'n roll # keep me\n# the owner reads this\n",
        "version: 1\nsize:\n  five\n  \"tall # keep me\n# the owner reads this\nb: 2\n",
        "version: 1\nl:\n- a: rock\n    'n roll # keep me\n# the owner reads this\n",
    ] {
        assert_eq!(
            dropping.migrate(file.as_bytes()),
            Err(MigrationRefusal::comment_lost("# keep me")),
            "{file:?}"
        );
    }

    let leading = "version: 1\n\
                   'key # quoted': v\n\
                   seq:\n\
                   - 'entry # quoted'\n\
                   flow: ['flow # quoted', {k: \"map # quoted\"}]\n\
                   tagged: !!str 'tag # quoted'\n\
                   anchored: &a 'anchor # quoted'\n\
                   l:\n\
                   - a: rock\n  'next # quoted': v\n";
    assert_eq!(
        one_step(|t| t.replace("version: 1", "version: 2").replace(" # quoted", "")).migrate(leading.as_bytes()),
        Ok(Some("version: 2\n'key': v\nseq:\n- 'entry'\nflow: ['flow', {k: \"map\"}]\ntagged: !!str 'tag'\nanchored: &a 'anchor'\nl:\n- a: rock\n  'next': v\n".to_string()))
    );

    let moving_into_block = one_step(|t| {
        t.replace("version: 1", "version: 2")
            .replace("# keep me\n", "")
            .replace("   lead\n", "   lead\n # keep me\n")
    });
    assert_eq!(
        moving_into_block.migrate(b"version: 1\n# keep me\na: |1\n   lead\n"),
        Err(MigrationRefusal::comment_lost("# keep me"))
    );
    assert_eq!(
        one_step(|t| t
            .replace("version: 1", "version: 2")
            .replace("  # keep me\n", ""))
        .migrate(b"version: 1\nl:\n- a: |1\n    x\n  # keep me\nb: 2\n"),
        Err(MigrationRefusal::comment_lost("# keep me"))
    );
}
