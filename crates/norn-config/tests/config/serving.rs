//! The regular-file read and lifetime lock at their filesystem seam.

use norn_config::{
    ConfigDirs,
    machine::settings::{ServingSettings, SettingsSource},
};
use norn_testkit::scratch::Scratch;

use crate::tokens::make_fifo;

#[allow(clippy::disallowed_methods)] // Isolated filesystem fixtures.
fn fixture() -> (Scratch, ConfigDirs) {
    let scratch = Scratch::new("serving-config");
    let dirs = ConfigDirs::new(scratch.root(), scratch.root()).unwrap();
    std::fs::create_dir_all(dirs.config_dir()).unwrap();
    (scratch, dirs)
}

#[test]
#[allow(clippy::disallowed_methods)] // Isolated filesystem fixtures.
fn settings_read_handles_absent_explicit_symlink_and_flag_port_resolution() {
    let (_scratch, dirs) = fixture();
    let (s, w) = ServingSettings::read(&dirs, SettingsSource::ChannelDefault, None).unwrap();
    assert_eq!(s, ServingSettings::default());
    assert!(w.iter().all(|w| w.key == "endpoint.port"), "{w:?}");
    assert!(
        ServingSettings::read(
            &dirs,
            SettingsSource::Explicit(&dirs.config_dir().join("missing")),
            None
        )
        .is_err()
    );

    // Explicit file uses the same endpoint resolution as channel default, and
    // symlinks to regular files are followed.
    let target = dirs.config_dir().join("linked");
    std::fs::write(&target, "[endpoint]\nport=12345").unwrap();
    let default_path = dirs.config_dir().join("config.toml");
    std::os::unix::fs::symlink(&target, &default_path).unwrap();
    let (default, _) = ServingSettings::read(&dirs, SettingsSource::ChannelDefault, None).unwrap();
    let (explicit, _) =
        ServingSettings::read(&dirs, SettingsSource::Explicit(&default_path), None).unwrap();
    assert_eq!(default.endpoint.port(), 12345);
    assert_eq!(default.endpoint, explicit.endpoint);

    // Flag port is resolved before the ephemeral-range check.
    std::fs::remove_file(&default_path).unwrap();
    std::fs::write(&default_path, "[endpoint]\nport=65535").unwrap();
    let (settings, warnings) = ServingSettings::read(
        &dirs,
        SettingsSource::ChannelDefault,
        std::num::NonZeroU16::new(12345),
    )
    .unwrap();
    assert_eq!(settings.endpoint.port(), 12345);
    assert!(
        warnings.iter().all(|w| !w.message.contains("65535")),
        "{warnings:?}"
    );

    std::fs::remove_file(&default_path).unwrap();
    let (settings, warnings) = ServingSettings::read(
        &dirs,
        SettingsSource::ChannelDefault,
        std::num::NonZeroU16::new(65535),
    )
    .unwrap();
    assert_eq!(settings.endpoint.port(), 65535);
    assert!(warnings.len() <= 1);
}

#[test]
#[allow(clippy::disallowed_methods)] // Isolated filesystem fixtures.
fn settings_read_refuses_directory_oversized_invalid_utf8_and_dangling_symlink() {
    let (_scratch, dirs) = fixture();
    assert!(
        ServingSettings::read(&dirs, SettingsSource::Explicit(dirs.config_dir()), None).is_err()
    );

    let path = dirs.config_dir().join("config.toml");
    std::fs::write(&path, vec![b' '; 1_048_577]).unwrap();
    assert!(ServingSettings::read(&dirs, SettingsSource::ChannelDefault, None).is_err());

    std::fs::write(&path, [0xff]).unwrap();
    let error = ServingSettings::read(&dirs, SettingsSource::ChannelDefault, None).unwrap_err();
    assert!(error.fix.contains("UTF-8"), "{error}");

    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink("missing", &path).unwrap();
    let error = ServingSettings::read(&dirs, SettingsSource::ChannelDefault, None).unwrap_err();
    assert_eq!(error.path, path);
    assert!(error.fix.contains("symlink"), "{error}");
}

#[test]
#[allow(clippy::disallowed_methods)] // Isolated filesystem fixtures.
fn settings_and_registry_refuse_fifos_without_waiting() {
    let (_scratch, dirs) = fixture();
    let config_path = dirs.config_dir().join("config.toml");
    make_fifo(&config_path);
    assert!(ServingSettings::read(&dirs, SettingsSource::ChannelDefault, None).is_err());

    let registry_path = dirs.config_dir().join("registry.toml");
    make_fifo(&registry_path);
    let dirs_moved = dirs.clone();
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        send.send(
            norn_config::registry::read(&dirs_moved)
                .unwrap_err()
                .to_string(),
        )
        .unwrap();
    });
    let error = recv
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("a FIFO read must not wait for a writer");
    assert!(error.contains("not a regular file"), "{error}");
    assert!(
        error.contains(&registry_path.display().to_string()),
        "{error}"
    );
}

/// Take the channel lock its holder has just dropped. A neighboring test that
/// spawns a process can hold a copy of the dropped descriptor from its fork to
/// its exec, and the lock with it, so the release may show a moment late. A
/// lock still held at the deadline was never released.
fn take_released(dirs: &ConfigDirs) -> norn_config::ChannelLock {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(lock) = norn_config::ChannelLock::try_take(dirs).unwrap() {
            return lock;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the dropped channel lock is still held"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
#[allow(clippy::disallowed_methods)] // Isolated filesystem fixtures.
fn channel_lock_excludes_second_open_detects_replacement_and_refuses_non_regular_files() {
    let (_scratch, dirs) = fixture();
    let lock = norn_config::ChannelLock::try_take(&dirs).unwrap().unwrap();
    assert!(norn_config::ChannelLock::try_take(&dirs).unwrap().is_none());
    assert!(lock.matches_name().unwrap());
    drop(lock);
    drop(take_released(&dirs));
    assert!(
        std::fs::read(dirs.config_dir().join("serve.lock"))
            .unwrap()
            .is_empty()
    );

    // Replacement at the lock path is detected.
    let (_scratch2, dirs2) = fixture();
    let lock = norn_config::ChannelLock::try_take(&dirs2).unwrap().unwrap();
    let replacement = dirs2.config_dir().join("replacement");
    std::fs::write(&replacement, "").unwrap();
    std::fs::rename(replacement, dirs2.config_dir().join("serve.lock")).unwrap();
    assert!(!lock.matches_name().unwrap());
    assert!(
        norn_config::ChannelLock::try_take(&dirs2)
            .unwrap()
            .is_some()
    );

    // Symlink and FIFO at the lock path are refused.
    let (_scratch3, dirs3) = fixture();
    let target = dirs3.config_dir().join("other");
    std::fs::write(&target, "").unwrap();
    std::os::unix::fs::symlink(target, dirs3.config_dir().join("serve.lock")).unwrap();
    assert!(norn_config::ChannelLock::try_take(&dirs3).is_err());

    let (_scratch4, dirs4) = fixture();
    make_fifo(&dirs4.config_dir().join("serve.lock"));
    assert!(norn_config::ChannelLock::try_take(&dirs4).is_err());
}
