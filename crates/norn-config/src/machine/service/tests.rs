#![allow(clippy::disallowed_methods)] // Reading back and arranging what a definition write left.

use std::os::unix::fs::MetadataExt;

use norn_testkit::scratch::Scratch;

use super::*;

fn dirs_under(root: &Path) -> ServiceDirs {
    ServiceDirs::new(
        root.join("home dir"),
        root.join("config base"),
        root.join("data base"),
        root.join("state base"),
    )
    .unwrap()
}

fn fixed_dirs() -> ServiceDirs {
    ServiceDirs::new(
        "/home/a b",
        "/home/a b/.config",
        "/home/a b/.local/share",
        "/home/a b/.local/state",
    )
    .unwrap()
}

/// The words of a systemd setting as systemd splits them: double quotes
/// group, a backslash escapes the next character, and `%%` stands for one
/// `%`. A `$` is itself: neither `Environment=` nor a program word expands
/// one.
fn systemd_words(value: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chars = value.chars().peekable();
    while let Some(&next) = chars.peek() {
        if next == ' ' {
            chars.next();
            continue;
        }
        assert_eq!(next, '"', "every word is quoted: {value}");
        chars.next();
        let mut word = String::new();
        loop {
            match chars.next().expect("a closing quote") {
                '"' => break,
                '\\' => word.push(chars.next().unwrap()),
                '%' => {
                    assert_eq!(chars.next(), Some('%'), "a lone % is a specifier");
                    word.push('%');
                }
                other => word.push(other),
            }
        }
        words.push(word);
        // `serve` follows the quoted program unquoted.
        let rest: String = chars.clone().collect();
        if let Some(bare) = rest.strip_prefix(' ').filter(|r| !r.starts_with('"')) {
            words.push(bare.to_owned());
            break;
        }
    }
    words
}

fn setting<'a>(unit: &'a str, key: &str) -> &'a str {
    unit.lines()
        .find_map(|line| line.strip_prefix(&format!("{key}=")))
        .unwrap_or_else(|| panic!("{key} in {unit}"))
}

#[test]
fn the_systemd_unit_runs_serve_by_its_absolute_path_with_the_pinned_bases() {
    // Every character systemd accepts in a program's path.
    let program = "/opt/My Apps/norn 100% ;#*=~[]&`é/norn";
    let unit = render(Manager::Systemd, Path::new(program), &fixed_dirs()).unwrap();
    assert_eq!(
        systemd_words(setting(&unit, "ExecStart")),
        [program, "serve"]
    );
    assert_eq!(
        systemd_words(setting(&unit, "Environment")),
        [
            "XDG_CONFIG_HOME=/home/a b/.config",
            "XDG_DATA_HOME=/home/a b/.local/share",
            "XDG_STATE_HOME=/home/a b/.local/state",
        ]
    );
    // An environment value carries what a program path cannot.
    let odd = ServiceDirs::new("/h", "/c $HOME 'q' \"d\" \\x 100%", "/d", "/s").unwrap();
    let unit = render(Manager::Systemd, Path::new("/opt/norn"), &odd).unwrap();
    assert_eq!(
        systemd_words(setting(&unit, "Environment"))[0],
        "XDG_CONFIG_HOME=/c $HOME 'q' \"d\" \\x 100%"
    );
    assert_eq!(setting(&unit, "Restart"), "on-abnormal");
    assert_eq!(setting(&unit, "Type"), "exec");
    assert_eq!(setting(&unit, "WantedBy"), "default.target");
    assert!(STOP_TIMEOUT > Duration::from_secs(25));
    assert_eq!(
        setting(&unit, "TimeoutStopSec"),
        STOP_TIMEOUT.as_secs().to_string()
    );
    // No credential, and nothing but serve.
    assert!(!unit.to_lowercase().contains("token"), "{unit}");
    assert_eq!(unit.lines().filter(|l| l.starts_with("Exec")).count(), 1);
    assert_eq!(format_of(unit.as_bytes()), Some(FORMAT));
}

#[test]
fn the_launch_agent_escapes_its_strings_and_restarts_only_after_a_crash() {
    let agent = render(
        Manager::Launchd,
        Path::new("/Users/a b/Apps & <Tools>/norn"),
        &fixed_dirs(),
    )
    .unwrap();
    assert!(
        agent.contains(
            "<string>/Users/a b/Apps &amp; &lt;Tools&gt;/norn</string>\n\t\t<string>serve</string>"
        ),
        "{agent}"
    );
    assert!(agent.contains(&format!(
        "<key>Label</key>\n\t<string>{}</string>",
        Manager::Launchd.service_name()
    )));
    assert!(
        agent.contains("<key>XDG_STATE_HOME</key>\n\t\t<string>/home/a b/.local/state</string>")
    );
    assert!(agent.contains("<key>KeepAlive</key>\n\t<dict>\n\t\t<key>Crashed</key>\n\t\t<true/>"));
    assert!(agent.contains("<key>RunAtLoad</key>\n\t<true/>"));
    let log = fixed_dirs().agent_log();
    assert!(agent.contains(&format!(
        "<key>StandardErrorPath</key>\n\t<string>{}</string>",
        log.display()
    )));
    assert!(!agent.to_lowercase().contains("token"), "{agent}");
    assert_eq!(format_of(agent.as_bytes()), Some(FORMAT));
}

#[test]
fn a_path_a_definition_cannot_carry_is_refused() {
    for path in ["relative/norn", "/opt/norn\nExecStartPre=/bin/evil"] {
        for manager in [Manager::Systemd, Manager::Launchd] {
            let refused = render(manager, Path::new(path), &fixed_dirs()).unwrap_err();
            assert!(refused.to_string().contains("cannot be named"), "{refused}");
        }
    }
    // systemd runs no program by a path holding these; a LaunchAgent does.
    for path in [
        "/opt/tools$1/norn",
        "/opt/o'neil/norn",
        "/opt/a\"b/norn",
        "/opt/a\\b/norn",
    ] {
        let refused = render(Manager::Systemd, Path::new(path), &fixed_dirs()).unwrap_err();
        assert!(refused.to_string().contains("systemd runs no"), "{refused}");
        render(Manager::Launchd, Path::new(path), &fixed_dirs()).unwrap();
    }
}

#[test]
fn each_channel_has_one_name_and_one_place_per_manager() {
    let dirs = fixed_dirs();
    let stem = Channel::COMPILED.app_directory();
    assert_eq!(
        dirs.definition(Manager::Systemd),
        Path::new(&format!("/home/a b/.config/systemd/user/{stem}.service"))
    );
    assert_eq!(
        dirs.definition(Manager::Launchd),
        Path::new(&format!("/home/a b/Library/LaunchAgents/{stem}.plist"))
    );
    assert_eq!(
        dirs.agent_log(),
        Path::new(&format!("/home/a b/.local/state/{stem}/service.log"))
    );
}

/// **The unit goes where the manager reads; it pins the command's bases.**
/// A command run with private XDG bases, beside another installation,
/// places the unit under the manager's own config base, `~/.config` by
/// default, and the unit names the private bases.
#[test]
fn a_unit_is_placed_by_the_manager_config_base_and_pins_the_command_bases() {
    let stem = Channel::COMPILED.app_directory();
    let private =
        ServiceDirs::new("/home/a", "/home/a/next/config", "/home/a/next/data", "/s").unwrap();
    assert_eq!(
        private.definition(Manager::Systemd),
        Path::new(&format!("/home/a/.config/systemd/user/{stem}.service"))
    );
    let unit = render(Manager::Systemd, Path::new("/opt/norn"), &private).unwrap();
    assert_eq!(
        systemd_words(setting(&unit, "Environment"))[0],
        "XDG_CONFIG_HOME=/home/a/next/config"
    );
    let reported = private
        .clone()
        .with_manager_config_home("/home/a/manager")
        .unwrap();
    assert_eq!(
        reported.definition(Manager::Systemd),
        Path::new(&format!("/home/a/manager/systemd/user/{stem}.service"))
    );
    assert_eq!(
        render(Manager::Systemd, Path::new("/opt/norn"), &reported).unwrap(),
        unit,
        "the manager's base changes where the unit is, not what it says"
    );
    assert_eq!(
        reported.definition(Manager::Launchd),
        private.definition(Manager::Launchd)
    );
    assert!(private.with_manager_config_home("relative").is_err());
}

#[test]
fn a_reading_is_absent_current_stale_newer_or_foreign() {
    let current = render(Manager::Systemd, Path::new("/bin/norn"), &fixed_dirs()).unwrap();
    let other = render(Manager::Systemd, Path::new("/usr/bin/norn"), &fixed_dirs()).unwrap();
    assert_eq!(classify(current.as_bytes(), &current), Found::Current);
    assert_eq!(
        classify(other.as_bytes(), &current),
        Found::Stale { format: 1 }
    );
    let newer = current.replace(&format!("{MARKER} {FORMAT}"), &format!("{MARKER} 7"));
    assert_eq!(
        classify(newer.as_bytes(), &current),
        Found::Newer { format: 7 }
    );
    assert_eq!(
        classify(b"[Service]\nExecStart=/bin/true\n", &current),
        Found::Foreign
    );
    assert_eq!(
        classify(b"# norn-service-format: x\n", &current),
        Found::Foreign
    );
    assert!(Found::Current.is_owned() && Found::Stale { format: 1 }.is_owned());
    assert!(!Found::Foreign.is_owned() && !Found::Newer { format: 2 }.is_owned());
}

/// Only the pinned config base tells two installations apart: another one,
/// however its path is quoted, is another installation's definition, which
/// `write` leaves byte for byte; the same one with another executable or
/// other data and state bases is this installation's, stale.
#[test]
fn a_definition_pinning_another_config_base_is_another_installations() {
    let scratch = Scratch::new("config-service-other-installation");
    let path = dirs_under(scratch.root()).definition(Manager::Systemd);
    let ours = fixed_dirs();
    let base = "/srv/other \"one\" \\ 100% & <it's>";
    let theirs = ServiceDirs::new("/home/a b", base, "/srv/d", "/srv/s").unwrap();
    let moved = ServiceDirs::new("/home/a b", "/home/a b/.config", "/srv/d", "/srv/s").unwrap();
    for manager in [Manager::Systemd, Manager::Launchd] {
        let current = render(manager, Path::new("/bin/norn"), &ours).unwrap();
        let other = render(manager, Path::new("/bin/norn"), &theirs).unwrap();
        assert_eq!(
            classify(other.as_bytes(), &current),
            Found::OtherInstallation {
                config_home: PathBuf::from(base)
            },
            "{manager:?}"
        );
        assert!(
            !Found::OtherInstallation {
                config_home: PathBuf::from(base)
            }
            .is_owned()
        );
        let same_base = render(manager, Path::new("/opt/norn"), &moved).unwrap();
        assert_eq!(
            classify(same_base.as_bytes(), &current),
            Found::Stale { format: 1 },
            "{manager:?}"
        );

        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &other).unwrap();
        let refused = write(&path, &current).unwrap_err();
        assert!(refused.to_string().contains(base), "{refused}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), other);
    }
}

#[test]
fn a_repeated_write_keeps_the_file_and_a_foreign_or_newer_file_is_never_replaced() {
    let scratch = Scratch::new("config-service-write");
    let dirs = dirs_under(scratch.root());
    let path = dirs.definition(Manager::Systemd);
    let unit = render(Manager::Systemd, Path::new("/opt/a b/norn"), &dirs).unwrap();

    assert_eq!(inspect(&path, &unit).unwrap(), Found::Absent);
    assert_eq!(write(&path, &unit).unwrap(), Written::Replaced);
    let first = std::fs::metadata(&path).unwrap();
    assert_eq!(first.mode() & 0o777, 0o644);
    assert_eq!(write(&path, &unit).unwrap(), Written::Unchanged);
    let second = std::fs::metadata(&path).unwrap();
    assert_eq!(
        (first.ino(), first.mtime_nsec()),
        (second.ino(), second.mtime_nsec())
    );

    // A stale definition is replaced by this build's.
    let moved = render(Manager::Systemd, Path::new("/opt/moved/norn"), &dirs).unwrap();
    assert_eq!(write(&path, &moved).unwrap(), Written::Replaced);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), moved);

    // Someone else's file, or a newer build's, stays byte for byte.
    for (bytes, refusal) in [
        (
            "[Service]\nExecStart=/bin/true\n".to_owned(),
            "was not written by norn",
        ),
        (
            unit.replace(&format!("{MARKER} 1"), &format!("{MARKER} 2")),
            "newer than",
        ),
    ] {
        std::fs::write(&path, &bytes).unwrap();
        let refused = write(&path, &unit).unwrap_err();
        assert!(refused.to_string().contains(refusal), "{refused}");
        let refused = remove(&path).unwrap_err();
        assert!(refused.to_string().contains(refusal), "{refused}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bytes);
    }

    // A sibling unit is never touched, and removal takes only norn's file.
    let sibling = path.with_file_name("other.service");
    std::fs::write(&sibling, "[Service]\n").unwrap();
    std::fs::write(&path, &unit).unwrap();
    assert!(remove(&path).unwrap());
    assert!(!remove(&path).unwrap());
    assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "[Service]\n");
    assert_eq!(inspect_format(&path).unwrap(), Found::Absent);
}

#[test]
fn a_link_at_the_definition_name_is_refused_not_followed() {
    let scratch = Scratch::new("config-service-link");
    let dirs = dirs_under(scratch.root());
    let path = dirs.definition(Manager::Launchd);
    let unit = render(Manager::Launchd, Path::new("/opt/norn"), &dirs).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let target = scratch.join("elsewhere.plist");
    std::fs::write(&target, &unit).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(write(&path, &unit).is_err());
    assert!(remove(&path).is_err());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), unit);
}

#[test]
fn the_agent_log_directory_is_created_owner_only() {
    let scratch = Scratch::new("config-service-log");
    let dirs = dirs_under(scratch.root());
    prepare_agent_log(&dirs).unwrap();
    let directory = dirs.agent_log().parent().unwrap().to_path_buf();
    assert_eq!(std::fs::metadata(&directory).unwrap().mode() & 0o777, 0o700);
    prepare_agent_log(&dirs).unwrap();
}
