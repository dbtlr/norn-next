//! The first-use guard through a real `norn serve` and the installed CLI: a
//! version change reported by `vault status` and `doctor`, a withheld vault
//! refused in its own code, and a transition ledger the host refuses, beside
//! which the host still answers status, doctor and the token verbs.
use super::cli::cli;
use super::*;

/// A build before any this suite runs as.
pub(super) const OLD: &str = "0.0.1+aaaaaaaa";

/// The transition ledger in the fixture's config directory.
pub(super) fn ledger(fixture: &Fixture) -> PathBuf {
    fixture.dirs().config_dir().join("transitions.toml")
}

/// Rewrite the ledger's `activated` builds to `build`, as a host of that
/// build would have left them.
pub(super) fn activated_by(fixture: &Fixture, build: &str) {
    let text = std::fs::read_to_string(ledger(fixture)).unwrap();
    let rewritten = text
        .lines()
        .map(|line| {
            if line.starts_with("activated = ") {
                format!("activated = \"{build}\"")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(ledger(fixture), rewritten + "\n").unwrap();
}

/// A host serving `notes`, attached once so the ledger records it, then
/// stopped.
fn served_once(label: &str) -> (Fixture, PathBuf) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    cli(
        &fixture,
        port,
        &["find", "--vault", "notes", "--format", "json"],
        0,
    );
    assert!(
        std::fs::read_to_string(ledger(&fixture))
            .unwrap()
            .contains("activated = "),
        "the first attach recorded its activation"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
    (fixture, root)
}

fn status_json(fixture: &Fixture, port: u16) -> Value {
    let out = cli(
        fixture,
        port,
        &["vault", "status", "--vault", "notes", "--format", "json"],
        0,
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn refusal_json(out: &norn_testkit::process::Outcome) -> Value {
    serde_json::from_slice(&out.stderr)
        .unwrap_or_else(|_| panic!("not JSON: {}", out.stderr_text()))
}

/// **A version change is reported before and after the attach it guards**:
/// status names the build that last opened the vault before anything
/// attaches, the guarded attach proceeds over a vault this build reads, and
/// the status then carries the `version_transition` advisory and the ledger
/// records this build.
#[test]
fn a_version_change_is_reported_and_the_vault_serves() {
    let (fixture, _root) = served_once("transition-version-change");
    activated_by(&fixture, OLD);
    let port = free_port();
    let (served, _bearer) = fixture.serve_on(port);

    let status = status_json(&fixture, port);
    assert_eq!(status["status"]["transition"]["activated"], OLD, "{status}");
    let human = cli(&fixture, port, &["vault", "status", "--vault", "notes"], 0);
    assert!(human.stdout_text().contains(OLD), "{}", human.stdout_text());

    cli(
        &fixture,
        port,
        &["find", "--vault", "notes", "--format", "json"],
        0,
    );
    let status = status_json(&fixture, port);
    let advisories = status["status"]["advisories"].as_array().unwrap();
    let transition = advisories
        .iter()
        .find(|advisory| advisory["kind"] == "version_transition")
        .unwrap_or_else(|| panic!("no version_transition advisory: {status}"));
    assert_eq!(transition["previous"], OLD);
    assert_eq!(transition["direction"], "downgrade", "{transition}");
    let current = transition["current"].as_str().unwrap().to_string();
    assert_eq!(
        status["status"]["transition"]["activated"],
        current.as_str()
    );
    assert!(
        std::fs::read_to_string(ledger(&fixture))
            .unwrap()
            .contains(&format!("activated = \"{current}\"")),
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **Authored config this build cannot read withholds the vault** under
/// `vault/transition-withheld` (`blocked`), refused to a read with the
/// operator's exit, and named by `doctor` as a parked vault.
#[test]
fn a_blocked_vault_is_withheld_and_named_by_doctor() {
    let (fixture, root) = served_once("transition-blocked");
    activated_by(&fixture, OLD);
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/config.toml"), "engine = 3\n").unwrap();
    let port = free_port();
    let (served, _bearer) = fixture.serve_on(port);

    let refusal = refusal_json(&cli(
        &fixture,
        port,
        &["find", "--vault", "notes", "--format", "json"],
        25,
    ));
    assert_eq!(
        refusal["error"]["code"], "vault/transition-withheld",
        "{refusal}"
    );
    assert_eq!(refusal["error"]["detail"]["withheld"]["kind"], "blocked");
    assert_eq!(
        refusal["error"]["detail"]["withheld"]["findings"][0]["subject"],
        "config"
    );
    let human = cli(&fixture, port, &["find", "--vault", "notes"], 25);
    assert!(
        human.stderr_text().contains("did not open `notes`"),
        "{}",
        human.stderr_text()
    );

    let out = cli(&fixture, port, &["doctor", "--format", "json"], 0);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let attention = report["registry"]["report"]["roll_up"]["attention"]
        .as_array()
        .unwrap();
    assert!(
        attention
            .iter()
            .any(|reason| reason["attention"] == "parked"
                && reason["code"] == "vault/transition-withheld"),
        "{report}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A ledger this build refuses parks every vault** under
/// `host/transition-ledger-refused`, naming the file; the host still starts,
/// and answers status, doctor — which names the ledger as a machine finding —
/// and the token verbs.
#[test]
fn a_refused_ledger_parks_vaults_and_the_host_still_answers() {
    let (fixture, _root) = served_once("transition-refused-ledger");
    std::fs::write(ledger(&fixture), "version = 2\n").unwrap();
    let port = free_port();
    let (served, _bearer) = fixture.serve_on(port);

    let refusal = refusal_json(&cli(
        &fixture,
        port,
        &["find", "--vault", "notes", "--format", "json"],
        25,
    ));
    assert_eq!(
        refusal["error"]["code"], "host/transition-ledger-refused",
        "{refusal}"
    );
    assert_eq!(
        refusal["error"]["detail"]["path"],
        ledger(&fixture).to_str().unwrap()
    );

    let status = status_json(&fixture, port);
    assert_eq!(
        status["status"]["published"]["refusal"]["code"], "host/transition-ledger-refused",
        "{status}"
    );
    let out = cli(&fixture, port, &["doctor", "--format", "json"], 0);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let machine = &report["registry"]["report"]["machine"];
    assert_eq!(machine[0]["subject"], "transition ledger", "{report}");
    assert_eq!(machine[0]["path"], ledger(&fixture).to_str().unwrap());
    let human = cli(&fixture, port, &["doctor"], 0);
    assert!(
        human.stdout_text().contains("transition ledger"),
        "{}",
        human.stdout_text()
    );
    cli(&fixture, port, &["token", "list", "--format", "json"], 0);
    assert_eq!(std::fs::read(ledger(&fixture)).unwrap(), b"version = 2\n");
    assert_eq!(served.terminate().0.code(), Some(0));
}
