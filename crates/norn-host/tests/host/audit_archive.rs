//! **What a vault's history becomes once its registration goes**, over real
//! vaults and hosts: the archive an unregistration leaves, the deletion of old
//! records in the background, and a purge, each with a host that dies at every
//! step. At each boundary the notes, the control files, the registry file and
//! every other history are compared byte for byte.
//!
//! Every purge here is of a history the case made in its own sandbox
//! ([`purge`] asserts it).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use norn_config::registry::{AuditDetail, AuditMaxAge};
use norn_testkit::process::{Run, RunStatus};
use norn_wire::{
    ArchiveContents, ArchivedHistory, AuditArchive, AuditArchivesParams, AuditPurgeParams,
    AuditPurgeRefusal, AuditPurgeReport, ErrorDetail, ErrorEnvelope, HistoryId, RegisterParams,
    RegistrationTarget, UnregisterParams, VaultChange, VaultName, VaultRoot, VaultSetAuditParams,
};

use crate::attach;
use crate::audit::{applied, files, records, setting, settings};
use crate::audit_recovery::{Files, Site, other, recover, write};

const CHILD: &str = "NORN_ARCHIVE_CRASH_CHILD";
const ROOT: &str = "NORN_ARCHIVE_CRASH_ROOT";
const ASK: &str = "NORN_ARCHIVE_CRASH_ASK";

impl Site {
    /// Both vaults, the registry file, and every history but `id` with what
    /// stands beside it.
    fn all_but(&self, id: &HistoryId) -> (Files, Vec<u8>) {
        let mut found: Files = files(self.vault.path());
        found.extend(files(&self.work));
        found.extend(
            files(&self.vault.dirs().audit_dir())
                .into_iter()
                .filter(|(path, _)| !path.to_string_lossy().contains(id.as_str())),
        );
        (found, self.registry())
    }

    fn change_settings(&self, days: Option<i64>, detail: AuditDetail) {
        norn_config::registry::mutate(&self.vault.dirs(), |registry| {
            let mut settings = registry.audit(self.vault.name()).expect("an entry");
            settings.max_age_days = days.map(|days| AuditMaxAge::new(days).unwrap());
            settings.detail = detail;
            registry.set_audit(self.vault.name(), settings);
            Ok(())
        })
        .unwrap();
    }

    /// Make every record of the closed history `id` three days old, and add
    /// `more` like the first.
    fn age(&self, id: &HistoryId, more: usize) {
        let file = self.vault.dirs().history_dir(id).join("history.sqlite3");
        let norn_db::Attempt::Connected(connection) = norn_db::connect(&file).unwrap() else {
            panic!("the history does not open");
        };
        connection
            .execute_batch(&format!(
                "BEGIN;
                 WITH RECURSIVE c (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < {more})
                   INSERT INTO entries (at_ms) SELECT 0 FROM c WHERE {more} > 0;
                 INSERT INTO records SELECT e.position, randomblob(16), r.ended_ms, r.command,
                        r.forced, r.root, r.build, r.detail, r.outcome, r.cause, r.skipped,
                        r.folders_made, r.folders_removed, r.observed_ms, r.approval
                   FROM entries e, (SELECT * FROM records LIMIT 1) r
                  WHERE e.mark IS NULL AND e.position NOT IN (SELECT position FROM records);
                 UPDATE entries SET at_ms =
                   (CAST(strftime('%s', 'now') AS INTEGER) - 3 * 86400) * 1000;
                 COMMIT;"
            ))
            .unwrap();
    }

    /// Whether no record of `id` is older than two days. It opens nothing to
    /// write, as a host may be at work on it.
    fn young(&self, id: &HistoryId) -> bool {
        use norn_store::audit::{Expirable, Governing, History};
        let file = self.vault.dirs().history_dir(id).join("history.sqlite3");
        let limit = Governing::Registration(AuditMaxAge::new(2).ok());
        matches!(
            History::expirable_at_rest(&file, id, limit, std::time::SystemTime::now()),
            Ok(Expirable::NoneNow)
        )
    }

    fn count(&self, id: &HistoryId) -> i64 {
        let file = self.vault.dirs().history_dir(id).join("history.sqlite3");
        let norn_db::Attempt::Connected(connection) = norn_db::connect(&file).unwrap() else {
            panic!("the history does not open");
        };
        connection
            .query_row("SELECT count(*) FROM records", [], |row| row.get(0))
            .unwrap()
    }
}

fn by_name(name: &VaultName) -> RegistrationTarget {
    RegistrationTarget::Name(name.clone())
}

fn unregister(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    keep_state: bool,
) -> Result<ArchivedHistory, ErrorEnvelope> {
    let mut params = UnregisterParams::selected(by_name(vault.name()));
    params.keep_state = keep_state;
    crate::audit::past_spawns(|| host.vault_unregister(&params))
        .map(|report| report.archived.expect("a history was archived"))
}

fn archives(host: &attach::ServingHost) -> Vec<AuditArchive> {
    host.audit_archives(&AuditArchivesParams::new())
        .unwrap()
        .archives
}

#[allow(clippy::result_large_err)] // The refusal is what most cases look at.
fn purge(
    host: &attach::ServingHost,
    site: &Site,
    history: &HistoryId,
    approve: Option<&str>,
) -> Result<AuditPurgeReport, AuditPurgeRefusal> {
    let own = std::fs::canonicalize(site.sandbox.root()).unwrap();
    let place = std::fs::canonicalize(site.vault.dirs().audit_dir()).unwrap();
    assert!(place.starts_with(own), "{place:?} is not this case's own");
    let params = AuditPurgeParams::new(history.clone(), approve.map(str::to_owned));
    host.audit_purge(&params)
        .map_err(|refused| match refused.detail() {
            ErrorDetail::AuditPurgeRefused { refused, .. } => refused.clone(),
            other => panic!("{other:?}"),
        })
}

fn token(refused: Result<AuditPurgeReport, AuditPurgeRefusal>) -> String {
    match refused {
        Err(AuditPurgeRefusal::Unapproved { approval, .. }) => approval,
        other => panic!("{other:?}"),
    }
}

fn eventually(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !holds() {
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn of(id: &HistoryId, site: &Site) -> BTreeMap<PathBuf, Vec<u8>> {
    site.of_history(id)
}

/// The child: do what it is asked, and die where the environment says.
#[test]
fn archive_crash_child() {
    let Some(root) = std::env::var_os(CHILD) else {
        return;
    };
    let root = attach::accepted_harness_root(&root, ROOT);
    let vault = attach::Vault::adopt(&root).unmeasured();
    let ask = std::env::var(ASK).expect("what to do");
    let host = vault.host();
    match ask.split_once(' ') {
        Some(("purge", history)) => {
            let history = HistoryId::new(history).unwrap();
            let asked =
                |approve| host.audit_purge(&AuditPurgeParams::new(history.clone(), approve));
            let refused = asked(None).unwrap_err();
            let ErrorDetail::AuditPurgeRefused {
                refused: AuditPurgeRefusal::Unapproved { approval, .. },
                ..
            } = refused.detail()
            else {
                panic!("{refused:?}");
            };
            asked(Some(approval.clone())).unwrap();
        }
        Some(("unregister", keep)) => {
            unregister(&host, &vault, keep == "keep").unwrap();
        }
        // A host that starts looks for old records by itself.
        _ => std::thread::sleep(Duration::from_secs(50)),
    }
}

fn dies_at(site: &Site, ask: &str, step: &str) {
    let root = site.sandbox.work_dir().join("attached");
    let token = attach::issue_harness_token(&root);
    let output = Run::new(
        &site.sandbox,
        std::env::current_exe().expect("this test binary"),
    )
    .arg("--exact")
    .arg("audit_archive::archive_crash_child")
    .arg("--nocapture")
    .env(CHILD, &root)
    .env(ROOT, token)
    .env(ASK, ask)
    .env("NORN_AUDIT_STOP_AT", step)
    .deadline(Duration::from_secs(60))
    .wait()
    .expect("the child runs");
    assert!(
        matches!(output.status, RunStatus::Signaled(_)),
        "{ask} {step}: {:?}\n{}",
        output.status,
        output.stderr_text()
    );
}

/// **A host killed at any step of an unregistration leaves the vault
/// registered, or an archive that lacks nothing**, with and without the
/// derived state kept, and the rest can be asked for again.
#[test]
fn an_unregistration_killed_at_any_step_is_finished() {
    let steps = ["unregister-caught-up", "unregister-saved", "unregistered"];
    std::thread::scope(|scope| {
        for (index, step) in steps.into_iter().enumerate() {
            scope.spawn(move || {
                let keep = index % 2 == 0;
                let site = Site::new(&format!("unregister-killed-{step}"));
                site.change_settings(Some(30), AuditDetail::Metadata);
                let id = site.history();
                let (before, registry) = site.all_but(&id);
                let ask = if keep {
                    "unregister keep"
                } else {
                    "unregister discard"
                };
                dies_at(&site, ask, step);
                let (after, written) = site.all_but(&id);
                assert!(after == before, "{step}");
                let gone = step == "unregistered";
                assert_eq!(written != registry, gone, "{step}");

                let host = site.vault.host();
                if !gone {
                    // Still the vault's, and recorded into.
                    let _lease = attach::attach_and_wait(&host, site.vault.name());
                    write(&host, &site.vault, "a.md").expect("a write");
                    drop(_lease);
                    let archived = unregister(&host, &site.vault, keep).unwrap();
                    assert_eq!((archived.history, archived.unsaved), (id.clone(), None));
                }
                let shown = archives(&host);
                assert_eq!(shown.len(), 1, "{step}");
                assert_eq!(shown[0].history, id);
                let ArchiveContents::Readable {
                    vault,
                    records,
                    max_age_days,
                    ..
                } = &shown[0].contents
                else {
                    panic!("{shown:?}");
                };
                assert_eq!(vault, site.vault.name());
                assert_eq!(*records, if gone { 1 } else { 2 });
                assert_eq!(*max_age_days, AuditMaxAge::new(30).ok());
            });
        }
    });
}

/// **A host killed inside a batch or after it leaves whole records**, and the
/// next host deletes the rest without the vault being attached.
#[test]
fn an_expiry_killed_at_any_step_is_finished() {
    std::thread::scope(|scope| {
        for step in ["expiry-deleted", "expiry-committed"] {
            for archived in [false, true] {
                scope.spawn(move || {
                    let site = Site::new(&format!("expiry-killed-{step}-{archived}"));
                    site.change_settings(Some(2), AuditDetail::Metadata);
                    let id = site.history();
                    if archived {
                        let host = site.vault.host();
                        unregister(&host, &site.vault, false).unwrap();
                        drop(host);
                        // The harness registers the name again with each host.
                        drop(site.vault.host());
                    }
                    site.age(&id, 1200);
                    let before = site.all_but(&id);
                    dies_at(&site, "expiry", step);
                    assert!(site.all_but(&id) == before, "{step}");
                    let left = site.count(&id);
                    match step {
                        "expiry-deleted" => assert_eq!(left, 1201),
                        _ => assert!(0 < left && left < 1201, "{left}"),
                    }
                    let host = site.vault.host();
                    eventually("the old records are gone", || site.young(&id));
                    drop(host);
                    assert_eq!(site.count(&id), 0);
                    assert!(site.all_but(&id) == before, "{step}");
                    let file = site.vault.dirs().history_dir(&id).join("history.sqlite3");
                    norn_store::audit::History::check(&file, &id, false).unwrap();
                });
            }
        }
    });
}

/// **A host killed at any step of a purge leaves the archive hidden**, and the
/// next host, or the same request, deletes the rest and nothing else.
#[test]
fn a_purge_killed_at_any_step_is_finished() {
    let steps = [
        "purge-marked",
        "purge-directory",
        "purge-beside",
        "purge-done",
    ];
    std::thread::scope(|scope| {
        for step in steps {
            for asked_again in [false, true] {
                scope.spawn(move || {
                    let site = Site::new(&format!("purge-killed-{step}-{asked_again}"));
                    let id = site.history();
                    unregister(&site.vault.host(), &site.vault, false).unwrap();
                    // The harness registers the name again with each host.
                    drop(site.vault.host());
                    let before = site.all_but(&id);
                    dies_at(&site, &format!("purge {id}"), step);
                    assert!(site.all_but(&id) == before, "{step}");
                    assert_eq!(of(&id, &site).is_empty(), step == "purge-done");

                    let host = site.vault.host();
                    assert!(archives(&host).is_empty(), "{step}");
                    if asked_again {
                        // Finished here, or by the host's own first pass.
                        let answer = purge(&host, &site, &id, None);
                        assert!(
                            matches!(
                                answer,
                                Ok(AuditPurgeReport::Finished { .. })
                                    | Err(AuditPurgeRefusal::Unknown { .. })
                            ),
                            "{step}: {answer:?}"
                        );
                    }
                    eventually("the purge is finished", || of(&id, &site).is_empty());
                    drop(host);
                    assert!(site.all_but(&id) == before, "{step}");
                });
            }
        }
    });
}

/// **A history that refuses for a passing cause keeps the vault registered**,
/// its derived state and its settings as they were. Once the cause is gone the
/// vault is unregistered, and damage does not hold it.
#[test]
fn an_unregistration_is_held_by_a_passing_cause_alone() {
    let site = Site::new("unregister-held");
    site.change_settings(Some(30), AuditDetail::Metadata);
    let id = site.history();
    let directory = site.vault.dirs().history_dir(&id);
    let host = site.vault.host();
    crate::audit::chmod(&directory, 0o500);
    let derived = files(&site.vault.dirs().derived_dir(site.vault.name()));
    let before = site.all_but(&id);
    let refused = unregister(&host, &site.vault, false).unwrap_err();
    assert_eq!(refused.code(), &norn_wire::ReasonCode::HostAuditUnavailable);
    let told = format!("norn doctor --recover-audit --vault {}", site.vault.name());
    assert!(refused.message().contains(&told), "{refused:?}");
    assert!(site.all_but(&id) == before);
    // The lock each retirement takes names its holder and the second it was
    // taken in. Nothing else moved.
    let but_the_lock = |mut files: Files| {
        files.retain(|path, _| !path.ends_with("maintainer.lock"));
        files
    };
    let now = files(&site.vault.dirs().derived_dir(site.vault.name()));
    assert!(but_the_lock(now) == but_the_lock(derived));
    crate::audit::chmod(&directory, 0o700);

    std::fs::write(directory.join("history.sqlite3"), [0xa5; 8192]).unwrap();
    let archived = unregister(&host, &site.vault, false).unwrap();
    assert_eq!((&archived.history, archived.max_age_days), (&id, None));
    assert_eq!(
        archived.unsaved.unwrap().cause,
        norn_wire::AuditFault::Damaged
    );
    let shown = archives(&host);
    assert!(matches!(
        &shown[0].contents,
        ArchiveContents::Unreadable { .. }
    ));
}

/// **The name registered again for another root starts a history that shows
/// nothing of the archive**, which outlives that vault too and goes by its own
/// limit.
#[test]
fn a_name_used_again_reaches_no_archive() {
    let site = Site::new("archive-reuse");
    site.change_settings(Some(30), AuditDetail::Metadata);
    let id = site.history();
    let host = site.vault.host();
    unregister(&host, &site.vault, true).unwrap();
    let stood = of(&id, &site);
    let root = site.sandbox.work_dir().join("elsewhere");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.md"), "another\n").unwrap();
    let again =
        norn_wire::Registration::new(site.vault.name().clone(), VaultRoot::new(&root).unwrap());
    host.vault_register(&RegisterParams::new(again)).unwrap();
    assert_eq!(settings(&site.vault).history, None);
    let _lease = attach::attach_and_wait(&host, site.vault.name());
    applied(host.set(setting(&site.vault, "a.md", "status", "new"))).unwrap();
    let fresh = site.history();
    assert_ne!(fresh, id);
    assert_eq!(records(&site.vault).len(), 1);
    drop(_lease);
    // The new vault's limit is not the archive's.
    let limit = VaultSetAuditParams::selected(by_name(site.vault.name()))
        .with_max_age_days(VaultChange::set(AuditMaxAge::new(1).unwrap()));
    host.vault_set_audit(&limit).unwrap();
    let shown = archives(&host);
    assert_eq!(shown.len(), 1);
    assert!(matches!(
        &shown[0].contents,
        ArchiveContents::Readable { max_age_days: Some(days), .. } if days.days() == 30
    ));
    assert!(of(&id, &site) == stood, "the archive changed");
}

/// **A setting that puts records past the limit deletes them soon**, in the
/// host that serves the vault, and a purge goes on beside a recovery, an
/// unregistration and the writes of other vaults.
#[test]
fn a_new_limit_and_a_purge_go_on_beside_everything_else() {
    let site = Site::new("archive-beside");
    let id = site.history();
    site.age(&id, 300);
    let host = site.vault.host();
    let _lease = attach::attach_and_wait(&host, site.vault.name());
    write(&host, &site.vault, "a.md").expect("a write");
    let limit = VaultSetAuditParams::selected(by_name(site.vault.name()))
        .with_max_age_days(VaultChange::set(AuditMaxAge::new(2).unwrap()));
    host.vault_set_audit(&limit).unwrap();
    eventually("the old records are gone", || site.young(&id));
    let kept = write(&host, &site.vault, "a.md").expect("a write beside it");
    assert_eq!(records(&site.vault).last().unwrap().id, kept);

    // Another archive to purge, while the vault is written to and recovered.
    // This host serves the one vault, so the other's entry goes by hand.
    let work = site.history_of(&other());
    norn_config::registry::mutate(&site.vault.dirs(), |registry| {
        registry.remove(&other());
        Ok(())
    })
    .unwrap();
    let approval = token(purge(&host, &site, &work, None));
    std::thread::scope(|scope| {
        let purged = scope.spawn(|| {
            purge(&host, &site, &work, Some(&approval)).expect("purged");
        });
        let recovered = scope.spawn(|| recover(&host, &site.vault));
        for _ in 0..5 {
            write(&host, &site.vault, "b.md").expect("a write beside both");
        }
        purged.join().unwrap();
        recovered.join().unwrap().expect("recovered");
    });
    assert!(of(&work, &site).is_empty());
    assert!(matches!(
        purge(&host, &site, &id, None),
        Err(AuditPurgeRefusal::Live { .. })
    ));
    assert_eq!(records(&site.vault).len(), 7);
    assert!(Path::new(&site.work).join("w.md").exists());
}
