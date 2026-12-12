//! The one entry point that reads the process environment, isolated in child
//! processes so no test mutates process-wide variables beside sibling threads.

use std::path::Path;
use std::process::Command;

use norn_config::{Channel, ConfigDirs, ConfigError};

const ENV_CASE: &str = "NORN_TEST_CONFIG_ENV_CASE";

#[test]
fn from_environment_reads_xdg_home_and_refuses_empty() {
    if let Some(case) = std::env::var_os(ENV_CASE) {
        match case.to_str() {
            Some("xdg") => {
                let dirs = ConfigDirs::from_environment().expect("the machine's directories");
                assert_eq!(
                    dirs,
                    ConfigDirs::new("/scratch/config", "/scratch/data").expect("absolute bases")
                );
                assert_eq!(
                    dirs.config_dir(),
                    Path::new("/scratch/config").join(Channel::COMPILED.app_directory())
                );
            }
            Some("home") => {
                let dirs = ConfigDirs::from_environment().expect("the machine's directories");
                assert_eq!(
                    dirs,
                    ConfigDirs::new("/scratch/home/.config", "/scratch/home/.local/share")
                        .expect("absolute bases")
                );
            }
            Some("empty") => {
                let error = ConfigDirs::from_environment().expect_err("nowhere to look");
                assert!(matches!(error, ConfigError::Environment { .. }), "{error}");
            }
            other => panic!("unexpected env case: {other:?}"),
        }
        return;
    }

    let exe = std::env::current_exe().expect("test executable");
    let run = |case: &str, envs: &[(&str, Option<&str>)]| {
        let mut command = Command::new(&exe);
        command
            .args([
                "--exact",
                "environment::from_environment_reads_xdg_home_and_refuses_empty",
            ])
            .env(ENV_CASE, case);
        for &(key, value) in envs {
            match value {
                Some(v) => command.env(key, v),
                None => command.env_remove(key),
            };
        }
        let status = command.status().expect("spawning child test process");
        assert!(status.success(), "env case `{case}` failed with {status}");
    };

    run(
        "xdg",
        &[
            ("XDG_CONFIG_HOME", Some("/scratch/config")),
            ("XDG_DATA_HOME", Some("/scratch/data")),
            ("HOME", Some("/scratch/home")),
        ],
    );
    run(
        "home",
        &[
            ("XDG_CONFIG_HOME", None),
            ("XDG_DATA_HOME", None),
            ("HOME", Some("/scratch/home")),
        ],
    );
    run(
        "empty",
        &[
            ("XDG_CONFIG_HOME", None),
            ("XDG_DATA_HOME", None),
            ("HOME", None),
        ],
    );
}
