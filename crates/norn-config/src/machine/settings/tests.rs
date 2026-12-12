use super::*;

#[test]
fn defaults_valid_settings_and_idle_duration_bounds() {
    let (s, w) = parse("", Path::new("config.toml")).unwrap();
    assert!(w.is_empty());
    assert_eq!(s.endpoint, default_endpoint());
    assert_eq!(s.read_connections, 4);
    assert_eq!(s.read_idle_grace, Duration::from_secs(5));
    assert_eq!(s.count_result_max_bytes, None);
    assert_eq!(s.count_results_total_bytes, None);
    assert_eq!(s.background_threads, 1);
    assert_eq!(s.background_turn_budget, Duration::from_millis(100));
    assert_eq!(s.idle_after, Duration::from_secs(3600));
    assert_eq!(s.auto_exit_after, Duration::from_secs(1800));
    assert_eq!(s.ready_wait, Duration::from_secs(30));
    assert_eq!(s.drain_bound, Duration::from_secs(10));
    assert!(!s.request_log);

    let (s, w) = parse(
        "[endpoint]\nport=12345\n[serve]\nread_connections=64\nread_idle_grace='0ms'\ncount_result_max_bytes=1\ncount_results_total_bytes=2\nbackground_threads=8\nbackground_turn_budget='10ms'\nidle_after='7d'\nauto_exit_after='24h'\nready_wait='5m'\ndrain_bound='20s'\nrequest_log=true",
        Path::new("config.toml"),
    )
    .unwrap();
    assert!(w.is_empty());
    assert_eq!(s.endpoint.port(), 12345);
    assert_eq!(s.read_connections, 64);
    assert_eq!(s.read_idle_grace, Duration::ZERO);
    assert_eq!(s.count_result_max_bytes, Some(1));
    assert_eq!(s.count_results_total_bytes, Some(2));
    assert_eq!(s.background_threads, 8);
    assert_eq!(s.background_turn_budget, Duration::from_millis(10));
    assert_eq!(s.idle_after, Duration::from_secs(604800));
    assert_eq!(s.auto_exit_after, Duration::from_secs(86400));
    assert_eq!(s.ready_wait, Duration::from_secs(300));
    assert_eq!(s.drain_bound, Duration::from_secs(20));
    assert!(s.request_log);

    for (key, floor, max) in [("idle_after", "1s", "7d"), ("auto_exit_after", "1s", "24h")] {
        for text in [floor, max] {
            let (s, w) = parse(
                &format!("[serve]\n{key}='{text}'"),
                Path::new("config.toml"),
            )
            .unwrap();
            assert!(w.is_empty(), "{key}={text}: {w:?}");
            let actual = if key == "idle_after" {
                s.idle_after
            } else {
                s.auto_exit_after
            };
            assert_eq!(actual, duration(text).unwrap(), "{key}={text}");
        }
    }
    assert_eq!(
        parse(
            "[serve]\nauto_exit_after='1000ms'",
            Path::new("config.toml")
        )
        .unwrap()
        .0
        .auto_exit_after,
        Duration::from_secs(1)
    );
}

#[test]
fn bad_files_ports_and_line_reporting() {
    for text in [
        "bad = [",
        "endpoint = 1",
        "[endpoint]\nport=0",
        "[endpoint]\nport=65536",
        "[endpoint]\nport=-1",
        "[endpoint]\nport='80'",
    ] {
        let error = parse(text, Path::new("config.toml")).unwrap_err();
        assert_eq!(error.path, Path::new("config.toml"));
        assert!(error.line.is_some() && !error.fix.is_empty(), "{text}");
    }
    for (text, line) in [
        ("[client]\nport=7\n[endpoint]\nport=0", 4),
        ("x = 1\n[endpoint]\nport = 0", 3),
        ("[[jobs]]\na=1\n[endpoint]\nport = 0", 4),
    ] {
        assert_eq!(
            parse(text, Path::new("config.toml")).unwrap_err().line,
            Some(line)
        );
    }
    let error = parse_with(
        "[serve]\nready_wait = \"30s\"\n[endpoint]\nport = 0",
        Path::new("config.toml"),
        NonZeroU16::new(40000),
        None,
    )
    .unwrap_err();
    assert_eq!(
        (error.path.as_path(), error.line),
        (Path::new("config.toml"), Some(4))
    );
    assert!(!error.fix.is_empty());
}

#[test]
fn each_bad_knob_warns_once_and_uses_its_default() {
    for (key, bad) in [
        ("read_connections", vec!["1", "65", "'4'"]),
        (
            "read_idle_grace",
            vec!["'601s'", "4", "'oops'", "'18446744073709551615d'"],
        ),
        ("count_result_max_bytes", vec!["0", "-1", "false"]),
        ("count_results_total_bytes", vec!["0", "'1'"]),
        ("background_threads", vec!["0", "9", "false"]),
        ("background_turn_budget", vec!["'9ms'", "'1001ms'", "true"]),
        ("idle_after", vec!["'999ms'", "'0s'", "'8d'", "'1.5h'"]),
        (
            "auto_exit_after",
            vec!["'999ms'", "'0s'", "'25h'", "'1h30m'"],
        ),
        ("ready_wait", vec!["'999ms'", "'301s'", "'-1s'"]),
        ("drain_bound", vec!["'0s'", "'21s'", "' 1s'"]),
        ("request_log", vec!["1", "'true'"]),
    ] {
        for bad in bad {
            let (s, w) = parse(&format!("[serve]\n{key}={bad}"), Path::new("config.toml")).unwrap();
            assert_eq!(s, ServingSettings::default(), "{key}={bad}");
            assert_eq!(w.len(), 1);
            assert_eq!(w[0].key, format!("serve.{key}"));
            assert!(w[0].message.contains("default"));
        }
    }
}

#[test]
fn durations_reject_overflow_and_non_integer_forms() {
    for value in [
        "",
        "1",
        "-1s",
        "+1s",
        "1.0s",
        "1s1ms",
        "1 s",
        "18446744073709551616ms",
        "18446744073709551615s",
    ] {
        let (_, warnings) = parse(
            &format!("[serve]\nread_idle_grace='{value}'"),
            Path::new("config.toml"),
        )
        .unwrap();
        assert_eq!(warnings.len(), 1, "{value}");
    }
}

#[test]
fn unknown_tables_top_level_shapes_and_inconsistent_quotas_warn() {
    let (_, w) = parse(
        "[client]\nanything=1\n[future]\nx=1\n[serve]\nfuture=1\n[endpoint]\nfuture=1",
        Path::new("config.toml"),
    )
    .unwrap();
    assert_eq!(w.len(), 3);
    assert!(w.iter().all(|w| !w.key.starts_with("client")));

    for (text, key, message) in [
        ("client=1", "client", "expected a table; ignored"),
        ("future=1", "future", "unknown key; ignored"),
        ("[[future]]\nx=1", "future", "unknown table; ignored"),
        (
            "serve=1",
            "serve",
            "expected a table; using all serve defaults",
        ),
        (
            "serve=42",
            "serve",
            "expected a table; using all serve defaults",
        ),
    ] {
        let (settings, warnings) = parse(text, Path::new("config.toml")).unwrap();
        assert_eq!(settings, ServingSettings::default());
        assert_eq!(
            warnings,
            vec![SettingsWarning {
                key: key.into(),
                message: message.into()
            }]
        );
    }

    let (s, w) = parse(
        "[serve]\ncount_result_max_bytes=2\ncount_results_total_bytes=1",
        Path::new("config.toml"),
    )
    .unwrap();
    assert_eq!(
        (
            s.count_result_max_bytes,
            s.count_results_total_bytes,
            w.len()
        ),
        (None, None, 1)
    );
}

#[test]
fn ephemeral_port_warnings_follow_resolved_port_and_range_order() {
    let range = Some((49152, 65535));
    let (s, w) = parse_with(
        "[endpoint]\nport=50000",
        Path::new("config.toml"),
        None,
        range,
    )
    .unwrap();
    assert_eq!((s.endpoint.port(), w.len()), (50000, 1));

    // Descending range is accepted in either order.
    let (_, w) = parse_with(
        "[endpoint]\nport=50000",
        Path::new("config.toml"),
        None,
        Some((65535, 49152)),
    )
    .unwrap();
    assert_eq!(w.len(), 1);

    // Flag override determines which port is judged.
    let (s, w) = parse_with(
        "[endpoint]\nport=50000",
        Path::new("config.toml"),
        NonZeroU16::new(12345),
        range,
    )
    .unwrap();
    assert_eq!(s.endpoint.port(), 12345);
    assert!(w.is_empty());
    let (s, w) = parse_with(
        "[endpoint]\nport=12345",
        Path::new("config.toml"),
        NonZeroU16::new(50000),
        range,
    )
    .unwrap();
    assert_eq!(s.endpoint.port(), 50000);
    assert_eq!(w.len(), 1);
    assert!(w[0].message.contains("50000"));

    // Absent file judges the default port against the range.
    let default = default_endpoint().port();
    let (s, w) = parse_with("", Path::new("config.toml"), None, Some((default, default))).unwrap();
    assert_eq!((s.endpoint.port(), w.len()), (default, 1));
    assert_eq!(w[0].key, "endpoint.port");
    assert!(
        parse_with("", Path::new("config.toml"), None, Some((1, 2)))
            .unwrap()
            .1
            .is_empty()
    );
}
