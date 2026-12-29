//! The token commands through the installed CLI against a disposable host,
//! its configuration, data and state isolated by the sandbox's XDG
//! directories: add, list and revoke round trips, a new token authenticating
//! a real request until it is revoked with no restart, the typed refusals,
//! and no secret in any output, diagnostic or log.
use super::cli::cli;
use super::*;
use norn_config::machine::tokens::{self, TokenLabel};
use norn_testkit::process::Outcome;
#[cfg(target_os = "linux")]
use norn_testkit::process::{Run, RunStatus};

fn label(text: &str) -> TokenLabel {
    TokenLabel::new(text).unwrap()
}

fn labels(fixture: &Fixture) -> Vec<String> {
    tokens::read(&fixture.dirs())
        .unwrap()
        .labels()
        .map(ToString::to_string)
        .collect()
}

/// Every stored secret, as a bearer spells it.
fn secrets(fixture: &Fixture) -> Vec<String> {
    tokens::read(&fixture.dirs())
        .unwrap()
        .all()
        .map(|token| norn_wire::hex::encode(token.secret()))
        .collect()
}

fn json_out(out: &Outcome) -> Value {
    assert!(out.stderr.is_empty(), "{}", out.stderr_text());
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("not JSON: {}", out.stdout_text()))
}

/// The one JSON line a machine-format failure writes to stderr.
fn json_err(out: &Outcome) -> Value {
    assert!(out.stdout.is_empty(), "{}", out.stdout_text());
    assert_eq!(
        out.stderr_text().lines().count(),
        1,
        "{}",
        out.stderr_text()
    );
    serde_json::from_slice(&out.stderr).unwrap()
}

/// Nothing `out` wrote holds any of `secrets`.
fn assert_no_secret(out: &Outcome, secrets: &[String]) {
    for secret in secrets {
        assert!(
            !out.stdout_text().contains(secret) && !out.stderr_text().contains(secret),
            "a secret reached the output: {} {}",
            out.stdout_text(),
            out.stderr_text()
        );
    }
}

/// An authenticated wire request behind `bearer`: the token list.
fn listed_with(port: u16, bearer: &str) -> Reply {
    exchange(port, "POST", "/v1/wire/token_list", Some(bearer), b"{}")
}

#[test]
fn token_commands_add_list_and_revoke_and_a_revocation_holds_from_the_next_request() {
    let (fixture, served, port, bearer) = host("cli-token-round-trip", "");
    assert_eq!(labels(&fixture), ["default"]);

    // Add: the report names the token and the file, never the bytes.
    let out = cli(
        &fixture,
        port,
        &["token", "add", "laptop", "--format", "json"],
        0,
    );
    let added = json_out(&out);
    assert_eq!(added["token"]["label"], "laptop");
    assert!(added["token"]["created"].as_u64().is_some(), "{added}");
    assert_eq!(
        added["tokens_file"],
        fixture.tokens_file().to_str().unwrap(),
        "{added}"
    );
    assert_eq!(labels(&fixture), ["default", "laptop"]);
    let laptop = fixture.bearer(&label("laptop"));
    assert_eq!(laptop.len(), 64, "a minted token is 32 bytes");
    assert_no_secret(&out, &secrets(&fixture));

    // The human view says where the secret is, under the table it is in.
    let out = cli(&fixture, port, &["token", "add", "ci.runner"], 0);
    let shown = out.stdout_text();
    assert!(
        shown.contains("Added token \"ci.runner\"")
            && shown.contains(fixture.tokens_file().to_str().unwrap())
            && shown.contains("[tokens.\"ci.runner\"]"),
        "{shown}"
    );
    assert_no_secret(&out, &secrets(&fixture));

    // The new credential authenticates an actual request.
    assert_eq!(listed_with(port, &laptop).status, 200);

    // List: the native report, by label, in every format, with no secret.
    let native = json_of(&listed_with(port, &bearer));
    let out = cli(&fixture, port, &["token", "list", "--format", "json"], 0);
    let listed = json_out(&out);
    assert_eq!(listed, native);
    let names: Vec<&str> = listed["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|token| token["label"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["ci.runner", "default", "laptop"]);
    for entry in listed["tokens"].as_array().unwrap() {
        let keys: BTreeSet<&str> = entry
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, BTreeSet::from(["created", "label"]), "{entry}");
    }
    assert_no_secret(&out, &secrets(&fixture));
    let out = cli(&fixture, port, &["token", "list", "--format", "jsonl"], 0);
    assert_eq!(
        out.stdout_text().lines().count(),
        1,
        "{}",
        out.stdout_text()
    );
    assert_no_secret(&out, &secrets(&fixture));
    // The human view is a record for each token, and `table` a grid of them.
    let out = cli(&fixture, port, &["token", "list"], 0);
    let shown = out.stdout_text();
    assert!(
        shown.starts_with("label    ci.runner\ncreated  ")
            && shown.contains(" UTC\n\nlabel    default\n")
            && shown.contains(" UTC\n\nlabel    laptop\n")
            && shown.ends_with(" UTC\n\n3 records\n"),
        "{shown}"
    );
    assert_no_secret(&out, &secrets(&fixture));
    let out = cli(&fixture, port, &["token", "list", "--format", "table"], 0);
    let shown = out.stdout_text();
    assert!(
        shown.contains("Label") && shown.contains("laptop") && !shown.contains("records"),
        "{shown}"
    );
    assert_no_secret(&out, &secrets(&fixture));

    // Revoke: the next request presenting the token is refused, with no
    // restart; the others still serve.
    let every_secret = secrets(&fixture);
    let out = cli(
        &fixture,
        port,
        &["token", "revoke", "laptop", "--format", "json"],
        0,
    );
    assert_eq!(json_out(&out), json!({"label": "laptop"}));
    assert_no_secret(&out, &every_secret);
    let refused = listed_with(port, &laptop);
    assert_eq!(refused.status, 401, "{}", refused.body_text());
    assert_eq!(refused.code(), "serve/unauthorized");
    assert_eq!(listed_with(port, &bearer).status, 200);
    let out = cli(&fixture, port, &["token", "revoke", "ci.runner"], 0);
    assert!(
        out.stdout_text().contains("Revoked token \"ci.runner\""),
        "{}",
        out.stdout_text()
    );
    assert_eq!(labels(&fixture), ["default"]);

    // The host's log never carried a secret, the revoked ones included.
    let (status, lines) = served.terminate();
    assert_eq!(status.code(), Some(0), "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|line| line.contains("minted the `laptop` token")),
        "{lines:?}"
    );
    for line in &lines {
        for secret in &every_secret {
            assert!(!line.contains(secret), "a secret reached the log: {line}");
        }
    }
}

#[test]
fn token_refusals_are_typed_with_their_class_and_exit() {
    let (fixture, served, port, _) = host("cli-token-refusals", "");
    let every_secret = secrets(&fixture);

    // A taken label is the host's conflict (22), and the file is unchanged.
    let out = cli(
        &fixture,
        port,
        &["token", "add", "default", "--format", "json"],
        22,
    );
    let refusal = json_err(&out);
    assert_eq!(refusal["class"], "conflict");
    assert_eq!(refusal["error"]["code"], "token/label-taken");
    assert_eq!(refusal["error"]["detail"]["label"], "default");
    assert_eq!(secrets(&fixture), every_secret);
    let human = cli(&fixture, port, &["token", "add", "default"], 22).stderr_text();
    assert!(
        human.contains(&format!("norn --port {port} token revoke default")),
        "{human}"
    );

    // A missing label is the host's missing (21).
    let out = cli(
        &fixture,
        port,
        &["token", "revoke", "laptop", "--format", "json"],
        21,
    );
    let refusal = json_err(&out);
    assert_eq!(refusal["class"], "missing");
    assert_eq!(refusal["error"]["code"], "token/unknown-label");
    assert_eq!(refusal["error"]["detail"]["label"], "laptop");
    let human = cli(&fixture, port, &["token", "revoke", "laptop"], 21).stderr_text();
    assert!(
        human.contains(&format!("norn --port {port} token list")),
        "{human}"
    );

    // The last token cannot be revoked: that would refuse every client.
    let out = cli(
        &fixture,
        port,
        &["token", "revoke", "default", "--format", "json"],
        22,
    );
    let refusal = json_err(&out);
    assert_eq!(refusal["class"], "conflict");
    assert_eq!(refusal["error"]["code"], "token/last-token");
    assert_eq!(labels(&fixture), ["default"]);

    // A label outside the grammar and a vault selection are refused locally
    // (2), before anything is sent.
    for args in [
        &["token", "add", "My Laptop", "--format", "json"][..],
        &["token", "revoke", "-x", "--format", "json"][..],
        &["--vault", "notes", "token", "list", "--format", "json"][..],
        &["token", "add", "--format", "json"][..],
    ] {
        let out = cli(&fixture, port, args, 2);
        assert_eq!(json_err(&out)["error"]["exitCode"], 2, "{args:?}");
    }
    assert_eq!(labels(&fixture), ["default"]);

    let (status, lines) = served.terminate();
    assert_eq!(status.code(), Some(0), "{lines:?}");
    for line in &lines {
        assert!(
            !line.contains(&every_secret[0]),
            "a secret reached the log: {line}"
        );
    }
}

/// Help orients and teaches without a host: nothing listens on the port, and
/// none is launched.
#[test]
fn token_help_reads_no_vault_and_starts_no_host() {
    let fixture = Fixture::new("cli-token-help");
    let port = free_port();
    for args in [
        &["token", "-h"][..],
        &["token", "--help"][..],
        &["token", "add", "-h"][..],
        &["token", "add", "--help"][..],
        &["token", "list", "--help"][..],
        &["token", "revoke", "--help"][..],
    ] {
        let out = cli(&fixture, port, args, 0);
        assert!(!out.stdout_text().is_empty(), "{args:?}");
    }
    let long = cli(&fixture, port, &["token", "add", "--help"], 0).stdout_text();
    assert!(long.contains("token add laptop"), "{long}");
    assert!(long.contains("token file"), "{long}");
    assert!(!fixture.tokens_file().exists(), "help minted a token");
}

/// **A token change the host's drain cuts off is checked with `token list`,
/// never sent again blind.** The test holds the token file's lock, so the
/// change waits inside its write; a stop with a one-second drain bound then
/// answers `serve/outcome-unknown` (7), and the human diagnostic names the
/// read that shows whether the change landed.
#[cfg(target_os = "linux")]
#[test]
fn a_token_change_cut_off_by_the_drain_is_checked_with_token_list() {
    for (name, args) in [
        ("cli-token-drain-add", &["token", "add", "laptop"][..]),
        (
            "cli-token-drain-revoke",
            &["token", "revoke", "default"][..],
        ),
    ] {
        let (fixture, mut served, port, _) = host(name, "[serve]\ndrain_bound = \"1s\"\n");
        let lock = fixture.config_dir().join(".tokens.toml.lock");
        let held = support::hold_file_lock(&lock);
        let out = std::thread::scope(|scope| {
            let pending = scope.spawn(|| cli(&fixture, port, args, 7));
            support::wait_for_file_lock(&served, &lock);
            served.send(libc::SIGTERM);
            pending.join().unwrap()
        });
        let human = out.stderr_text();
        assert!(human.contains("token list"), "{args:?}: {human}");
        assert!(
            !human.contains("send the request again") && !human.contains("send it again"),
            "{args:?}: {human}"
        );
        drop(held);
        assert_eq!(
            served
                .wait_within(std::time::Duration::from_secs(15))
                .0
                .code(),
            Some(0)
        );
    }
}

/// **A token change whose answer never arrives is an unknown outcome (7),
/// and is not sent again.** The test holds the token file's lock, so the
/// host's `token add` waits inside its write after the request was sent; the
/// client's `--timeout` ends first. Once the lock is let go the host finishes
/// that one add and logs one mint; under the `counters` feature the host
/// counts exactly one dispatch for the whole invocation.
#[cfg(target_os = "linux")]
#[test]
fn a_token_change_past_its_deadline_exits_7_and_is_not_replayed() {
    let (fixture, mut served, port, bearer) = host("cli-token-unknown", "");
    let lock = fixture.config_dir().join(".tokens.toml.lock");
    #[cfg(feature = "counters")]
    let before = counted::counters(port, &bearer);
    let gate = support::hold_file_lock(&lock);
    let run = Run::new(&fixture.sandbox, &fixture.binary)
        .args([
            "--port",
            &port.to_string(),
            "--timeout",
            "2s",
            "token",
            "add",
            "laptop",
        ])
        .deadline(std::time::Duration::from_secs(30));
    let out = std::thread::scope(|scope| {
        let job = scope.spawn(|| run.wait().unwrap());
        support::wait_for_file_lock(&served, &lock);
        job.join().unwrap()
    });
    assert_eq!(out.status, RunStatus::Exited(7), "{}", out.stderr_text());
    let shown = format!("{}{}", out.stdout_text(), out.stderr_text());
    assert!(
        shown.contains("may have taken effect")
            && shown.contains(&format!(
                "norn --port {port} token list before asking again"
            )),
        "{shown}"
    );
    drop(gate);
    served.line_starting("minted the `laptop` token");
    assert_eq!(labels(&fixture), ["default", "laptop"]);
    #[cfg(feature = "counters")]
    assert_eq!(
        counted::delta(
            &before,
            &counted::counters(port, &bearer),
            "serve.dispatches"
        ),
        1,
        "the add was sent again"
    );
    #[cfg(not(feature = "counters"))]
    let _ = bearer;
    let (status, lines) = served.terminate();
    assert_eq!(status.code(), Some(0), "{lines:?}");
    let minted = lines
        .iter()
        .filter(|line| line.contains("minted the `laptop` token"))
        .count();
    assert_eq!(minted, 1, "{lines:?}");
}
