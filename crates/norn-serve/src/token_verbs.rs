//! The token commands as the host answers them: `token_add`, `token_list` and
//! `token_revoke`, installation-scoped verbs served on the native wire route
//! and nowhere else.
//!
//! **The host is the one mint site, and `norn-config` the one store.** `token
//! add` draws its 32 bytes from the operating system's random source here, as
//! the first-start mint does (`mint.rs`), and writes them through
//! `norn-config`'s `tokens::mutate`, which holds the token file's lock from the
//! read to the rename. There is no second credential store and no cache: the
//! bearer middleware reads the same file, so a revocation is refused from the
//! next request's check of it, with no restart.
//!
//! **Nothing answered here carries a secret.** A report names a token by its
//! label and its `created` stamp, and `token add`'s names the file the secret
//! is read from. A refusal renders a `norn-config` error, which names a label,
//! a key or a path and never a secret, and the log line a change writes names
//! the label alone.
//!
//! **A revocation that would empty the file is refused.** With no token
//! stored, every request — the next token command included — is refused until
//! a restart mints a new `default`, so removing the last token is refused
//! `token/last-token` rather than locking every client out.
//!
//! **A change whose durability is unconfirmed is a change.** `norn-config`
//! reports `MutationUnconfirmed` once the replacement is renamed into place
//! and only its directory's sync is in doubt: the token is stored (or gone),
//! and answering a refusal would invite a caller to add it again under a
//! label that is now taken. The log carries the warning.

use std::time::UNIX_EPOCH;

use norn_config::machine::tokens::{self, Token, TokenLabel};
use norn_config::{ConfigDirs, ConfigError};
use norn_wire::{
    ErrorDetail, ErrorEnvelope, TokenAddParams, TokenAddReport, TokenEntry, TokenListParams,
    TokenListReport, TokenRevokeParams, TokenRevokeReport,
};

use crate::credentials::{tokens_file, unreadable};
use crate::log::log;
use crate::mint;

/// `token add`: mint 32 bytes and store them under the params' label.
pub(crate) fn add(
    dirs: &ConfigDirs,
    params: &TokenAddParams,
) -> Result<TokenAddReport, ErrorEnvelope> {
    let secret = mint::random_secret().map_err(|error| {
        unwritable(format!(
            "the operating system's random source refused the new token's bytes: {error}"
        ))
    })?;
    add_secret(dirs, &params.label, &secret)
}

/// [`add`] with the secret already drawn: the seam this module's tests store
/// a known secret through.
fn add_secret(
    dirs: &ConfigDirs,
    label: &TokenLabel,
    secret: &[u8],
) -> Result<TokenAddReport, ErrorEnvelope> {
    let file = tokens_file(dirs);
    let stored = tokens::mutate(dirs, |held| {
        held.add(label, secret)?;
        Ok(held.get(label).map(entry))
    });
    let (stored, warning) = match stored {
        Ok(stored) => (stored, String::new()),
        Err(ConfigError::DuplicateLabel { .. }) => {
            return Err(ErrorEnvelope::new(
                format!("a token labelled \"{label}\" is already stored, so none was minted"),
                ErrorDetail::token_label_taken(label.clone()),
            ));
        }
        Err(error @ ConfigError::MutationUnconfirmed { .. }) => {
            let stored = tokens::read(dirs)
                .map_err(|error| refused_by_file(&file, "reading the token file back", &error))?
                .get(label)
                .map(entry);
            (stored, format!("; warning: {error}"))
        }
        Err(error) => return Err(refused_by_file(&file, "storing the new token", &error)),
    };
    let Some(token) = stored else {
        return Err(unwritable(format!(
            "the token file does not hold the `{label}` token after storing it"
        )));
    };
    log(format_args!(
        "minted the `{label}` token into {file}{warning}"
    ));
    Ok(TokenAddReport::new(token, file))
}

/// `token list`: every stored token, by label.
pub(crate) fn list(
    dirs: &ConfigDirs,
    _params: &TokenListParams,
) -> Result<TokenListReport, ErrorEnvelope> {
    let held = tokens::read(dirs)
        .map_err(|error| refused_by_file(&tokens_file(dirs), "reading the token file", &error))?;
    Ok(TokenListReport::new(held.all().map(entry)))
}

/// `token revoke`: remove the token stored under the params' label, unless it
/// is the only one. Both refusals are decided under the token file's lock and
/// leave the file as it stood: a refusal from `mutate`'s closure writes
/// nothing, where an `Ok` would write back the host's rendering of the file.
pub(crate) fn revoke(
    dirs: &ConfigDirs,
    params: &TokenRevokeParams,
) -> Result<TokenRevokeReport, ErrorEnvelope> {
    let label = &params.label;
    let outcome = tokens::mutate(dirs, |held| {
        if held.get(label).is_none() {
            return Err(ConfigError::UnknownLabel {
                label: label.to_string(),
            });
        }
        if held.labels().count() == 1 {
            return Err(ConfigError::LastToken {
                label: label.to_string(),
            });
        }
        held.remove(label);
        Ok(())
    });
    let file = tokens_file(dirs);
    match outcome {
        Ok(()) => log(format_args!("revoked the `{label}` token in {file}")),
        Err(error @ ConfigError::MutationUnconfirmed { .. }) => log(format_args!(
            "revoked the `{label}` token in {file}; warning: {error}"
        )),
        Err(ConfigError::UnknownLabel { .. }) => {
            return Err(ErrorEnvelope::new(
                format!("no token labelled \"{label}\" is stored, so nothing was revoked"),
                ErrorDetail::token_unknown_label(label.clone()),
            ));
        }
        Err(ConfigError::LastToken { .. }) => {
            return Err(ErrorEnvelope::new(
                format!(
                    "\"{label}\" is the only stored token, and revoking it would refuse every \
                     client; add another token first"
                ),
                ErrorDetail::token_last_token(label.clone()),
            ));
        }
        Err(error) => return Err(refused_by_file(&file, "removing the token", &error)),
    }
    Ok(TokenRevokeReport::new(label.clone()))
}

/// A stored token as a report names it: its label and stamp, never its bytes.
fn entry(token: &Token) -> TokenEntry {
    let created = token
        .created()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    TokenEntry::new(token.label().clone(), created)
}

/// `token/file-unwritable` for `error`, met on `file` while `act`. The message
/// is all the human view shows, so it names the file, the cause and the fix,
/// as the host's start does for a token file that does not read.
fn refused_by_file(file: &str, act: &str, error: &ConfigError) -> ErrorEnvelope {
    ErrorEnvelope::new(
        format!(
            "{act} failed, so no token changed: {}",
            unreadable(file, error)
        ),
        ErrorDetail::token_file_unwritable(format!("{act} failed: {error}")),
    )
}

fn unwritable(detail: String) -> ErrorEnvelope {
    ErrorEnvelope::new(
        "the token file could not be read or written, so the token change was not made",
        ErrorDetail::token_file_unwritable(detail),
    )
}

#[cfg(test)]
mod tests {
    use norn_testkit::scratch::Scratch;
    use norn_wire::{FaultClass, ReasonCode};

    use super::*;

    #[allow(clippy::disallowed_methods)] // Harness scaffolding: the bases a case's state lives under.
    fn dirs(scratch: &Scratch) -> ConfigDirs {
        std::fs::create_dir_all(scratch.join("config")).expect("a config base");
        ConfigDirs::new(scratch.join("config"), scratch.join("data")).expect("absolute bases")
    }

    fn label(text: &str) -> TokenLabel {
        TokenLabel::new(text).unwrap()
    }

    fn labels(dirs: &ConfigDirs) -> Vec<String> {
        tokens::read(dirs)
            .unwrap()
            .labels()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn add_list_and_revoke_round_trip_through_the_token_file() {
        let scratch = Scratch::new("norn-serve-token-verbs");
        let dirs = dirs(&scratch);
        let added = add(&dirs, &TokenAddParams::new(label("default"))).unwrap();
        assert_eq!(added.token.label, label("default"));
        assert_eq!(added.tokens_file, tokens_file(&dirs));
        let laptop = add(&dirs, &TokenAddParams::new(label("laptop"))).unwrap();
        assert_eq!(
            tokens::read(&dirs)
                .unwrap()
                .get(&label("laptop"))
                .unwrap()
                .secret()
                .len(),
            mint::SECRET_BYTES
        );

        let listed = list(&dirs, &TokenListParams::new()).unwrap();
        assert_eq!(listed.tokens, [added.token, laptop.token]);

        let revoked = revoke(&dirs, &TokenRevokeParams::new(label("laptop"))).unwrap();
        assert_eq!(revoked.label, label("laptop"));
        assert_eq!(labels(&dirs), ["default"]);
    }

    #[test]
    fn a_taken_label_a_missing_label_and_the_last_token_are_typed_refusals() {
        let scratch = Scratch::new("norn-serve-token-refusals");
        let dirs = dirs(&scratch);
        add_secret(&dirs, &label("default"), b"first").unwrap();

        let taken = add(&dirs, &TokenAddParams::new(label("default"))).unwrap_err();
        assert_eq!(*taken.code(), ReasonCode::TokenLabelTaken);
        assert_eq!(taken.fault_class(), FaultClass::Conflict);
        assert_eq!(
            tokens::read(&dirs)
                .unwrap()
                .get(&label("default"))
                .unwrap()
                .secret(),
            b"first",
            "a refused add leaves the stored token as it was"
        );

        let missing = revoke(&dirs, &TokenRevokeParams::new(label("laptop"))).unwrap_err();
        assert_eq!(*missing.code(), ReasonCode::TokenUnknownLabel);
        assert_eq!(missing.fault_class(), FaultClass::Missing);

        let last = revoke(&dirs, &TokenRevokeParams::new(label("default"))).unwrap_err();
        assert_eq!(*last.code(), ReasonCode::TokenLastToken);
        assert_eq!(last.fault_class(), FaultClass::Conflict);
        assert_eq!(labels(&dirs), ["default"]);
    }

    /// The token file's bytes and inode, so a test can tell an untouched file
    /// from one replaced with a re-rendering of itself.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: inspecting the token file.
    fn as_it_stands(dirs: &ConfigDirs) -> (Vec<u8>, u64) {
        use std::os::unix::fs::MetadataExt;
        let file = dirs.config_dir().join("tokens.toml");
        (
            std::fs::read(&file).unwrap(),
            std::fs::metadata(&file).unwrap().ino(),
        )
    }

    /// A refused add or revoke leaves a hand-edited token file — a comment
    /// the host's rendering would drop — byte for byte and inode for inode as
    /// it stood, and refuses with its own code in a directory that cannot be
    /// written.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: hand-editing the token file.
    fn a_refused_add_or_revoke_leaves_a_hand_edited_file_as_it_stood() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("norn-serve-token-refusal-untouched");
        let dirs = dirs(&scratch);
        add_secret(&dirs, &label("default"), b"first").unwrap();
        let file = dirs.config_dir().join("tokens.toml");
        let mut text = std::fs::read_to_string(&file).unwrap();
        text.push_str("\n# Agent on the build box, rotated quarterly.\n");
        std::fs::write(&file, text).unwrap();
        let before = as_it_stands(&dirs);

        let refused = |verb: &str| match verb {
            "add default" => add(&dirs, &TokenAddParams::new(label("default"))).unwrap_err(),
            "revoke nope" => revoke(&dirs, &TokenRevokeParams::new(label("nope"))).unwrap_err(),
            _ => revoke(&dirs, &TokenRevokeParams::new(label("default"))).unwrap_err(),
        };
        let cases = [
            ("add default", ReasonCode::TokenLabelTaken),
            ("revoke nope", ReasonCode::TokenUnknownLabel),
            ("revoke default", ReasonCode::TokenLastToken),
        ];
        for (verb, code) in &cases {
            let refusal = refused(verb);
            assert_eq!(refusal.code(), code, "{verb}: {}", refusal.message());
            assert_eq!(as_it_stands(&dirs), before, "{verb} rewrote the file");
        }

        let config = dirs.config_dir().to_path_buf();
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o500)).unwrap();
        let unwritable: Vec<_> = cases.iter().map(|(verb, _)| refused(verb)).collect();
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o700)).unwrap();
        for ((verb, code), refusal) in cases.iter().zip(unwritable) {
            assert_eq!(
                refusal.code(),
                code,
                "{verb} in an unwritable directory: {}",
                refusal.message()
            );
        }
        assert_eq!(as_it_stands(&dirs), before);
    }

    /// A token file refusal's message, which the human view shows alone,
    /// names the file and the cause, and claims no change for a read.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: damaging the config directory.
    fn an_unwritable_refusal_names_the_file_and_the_cause() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("norn-serve-token-unwritable-message");
        let dirs = dirs(&scratch);
        add_secret(&dirs, &label("default"), b"\x5e\xc2").unwrap();
        add_secret(&dirs, &label("laptop"), b"\x5e\xc3").unwrap();
        let file = tokens_file(&dirs);

        let config = dirs.config_dir().to_path_buf();
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o500)).unwrap();
        let changes = [
            add(&dirs, &TokenAddParams::new(label("d"))).unwrap_err(),
            revoke(&dirs, &TokenRevokeParams::new(label("laptop"))).unwrap_err(),
        ];
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o700)).unwrap();
        for refused in changes {
            assert_eq!(*refused.code(), ReasonCode::TokenFileUnwritable);
            let message = refused.message();
            assert!(message.contains(&file), "{message}");
            assert!(message.contains("Permission denied"), "{message}");
        }

        std::fs::set_permissions(
            dirs.config_dir().join("tokens.toml"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let listed = list(&dirs, &TokenListParams::new()).unwrap_err();
        let message = listed.message();
        assert!(message.contains(&file), "{message}");
        assert!(message.contains("0644"), "{message}");
        assert!(!message.contains("change was not made"), "{message}");
        assert!(!message.contains("5ec2"), "{message}");
    }

    /// No answer carries the secret it stored, whatever it is rendered as.
    #[test]
    fn no_report_or_refusal_carries_a_secret() {
        let scratch = Scratch::new("norn-serve-token-secrets");
        let dirs = dirs(&scratch);
        let added = add_secret(&dirs, &label("default"), b"\x5e\xc2\xe7").unwrap();
        let secret = norn_wire::hex::encode(b"\x5e\xc2\xe7");
        let texts = [
            serde_json::to_string(&added).unwrap(),
            format!("{added:?}"),
            serde_json::to_string(&list(&dirs, &TokenListParams::new()).unwrap()).unwrap(),
            serde_json::to_string(&add(&dirs, &TokenAddParams::new(label("default"))).unwrap_err())
                .unwrap(),
            serde_json::to_string(
                &revoke(&dirs, &TokenRevokeParams::new(label("default"))).unwrap_err(),
            )
            .unwrap(),
        ];
        for text in texts {
            assert!(!text.contains(&secret), "{text}");
        }
    }

    /// A token file that does not read refuses each verb as unwritable, and
    /// the refusal names the file, not what it holds.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: damaging the token file.
    fn an_unreadable_token_file_is_refused_as_unwritable() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("norn-serve-token-unreadable");
        let dirs = dirs(&scratch);
        add_secret(&dirs, &label("default"), b"\x5e\xc2").unwrap();
        let file = dirs.config_dir().join("tokens.toml");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        for refused in [
            list(&dirs, &TokenListParams::new()).unwrap_err(),
            add(&dirs, &TokenAddParams::new(label("laptop"))).unwrap_err(),
            revoke(&dirs, &TokenRevokeParams::new(label("default"))).unwrap_err(),
        ] {
            assert_eq!(*refused.code(), ReasonCode::TokenFileUnwritable);
            assert_eq!(refused.fault_class(), FaultClass::Operator);
            let text = serde_json::to_string(&refused).unwrap();
            assert!(!text.contains("5ec2"), "{text}");
        }
    }
}
