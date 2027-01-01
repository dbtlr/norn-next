use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::path::{Path, PathBuf};

use norn_config::IN_VAULT_SCHEMA_PATH;
use norn_config::registry::{Entry, Registry, VaultRoot};
use norn_fs::{
    Identity, Refusal, canonical_spelling, canonical_spelling_through_links, path_identity,
    readable_directory,
};
use norn_store::audit::DurableRefusal;
use norn_wire::{
    AuditArchivesParams, AuditArchivesReport, AuditExportParams, AuditExportReport, AuditParams,
    AuditPurgeParams, AuditPurgeReport, AuditReport, DoctorRegistryParams, DoctorRegistryReport,
    EngineHealth, ErrorEnvelope, ListParams, ListReport, MaintainerIdentity, NameSet,
    RegisterParams, RegisterReport, RegistryProblem, RegistrySanity, ResolveParams, ResolveReport,
    RollUp, TooFewNames, UnregisterParams, UnregisterReport, VaultName, VaultRecoverAuditParams,
    VaultRecoverAuditReport, VaultSetAuditParams, VaultSetAuditReport, VaultSetParams,
    VaultSetReport,
};

use crate::lifecycle::{EntryOps, Host, StandingPark};

/// Every registry name that resolves to one filesystem root.
///
/// The conflict holds the wire's own [`NameSet`], so the two or more names, the
/// ascending order and the uniqueness are the value's rather than this type's
/// to keep, and the refusal a conflict is rendered as is built from the set
/// without judging it again. A conflict raised by classifying the whole
/// registry and a conflict raised by one attach meeting another alias's claim
/// are the same fact in the same shape.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AliasConflict {
    aliases: NameSet,
}

impl AliasConflict {
    /// The conflict the `aliases` name, or the reason those names are no
    /// conflict.
    ///
    /// A root one name reaches is a root nothing collides over, so a caller
    /// that collected fewer than two distinct names has no conflict to raise
    /// and is told so here rather than carrying a refusal that names one
    /// vault. `refuse_conflict` takes one entry gate per alias and holds them
    /// all at once: a name appearing twice would have that one thread wait on
    /// a lock it is already holding, and ascending order is what makes two
    /// concurrent refusals over overlapping alias sets take the gates they
    /// share in the same order rather than in opposite ones. The set keeps
    /// both.
    pub fn new(aliases: impl IntoIterator<Item = VaultName>) -> Result<Self, TooFewNames> {
        Ok(Self {
            aliases: NameSet::new(aliases)?,
        })
    }

    /// Every registered name that reaches the one root, ascending.
    pub fn aliases(&self) -> &NameSet {
        &self.aliases
    }
}

/// What one read of the served roots resolved for one registered name.
///
/// The classification a recheck runs resolves the root's identity on its way
/// to the conflict, so both come back from the one read: a caller that needs
/// the identity to claim an acquisition has it without asking the filesystem
/// the same question twice, and one refusal answers for both facts.
///
/// The reading is the host's own: the identity it carries is a `norn-fs` fact,
/// and the lifecycle inside this crate is the only caller that claims an
/// acquisition against one.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct RootReading {
    /// The filesystem identity the name's root resolves to. A registered root
    /// the filesystem answers for with nothing is registrable rather than
    /// resolved, and resolves to nothing here.
    pub(crate) identity: Option<Identity>,
    /// Every registered name that reaches this root, where more than one does.
    pub(crate) conflict: Option<AliasConflict>,
}

/// The registrations a host is built from: one name's root and schema source
/// per entry, ascending and each name once.
///
/// This is a read, not a collection the host keeps. [`Host::new`] turns each
/// registration here into a served entry and retains no second account of
/// them, so the roots a running host classifies are the roots its serving set
/// holds — including any the set has gained since this read.
///
/// [`Host::new`]: crate::Host::new
#[derive(Clone, Debug)]
pub struct RegistryRead {
    entries: BTreeMap<VaultName, Entry>,
}

impl RegistryRead {
    /// Read the registrations without choosing a winner among duplicate roots.
    /// Duplicates and missing roots are classified where a host acquires
    /// coverage over a root or is told coverage over one ended, against the
    /// roots that host serves at that moment.
    pub fn read(registry: &Registry) -> Self {
        Self::from_entries(registry.entries().cloned())
    }

    /// Read the registry file a serving process starts its host from.
    ///
    /// The registry surface is this crate's (boundary invariant 11), so the
    /// serving entry reads the file here rather than through `norn-config`
    /// itself, and a refusal is the file's own: its path and what is wrong
    /// with it.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    pub fn load(dirs: &norn_config::ConfigDirs) -> Result<Self, norn_config::ConfigError> {
        Ok(Self::read(&norn_config::registry::read(dirs)?))
    }

    /// Take the registrations from an already-read registry projection.
    pub fn from_entries(entries: impl IntoIterator<Item = Entry>) -> Self {
        Self {
            entries: entries
                .into_iter()
                .map(|entry| (entry.name.clone(), entry))
                .collect(),
        }
    }

    /// The registrations themselves, ascending by name.
    pub(crate) fn into_entries(self) -> impl Iterator<Item = Entry> {
        self.entries.into_values()
    }
}

/// The registry requests: questions about the serving set as a whole, and
/// the changes to it.
///
/// Each answers from the set this host serves at the instant it is asked,
/// never from a fresh read of the registry file: the set is seeded from that
/// file at startup and is the one account of which names exist and where their
/// roots are after that, so a vault that joined after startup is answered for
/// and one that left is not. A change — a register, an unregister or a set —
/// writes the file first and the set after, and a change the file refused
/// leaves the set as it stood.
impl<O: EntryOps> Host<O> {
    /// Answer a `vault list`: every registration this host serves, ascending
    /// by name.
    ///
    /// Nothing refuses a listing. The set is read under its own lock and
    /// nothing else is read, so a host serving nothing answers an empty list.
    pub fn vault_list(&self, _params: &ListParams) -> ListReport {
        ListReport::new(self.registrations())
    }

    /// Answer a `vault resolve`: the registration whose root most specifically
    /// contains `params.directory`, or none where no root contains it.
    ///
    /// When no root contains the directory, the host calls [`VaultName::suggested`]
    /// with the directory's name and the names from the same serving-set
    /// snapshot it used to check containment.
    ///
    /// The directory is resolved to its [`canonical_spelling`], and a root
    /// contains it where the directory the root resolves to is that spelling
    /// or one of its ancestors: a link on either side is judged as the
    /// directory it reaches, and a directory that does not exist is judged on
    /// its spelling beneath what does. Every registration the set serves when
    /// asked is a candidate. A refusal is a most specific root that more
    /// than one registration reaches, which is `vault/ambiguous-root` naming
    /// them all. The other is `vault/root-unavailable`, naming the registration
    /// whose recorded root the host cannot read, where the directory is that
    /// root or lies under it by spelling: such a directory is never answered
    /// as unregistered, and no name is suggested for it.
    pub fn vault_resolve(&self, params: &ResolveParams) -> Result<ResolveReport, ErrorEnvelope> {
        self.containing(params.directory.as_path())
            .map(|resolution| match resolution {
                Resolution::Registered(registration) => ResolveReport::registered(registration),
                Resolution::Unregistered(suggested_name) => ResolveReport::none(suggested_name),
            })
            .map_err(ResolveRefusal::answer)
    }

    /// Answer a `vault register`: the registration as admitted, and what its
    /// entry publishes once it is in.
    ///
    /// **The root is admitted at its [`canonical_spelling`]**, links anywhere
    /// in it resolved, and the report echoes the root as stored. A root that
    /// is nothing, is not a directory, or cannot be listed is refused
    /// `host/entry-untrusted` under the environmental-refusal reason, the
    /// account the registry recheck gives a root it cannot read.
    ///
    /// A name the host serves, and a name the registry file already records
    /// — another writer's registration, which the file keeps as it is — are
    /// each refused `host/already-served`. The refusal carries an alternative
    /// name chosen by [`VaultName::suggested`], unless a recorded name, served
    /// or recorded only in the file, already reaches the requested root. A
    /// root a served vault or a name the file records already reaches is
    /// refused `host/duplicate-root` naming every such vault beside this one,
    /// before anything is written — so an
    /// incumbent serving that root goes on serving it. That read is
    /// best-effort: the classification the join runs is the authority, and
    /// where the filesystem moved between the two and the join parks the
    /// root, the registration stands and `published` carries the park. **A
    /// schema file another registration uses is refused `host/shared-schema`**
    /// naming every registration that uses it beside this one, compared by
    /// file identity, because a schema write for one vault rewrites the file
    /// the other reads. A registry file that cannot be written is refused
    /// `host/registry-unwritable`, and the serving set does not change.
    ///
    /// Nothing is attached here. The entry joins unattached, and the demand
    /// that follows attaches it the way it attaches every registered vault.
    pub fn vault_register(&self, params: &RegisterParams) -> Result<RegisterReport, ErrorEnvelope> {
        let name = &params.registration.name;
        let (admitted, published) = self
            .register(params.registration.clone())
            .map_err(|refusal| refusal.answer(name))?;
        Ok(RegisterReport::new(admitted, published.published(name)))
    }

    /// Answer a `vault unregister`: the name removed, and whether its derived
    /// state was discarded.
    ///
    /// A name the host serves nothing under is refused `host/unknown-vault`.
    /// A request in flight (a read or a lease), a job other than routine work,
    /// running or queued, and an attach that parked the vault or failed and is
    /// still ending each refuse it `host/entry-held` at once. Routine work,
    /// the end of a job that left the vault's coverage in hand, and an idle
    /// detach already under way are waited for, and refuse it the same way
    /// where they have not finished within five seconds. The operator asks
    /// again once the entry is idle. An attachment nothing else holds refuses
    /// nothing: the change detaches it itself. An
    /// entry standing on a park that nothing holds is unregistered, and the
    /// park leaves with it: a name parked beside it on one root is classified
    /// again at once, and serves where nothing else reaches that root.
    /// Another process holding the vault's maintainer lock is refused
    /// `host/maintainer-contended` with nothing changed.
    ///
    /// Otherwise, under that lock, the registry file is read, the derived
    /// database, its sidecars and the shadow homes are discarded unless
    /// `keep_state` keeps them, and the file is written; the lock goes back
    /// then, and the entry leaves the serving set after it. The maintainer
    /// lock file is never removed, and nothing in the vault's own tree but
    /// its shadow homes is touched. From the moment the entry is found idle
    /// until the change commits or is refused, every request that asks the
    /// entry for anything is refused `host/entry-held`, while `vault list`
    /// and `vault resolve` still name the vault; after the commit the name is
    /// `host/unknown-vault`. A data directory that refuses the lock or the
    /// discard is refused `host/entry-untrusted` under the
    /// environmental-refusal reason, and a registry file that cannot be read
    /// or written is refused `host/registry-unwritable` — one that cannot be
    /// read before anything is discarded.
    ///
    /// **The vault's audit history stays as an archive**, which the report
    /// names. What it must still say is saved in it before anything is
    /// discarded. A history that cannot take that for a cause that can pass
    /// refuses the change as `host/audit-unavailable`; a damaged, lost or
    /// newer one does not, and the report says what was not saved.
    /// After any refusal the registration
    /// that stood before still stands, served by the entry that stood.
    /// Derived state is rebuildable, so what a refused change did discard is
    /// derived again by the next attach.
    pub fn vault_unregister(
        &self,
        params: &UnregisterParams,
    ) -> Result<UnregisterReport, ErrorEnvelope> {
        let name = params.name.registered_name();
        let archived = self
            .unregister(&params.name, params.keep_state)
            .map_err(|refusal| refusal.answer(name))?;
        Ok(UnregisterReport::new(name.clone(), !params.keep_state).with_archived(archived))
    }

    /// Answer `doctor`'s registry half: the roll-up `vault status` computes,
    /// whether the registry itself is in order, each vault's engine health,
    /// ascending by name, and a transition ledger this build refuses as a
    /// machine finding. A pending transition, its offline marker and a
    /// withheld park reach the roll-up's attention through the statuses.
    ///
    /// **One reading of every entry answers all three.** The statuses are
    /// the ones a roll-up is computed from, so the roll-up here is the one
    /// `vault status` naming no vault answers, less the parks whose cause
    /// the sanity pass names as a registry problem, the engines are read off
    /// the same statuses, and the sanity pass reads the roots of the same
    /// registrations. Per-vault standing is not restated: the roll-up's
    /// attention reasons are what `doctor` reports of it, the advisories
    /// each vault's last attachment met among them, and one cause is named
    /// once ([`DoctorRegistryReport::new`]).
    ///
    /// Nothing refuses it, and nothing it does changes a registration, an
    /// entry or a vault: the statuses are observations that record no demand
    /// and schedule nothing. **The sanity pass is `doctor`'s one reading of
    /// a root's identity** — it states each served root once and lists each
    /// that resolves — and it names registrations using one schema file, which
    /// registration refuses but a hand edit of the file can still make; no
    /// lock is held while it does. The statuses read
    /// inside the vaults as a status does: the two control files of an entry
    /// serving active fingerprints, and norn's own self-ignore and the
    /// `.gitignore` of one whose last attachment staged shadows in the
    /// vault-local fallback.
    pub fn doctor_registry(&self, _params: &DoctorRegistryParams) -> DoctorRegistryReport {
        // One reading of the transition ledger: each status carries what it
        // records, and a ledger this build refuses is a machine finding.
        let ledger = self.ops().transition_ledger();
        let statuses = self.statuses_over(&ledger);
        let registry = sanity(statuses.iter().map(|status| &status.registration));
        let engines = statuses.iter().map(|status| {
            EngineHealth::new(
                status.registration.name.clone(),
                status.section.clone(),
                status.engine.clone(),
            )
        });
        DoctorRegistryReport::new(RollUp::of(&statuses), registry, engines)
            .with_machine_findings(ledger.finding().into_iter().collect())
    }

    /// Answer a `vault set`: the registration as it now stands, and what its
    /// entry publishes after the edit.
    ///
    /// **The entry's standing is answered first.** An entry held as
    /// [`Self::vault_unregister`] describes is refused `host/entry-held`, and
    /// one standing on a park that admits no edit in the park's own code,
    /// before the edit's root is checked and whether or not the edit changes
    /// anything.
    ///
    /// A field the edit keeps stands as it was, a field it sets holds the
    /// value, and a field it clears falls back to its default. **A root the
    /// edit moves is pre-checked as a register checks one**: taken at its
    /// [`canonical_spelling`], refused `host/entry-untrusted` under the
    /// environmental-refusal reason where it is no readable directory, and
    /// refused `host/duplicate-root` naming every other served vault that
    /// already reaches it. A root reaching the directory the vault stands at
    /// already is no duplicate of itself. **A root whose canonical spelling
    /// is not the recorded root is a move**, even where the recorded spelling
    /// reaches the same directory: it records the canonical root and discards
    /// the derived state as every move does, because the store does not
    /// record the directory it was derived from. An edit that changes nothing
    /// answers the registration as it stands, and writes nothing.
    ///
    /// **An edit that moves the root or the schema source is refused
    /// `host/shared-schema`** where the schema file the vault would then be
    /// served under is the one another registration uses; an edit of another
    /// field is not refused for a sharing already standing, which `doctor`
    /// names.
    ///
    /// **The serving set is authoritative over a hand edit of the registry
    /// file.** The edit is made to the registration this host serves, and the
    /// file is written with that registration as edited: over a root or a
    /// field a hand edit changed under the name, and under a served name a
    /// hand edit took out. A hand edit of the file takes effect at the next
    /// start.
    ///
    /// A name the host serves nothing under is refused `host/unknown-vault`,
    /// and an entry held as [`Self::vault_unregister`] describes is refused
    /// `host/entry-held`; the operator asks again once it is idle. **An entry
    /// standing on a park is refused in the park's own code**, and the park
    /// stands: an edit never withdraws a park unseen. The first-use guard's
    /// park is the exception: an edit is among its remedies, so it is
    /// admitted over it once the attach that left it has ended. So a vault
    /// parked `host/duplicate-root` cannot be moved off the shared root by an
    /// edit; `vault unregister` of one of the names is the remedy.
    ///
    /// Otherwise the change takes the path an unregistration takes. The entry
    /// is withdrawn, and from then until the change commits or is refused
    /// every request that asks the entry for anything is refused
    /// `host/entry-held`, while `vault list` and `vault resolve` go on naming
    /// the registration as it stood. The registry file is written first —
    /// the entry's replacement is only served once the file records the
    /// edit, and a file that refuses leaves the entry that stood in service,
    /// the file and the set unchanged. **A root move retires the derived
    /// state the old root left**, under the vault's maintainer lock as
    /// `vault unregister` retires it, so nothing the old root held is served
    /// from the new one: another process holding that lock is refused
    /// `host/maintainer-contended`, and a data directory that refuses the
    /// lock or the discard is refused `host/entry-untrusted` under the
    /// environmental-refusal reason. A registry file that cannot be read or
    /// written is refused `host/registry-unwritable`. After any refusal the
    /// registration that stood before still stands, served by the entry that
    /// stood.
    ///
    /// **A root move is marked in the vault's audit history first**, where the
    /// vault has one. A history that cannot take the mark for a cause that can
    /// pass refuses the move as `host/audit-unavailable`, before anything is
    /// discarded. A damaged, lost or newer one does not hold the move back,
    /// and the report says the mark was not saved.
    ///
    /// Nothing is attached here. The edited registration is served by an
    /// entry that joins unattached, and the demand that follows attaches it
    /// under the registration as edited — its root, its schema source and
    /// its watch backend. The new entry holds nothing the old one's
    /// attachments recorded, so `vault status` reports its engine section
    /// undelivered and its advisories empty until that attach publishes them.
    pub fn vault_set(&self, params: &VaultSetParams) -> Result<VaultSetReport, ErrorEnvelope> {
        let name = params.name.registered_name();
        let (registration, published, unsaved) = self
            .amend_registration(params)
            .map_err(|refusal| refusal.answer(name))?;
        Ok(VaultSetReport::new(registration, published.published(name)).with_unsaved_mark(unsaved))
    }

    /// Answer a `vault set` of audit settings: the registration, which stands
    /// as it did, and the settings now in force.
    ///
    /// The settings are the registry entry's and no part of the registration,
    /// so the entry is neither withdrawn nor detached, and a plan previewed
    /// before the change still applies after it. A new detail level affects
    /// later records only.
    ///
    /// Where the vault has an audit history the change is marked there first,
    /// on the terms a root move is ([`Host::vault_set`]). A vault with none
    /// gets neither a mark nor a history. A request that changes nothing
    /// writes nothing.
    pub fn vault_set_audit(
        &self,
        params: &VaultSetAuditParams,
    ) -> Result<VaultSetAuditReport, ErrorEnvelope> {
        self.change_audit_settings(params)
            .map_err(|refusal| refusal.answer(params.name.registered_name()))
    }

    /// Answer a `vault_recover_audit`: make the vault's audit history usable
    /// again, or start a new one where the request approves exactly that.
    ///
    /// The vault need not be attached, and one that is stays in service: its
    /// reads go on. No file of the vault is written. Damage or a loss found
    /// refuses the vault's writes from then on, also where they were accepted.
    /// Any other refusal leaves them as they were.
    pub fn vault_recover_audit(
        &self,
        params: &VaultRecoverAuditParams,
    ) -> Result<VaultRecoverAuditReport, ErrorEnvelope> {
        self.recover_audit_history(params)
    }

    /// Answer an `audit`: one page of the records and marks of a vault's audit
    /// history or of an archive, newest first. It reads the history alone, so
    /// it answers whatever state the vault's index is in, and no write waits
    /// for it.
    pub fn audit(&self, params: &AuditParams) -> Result<AuditReport, ErrorEnvelope> {
        self.read_audit(params)
    }

    /// Answer an `audit_export`: one part of the same selection as JSON Lines,
    /// oldest first, and where the next one begins. The host keeps nothing of
    /// an export between two parts.
    pub fn audit_export(
        &self,
        params: &AuditExportParams,
    ) -> Result<AuditExportReport, ErrorEnvelope> {
        self.export_audit(params)
    }

    /// Answer an `audit_archives`: the audit histories no registration names,
    /// ascending by ID, a page at a time. One that cannot be read is listed
    /// with its cause, and one being purged is not listed. No file changes.
    pub fn audit_archives(
        &self,
        params: &AuditArchivesParams,
    ) -> Result<AuditArchivesReport, ErrorEnvelope> {
        self.list_audit_archives(params)
    }

    /// Answer an `audit_purge`: delete one archived audit history for good,
    /// where the request approves exactly that one as it stands. Every other
    /// refusal but a failure part-way deletes nothing, and the same request
    /// finishes a purge that stopped part-way.
    pub fn audit_purge(
        &self,
        params: &AuditPurgeParams,
    ) -> Result<AuditPurgeReport, ErrorEnvelope> {
        self.purge_audit_archive(params)
    }
}

/// Whether the registry is in order over the served `entries`, given ascending
/// by name: every root there, readable, and reached by one registration, and
/// every schema file used by one registration.
///
/// **Identity is the classification a recheck runs.** The roots are grouped by
/// the identity each resolves to through [`roots_by_identity`], and a group
/// of two or more names is one [`RegistryProblem::DuplicateRoot`] naming them
/// all, reported at its first name. A root the filesystem answers for with
/// nothing is [`RegistryProblem::RootMissing`], and one it refuses to answer
/// for is [`RegistryProblem::RootUnreadable`] carrying the refusal. A root
/// that resolves is then read the way a registration admits one — it is a
/// directory, and it lists — and a root that is not is unreadable too, so a
/// registration whose root became a file or lost its permissions is named.
///
/// **A schema file two or more registrations use is one
/// [`RegistryProblem::SharedSchema`]** naming them all, unless it is the
/// default schema file of a root they share, which the duplicate root names
/// once. The problems come in name order
/// for the roots, then the shared schema files in the order their identities
/// sort. The cost is one stat of every root and, for each that resolves, one
/// stat and one listing more, and one stat and resolution of every schema file.
pub(crate) fn sanity<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> RegistrySanity {
    let entries: Vec<&Entry> = entries.into_iter().collect();
    let roots: Vec<(&VaultName, &Path)> = entries
        .iter()
        .map(|entry| (&entry.name, entry.root.as_path()))
        .collect();
    let mut refused = BTreeMap::<VaultName, String>::new();
    let Ok(identities) = roots_by_identity(roots.iter().copied(), |name, refusal| {
        refused.insert(name.clone(), refusal.to_string());
        Ok::<(), Infallible>(())
    });
    let groups: BTreeMap<&VaultName, &BTreeSet<VaultName>> = identities
        .values()
        .flat_map(|names| names.iter().map(move |name| (name, names)))
        .collect();
    let mut problems = Vec::new();
    for (name, root) in roots {
        if let Some(detail) = refused.get(name) {
            problems.push(RegistryProblem::root_unreadable(
                name.clone(),
                detail.clone(),
            ));
            continue;
        }
        let Some(group) = groups.get(name) else {
            problems.push(RegistryProblem::root_missing(name.clone()));
            continue;
        };
        if let Err(refusal) = readable_directory(root) {
            problems.push(RegistryProblem::root_unreadable(
                name.clone(),
                refusal.to_string(),
            ));
        }
        if group.first() == Some(name)
            && let Ok(conflict) = AliasConflict::new(group.iter().cloned())
        {
            problems.push(RegistryProblem::duplicate_root(conflict.aliases().clone()));
        }
    }
    // Names sharing one root share its default schema file, and that is the
    // duplicate root's to name: one cause is named once. A source they share
    // is a cause of its own, which a fix of the root leaves standing.
    let sourced: BTreeSet<&VaultName> = entries
        .iter()
        .filter(|entry| entry.schema_source.is_some())
        .map(|entry| &entry.name)
        .collect();
    let defaults_of_one_root = |aliases: &BTreeSet<VaultName>| {
        aliases
            .first()
            .and_then(|first| groups.get(first))
            .is_some_and(|root| aliases.is_subset(root))
            && aliases.iter().all(|alias| !sourced.contains(alias))
    };
    for aliases in schema_groups(entries.iter().copied()).into_values() {
        if defaults_of_one_root(&aliases) {
            continue;
        }
        if let Ok(conflict) = AliasConflict::new(aliases) {
            problems.push(RegistryProblem::shared_schema(conflict.aliases().clone()));
        }
    }
    RegistrySanity::problems(problems).unwrap_or(RegistrySanity::sound())
}

/// The one schema file a registration reads and writes, as the filesystem
/// names it.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SchemaFile {
    /// A file the filesystem answers for: two spellings, a link and a hard
    /// link to one file are one identity.
    Present(Identity),
    /// A file nothing stands at yet, which has no identity: the spelling its
    /// existing ancestors resolve to, so two sources naming one absent file
    /// are still one file once a write creates it.
    Absent(PathBuf),
}

/// The schema file `entry` is served under: its `schema_source`, or the
/// in-vault default beneath its root.
///
/// A file the filesystem refuses to answer for is judged by its spelling,
/// the same as an absent one: an attach refuses such a file, so no write
/// reaches it through a vault.
fn schema_file(entry: &Entry) -> SchemaFile {
    let path = entry.schema_source.as_ref().map_or_else(
        || entry.root.as_path().join(IN_VAULT_SCHEMA_PATH),
        |source| source.as_path().to_owned(),
    );
    match path_identity(&path) {
        Ok(Some(identity)) => SchemaFile::Present(identity),
        _ => SchemaFile::Absent(canonical_spelling_through_links(&path)),
    }
}

/// Whether amending `current` to `amended` changes the schema file the
/// registration is served under: its source, or, with no source, the default
/// beneath a root that moved.
pub(crate) fn schema_file_moves(current: &Entry, amended: &Entry) -> bool {
    amended.schema_source != current.schema_source
        || (amended.schema_source.is_none() && amended.root != current.root)
}

/// Every name among `entries` that uses each schema file, one stat per
/// entry. A file only one name uses is a group of one.
fn schema_groups<'a>(
    entries: impl IntoIterator<Item = &'a Entry>,
) -> BTreeMap<SchemaFile, BTreeSet<VaultName>> {
    let mut groups = BTreeMap::<SchemaFile, BTreeSet<VaultName>>::new();
    for entry in entries {
        groups
            .entry(schema_file(entry))
            .or_default()
            .insert(entry.name.clone());
    }
    groups
}

/// Refuse `candidate` where the schema file it would be served under is the
/// one a registration among `served` other than itself already uses, naming
/// every such registration beside it.
///
/// A schema write for a vault's in-vault default rewrites the file any
/// registration sourcing it reads, and `vault migrate` (NORN-224) rewrites the
/// active schema wherever it lives, so a file two registrations use is a file
/// one vault's write rewrites under the other. The comparison is the file's identity, never its spelling.
pub(crate) fn unshared_schema(
    served: &[Entry],
    candidate: &Entry,
) -> Result<(), RegistrationRefusal> {
    let others = served.iter().filter(|entry| entry.name != candidate.name);
    let wanted = schema_file(candidate);
    let mut sharing: BTreeSet<VaultName> = others
        .filter(|entry| schema_file(entry) == wanted)
        .map(|entry| entry.name.clone())
        .collect();
    sharing.insert(candidate.name.clone());
    match AliasConflict::new(sharing) {
        Ok(conflict) => Err(RegistrationRefusal::SharedSchema(conflict)),
        Err(_) => Ok(()),
    }
}

/// Why a registration was not recorded in the registry file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecordRefusal {
    /// The file already records a registration under the name. The file is
    /// the durable record, so a registration another writer put there is not
    /// replaced. The names, and the names whose root reaches the requested
    /// one, come from the same locked read as the refusal.
    AlreadyRecorded {
        /// Every name the file records.
        names: Vec<VaultName>,
        /// Every name the file records, the refused one included, whose root
        /// reaches the directory the request names. Empty means the request is
        /// for a root the file does not record, so another name suits it.
        reaching: BTreeSet<VaultName>,
    },
    /// The file records another name whose root reaches the requested root,
    /// and a second name for one directory is refused before anything is
    /// written. Every name here reaches it; the requested name is not among
    /// them.
    RootRecorded {
        /// The recorded names reaching the root.
        reaching: BTreeSet<VaultName>,
    },
    /// The file could not be read or written.
    Unwritable(RegistryUnwritable),
}

/// Why the registry file was not read or written: the act that failed and
/// what refused it, naming no file, for a person reading a message or a log.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegistryUnwritable {
    detail: String,
}

impl RegistryUnwritable {
    pub fn new(detail: impl Into<String>) -> Self {
        RegistryUnwritable {
            detail: detail.into(),
        }
    }

    /// The refusal in words.
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for RegistryUnwritable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for RegistryUnwritable {}

/// Why a vault's registration was not retired or amended, and how far the
/// change got.
///
/// In each case the registry file still records the registration that stood.
/// Where the lock was not taken nothing ran; past it, what a refusal may have
/// taken is derived state alone. An amendment that leaves the root standing
/// takes no lock and discards nothing, so it refuses only as unrecorded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RetireRefusal {
    /// Another process holds the vault's maintainer lock. Nothing ran.
    MaintainerContended(MaintainerIdentity),
    /// The maintainer lock could not be taken, for a reason other than another
    /// holder: the environment's account, naming no file. Nothing ran.
    Unclaimed(String),
    /// The derived state could not be discarded: the environment's account,
    /// naming no file. The registry file was not written.
    Undiscarded(String),
    /// The registry file could not be read, and nothing was discarded; or it
    /// could not be written after the discard.
    Unrecorded(RegistryUnwritable),
    /// The vault's audit history could not take the mark that is saved first,
    /// for a cause that can pass. Nothing was discarded and the registry file
    /// was not written.
    AuditUnavailable(DurableRefusal),
}

impl From<RetireRefusal> for RegistrationRefusal {
    fn from(refused: RetireRefusal) -> Self {
        match refused {
            RetireRefusal::MaintainerContended(incumbent) => {
                RegistrationRefusal::MaintainerContended(incumbent)
            }
            RetireRefusal::Unclaimed(refusal) | RetireRefusal::Undiscarded(refusal) => {
                RegistrationRefusal::StateRefused(refusal)
            }
            RetireRefusal::Unrecorded(unwritable) => {
                RegistrationRefusal::RegistryUnwritable(unwritable)
            }
            RetireRefusal::AuditUnavailable(refusal) => {
                RegistrationRefusal::AuditUnavailable(refusal)
            }
        }
    }
}

/// What holds an entry a registration change is refused over.
///
/// An entry held only by its own attachment is not refused: the change
/// detaches it first. Nor is one held by the host's own work that ends by
/// itself, such as a watcher poll: the change waits it out, bounded. These
/// are the holds the change does not end or outwait, and the one way the
/// detach it begins can fail to end in time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HeldBy {
    /// A request in flight: a demand lease, or a read's pin.
    Request,
    /// The host's own work in flight against the entry: a job waiting or
    /// running, a leg holding its coverage, or a release that work began;
    /// or work that ends by itself, such as a watcher poll or a maintenance
    /// leg, still holding the entry when the change's bound passed.
    Work,
    /// The detach the change began did not end within its bound, so the
    /// change did not run.
    Detach,
}

/// Why a registration change left the registration that stood before it
/// standing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum RegistrationRefusal {
    /// The set serves the name already, and suggests registering under this
    /// name instead, unless a recorded name already reaches the requested root.
    AlreadyServed(Option<VaultName>),
    /// Something beyond the entry's own attachment holds it, or the detach
    /// that releases that attachment did not end in time.
    Held(HeldBy),
    /// The entry stands on this park, and an edit does not withdraw one.
    Parked(StandingPark),
    /// The set serves no entry under the name.
    UnknownVault,
    /// The name no longer serves the registration selected by the request.
    Changed,
    /// The registry file already records the name, and the host suggests
    /// registering under this name instead, unless a recorded name already
    /// reaches the requested root.
    AlreadyRecorded(Option<VaultName>),
    /// Another registration already reaches the root. Every name here reaches
    /// it, the one asked for among them.
    DuplicateRoot(AliasConflict),
    /// Another registration already uses the schema file. Every name here
    /// uses it, the one asked for among them.
    SharedSchema(AliasConflict),
    /// The root does not exist, is not a directory, or cannot be read: the
    /// registry's account of it.
    RootRefused(String),
    /// Another process maintains the vault's derived state.
    MaintainerContended(MaintainerIdentity),
    /// The data directory refused the maintainer lock or the discard: the
    /// environment's account, naming no file.
    StateRefused(String),
    /// The registry file was not read or not written.
    RegistryUnwritable(RegistryUnwritable),
    /// The vault's audit history could not take a mark for a cause that can
    /// pass.
    AuditUnavailable(DurableRefusal),
}

/// `registration` as admitted: its root at its [`canonical_root`], with the
/// identity [`readable_root`] reads for it.
pub(crate) fn admitted(mut registration: Entry) -> Result<(Entry, Identity), RegistrationRefusal> {
    registration.root = canonical_root(&registration.root)?;
    let identity = readable_root(&registration.root)?;
    Ok((registration, identity))
}

/// `root` at its [`canonical_spelling`]: a spelling that resolves through a
/// link is taken as the directory the link reaches, so no root taken here has
/// a link as its last component.
pub(crate) fn canonical_root(root: &VaultRoot) -> Result<VaultRoot, RegistrationRefusal> {
    VaultRoot::new(canonical_spelling(root.as_path()))
        .map_err(|illegal| RegistrationRefusal::RootRefused(illegal.to_string()))
}

/// The identity of the directory `root` names, where it is a readable one.
///
/// **Only a readable directory is admitted.** A root is read by listing it, so
/// nothing at the spelling, something other than a directory, and a directory
/// this process may not list are each refused with the environment's account.
pub(crate) fn readable_root(root: &VaultRoot) -> Result<Identity, RegistrationRefusal> {
    readable_directory(root.as_path())
        .map_err(|refusal| RegistrationRefusal::RootRefused(refusal.to_string()))
}

/// Every name among the served `roots` whose root reaches `identity`.
///
/// One stat per root. A root the filesystem answers for with nothing, or
/// refuses to answer for, reaches nothing.
pub(crate) fn reaching<'a>(
    roots: impl IntoIterator<Item = (&'a VaultName, &'a Path)>,
    identity: Identity,
) -> BTreeSet<VaultName> {
    let Ok(mut identities) = roots_by_identity(roots, |_, _| Ok::<(), Infallible>(()));
    identities.remove(&identity).unwrap_or_default()
}

/// Every name the registry file records whose root reaches the directory
/// `registration`'s root names, judged by identity and not by spelling.
///
/// `recorded` is the file as one read found it: locked where the write that
/// follows depends on it, as in `record`. A root that cannot be
/// read reaches nothing, so a registration whose own root is unreadable has
/// no recorded name reaching it.
pub(crate) fn recorded_reaching<'a>(
    registration: &Entry,
    recorded: impl IntoIterator<Item = &'a Entry>,
) -> BTreeSet<VaultName> {
    let Ok(identity) = readable_root(&registration.root) else {
        return BTreeSet::new();
    };
    reaching(
        recorded
            .into_iter()
            .map(|entry| (&entry.name, entry.root.as_path())),
        identity,
    )
}

/// The name suggested in place of `refused`, a name a registration took:
/// [`VaultName::suggested`] over the serving set and, when a write found a
/// conflict on disk, the names from that read. No extra registry read is
/// needed. The suggestion never repeats the refused name.
pub(crate) fn suggested_instead_of(
    refused: &VaultName,
    names: impl IntoIterator<Item = VaultName>,
) -> VaultName {
    let mut taken: BTreeSet<VaultName> = names.into_iter().collect();
    taken.insert(refused.clone());
    VaultName::suggested(refused.as_str(), &taken)
}

/// What a resolution of a directory answers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Resolution {
    /// The registration whose root most specifically contains it.
    Registered(Entry),
    /// No registration contains it, and the host suggests registering it
    /// under this name.
    Unregistered(VaultName),
}

/// Resolve containment and suggest a name only when no registration matches.
///
/// The directory's name is its last component as asked. A spelling with no
/// last component of its own — one ending in `..`, or the filesystem root —
/// is named by the last component of its [`canonical_spelling`], and one with
/// none at all suggests the fallback stem. The suggestion costs nothing where
/// the directory is contained, and at most one resolution of the directory
/// where it is not.
pub(crate) fn resolution(
    registrations: &BTreeMap<VaultName, Entry>,
    directory: &Path,
) -> Result<Resolution, ResolveRefusal> {
    let spelling = std::cell::LazyCell::new(|| canonical_spelling(directory));
    if let Some(registration) = containing(registrations, &spelling)? {
        return Ok(Resolution::Registered(registration));
    }
    let seed = directory
        .file_name()
        .or_else(|| spelling.file_name())
        .unwrap_or_default()
        .to_string_lossy();
    let taken: BTreeSet<VaultName> = registrations.keys().cloned().collect();
    Ok(Resolution::Unregistered(VaultName::suggested(
        &seed, &taken,
    )))
}

/// Why a resolution names no one registration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ResolveRefusal {
    /// The most specific root containing the directory is reached by more
    /// than one registration, and every name here reaches it. Neither root is
    /// under the other, so neither is more specific.
    AmbiguousRoot(AliasConflict),
    /// The directory is, or lies under by spelling, the recorded root of this
    /// registration, and the host cannot stat that root: it is missing,
    /// removed, or beneath a directory the host may not search. A root that
    /// stats and cannot be listed is not this refusal. The directory is not
    /// unregistered, and no name is suggested for it.
    RootUnavailable(Entry),
}

/// The registration among `registrations` whose root most specifically
/// contains `directory`, none where no root contains it, or the refusal where
/// that root is reached by more than one of them.
///
/// The registrations are keyed by name, so each name is one candidate and the
/// names a refusal gathers are distinct.
///
/// **Containment is judged on filesystem identity**, the one notion by which
/// the host decides two roots are one: a root contains the directory when the
/// directory's resolved spelling, or one of its ancestors, is the directory
/// that root resolves to. The caller passes the [`canonical_spelling`]
/// of the directory, so a `..` or a link in it is taken by the
/// filesystem and every ancestor walked is the directory it names; the
/// deepest ancestor that is some root is the most specific root, and a
/// sibling whose name merely begins with a root's name is a different
/// directory. A root spelled through a link, and two spellings of one root,
/// are judged as the directory they reach, which is also what makes two
/// registrations over one root a conflict here exactly as they are one at an
/// attach.
///
/// A directory that does not exist is judged on the spelling
/// [`canonical_spelling`] gives it: its components past what resolves have no
/// identity and contain nothing, and the ancestors that do resolve are walked
/// like any other. An ancestor the filesystem answers for with nothing, or
/// refuses to answer for, is no root here.
///
/// **A registered root the filesystem answers for with nothing, or refuses
/// to answer for, still holds the directories beneath its recorded path.**
/// Such a root has no identity to match, so the recorded spelling is matched
/// against the directory's [`canonical_spelling`] by whole components, and
/// where it is a prefix the answer is [`ResolveRefusal::RootUnavailable`],
/// unless a readable root found for the directory is more specific. A
/// directory no recorded root reaches is none.
///
/// The cost is one stat per registered root, one resolution of the directory,
/// and one stat per ancestor walked until one is a root — none of them taken
/// under the serving set's lock, and none where nothing is registered.
pub(crate) fn containing(
    registrations: &BTreeMap<VaultName, Entry>,
    directory: &Path,
) -> Result<Option<Entry>, ResolveRefusal> {
    let Ok(mut roots) = roots_by_identity(
        registrations
            .iter()
            .map(|(name, registration)| (name, registration.root.as_path())),
        |_, _| Ok::<(), Infallible>(()),
    );
    if registrations.is_empty() {
        return Ok(None);
    }
    let readable: BTreeSet<&VaultName> = roots.values().flatten().collect();
    let unavailable = unavailable_root(
        registrations
            .iter()
            .filter(|(name, _)| !readable.contains(name))
            .map(|(_, registration)| registration),
        directory,
    );
    let mut found = None;
    // With no readable root there is nothing to walk the ancestors against.
    let walked = !roots.is_empty();
    for ancestor in directory.ancestors().filter(|_| walked) {
        let Ok(Some(identity)) = path_identity(ancestor) else {
            continue;
        };
        let Some(reaching) = roots.remove(&identity) else {
            continue;
        };
        found = match AliasConflict::new(reaching.iter().cloned()) {
            Ok(conflict) => return Err(ResolveRefusal::AmbiguousRoot(conflict)),
            // One name reaches the root, so its registration is the answer.
            Err(_) => reaching
                .first()
                .and_then(|name| registrations.get(name))
                .cloned(),
        };
        break;
    }
    match (found, unavailable) {
        // A root the host cannot read is at least as specific as the one
        // found, so what lies beneath it is not the found root's to answer.
        (Some(found), Some(unavailable))
            if unavailable.root.as_path().components().count()
                > found.root.as_path().components().count() =>
        {
            Err(ResolveRefusal::RootUnavailable(unavailable))
        }
        (None, Some(unavailable)) => Err(ResolveRefusal::RootUnavailable(unavailable)),
        (found, _) => Ok(found),
    }
}

/// The most specific of the `unreadable` registrations whose recorded root
/// `directory` is, or lies under, by spelling: the root's path is a prefix of
/// the directory's, compared component by component and never as a string, so
/// a sibling whose name merely begins with the root's is not under it. The
/// longest root wins, and the first by name among equals.
///
/// A root the host cannot stat has no identity to match, so the only thing
/// to judge the directory against is the spelling the registry recorded.
///
/// The directory is judged at its [`canonical_spelling`] and at the spelling
/// its dangling links lead to. A root registered through a link is recorded
/// at the link's target, and once that target is gone the link dangles and
/// the canonical spelling keeps it as spelled. The second spelling is
/// resolved only when some registration is unreadable.
fn unavailable_root<'a>(
    unreadable: impl IntoIterator<Item = &'a Entry>,
    directory: &Path,
) -> Option<Entry> {
    let through_links = std::cell::LazyCell::new(|| canonical_spelling_through_links(directory));
    unreadable
        .into_iter()
        .filter(|registration| {
            let root = registration.root.as_path();
            directory.starts_with(root) || through_links.starts_with(root)
        })
        .max_by_key(|registration| {
            (
                registration.root.as_path().components().count(),
                std::cmp::Reverse(registration.name.clone()),
            )
        })
        .cloned()
}

/// The served `roots` grouped by the filesystem identity each resolves to,
/// with every name whose root reaches that identity: one stat per root.
///
/// A root the filesystem answers for with nothing is registrable rather than
/// resolved and joins no group. A root the filesystem refuses to answer for is
/// handed to `refused` with its name, which either passes over it — the root
/// joins no group — or ends the grouping with the error it returns.
fn roots_by_identity<'a, E>(
    roots: impl IntoIterator<Item = (&'a VaultName, &'a Path)>,
    mut refused: impl FnMut(&VaultName, Refusal) -> Result<(), E>,
) -> Result<BTreeMap<Identity, BTreeSet<VaultName>>, E> {
    let mut identities = BTreeMap::<Identity, BTreeSet<VaultName>>::new();
    for (name, root) in roots {
        match path_identity(root) {
            Ok(Some(identity)) => {
                identities.entry(identity).or_default().insert(name.clone());
            }
            Ok(None) => {}
            Err(refusal) => refused(name, refusal)?,
        }
    }
    Ok(identities)
}

/// Classify every root the host serves against the others, answering for
/// `requested` alone: the identity its root resolved to, and the conflict it
/// stands in where more than one served name reaches that root.
///
/// A refusal over `requested`'s own root is this read's refusal; a refusal over
/// any other root belongs to that name and is left for the read that asks about
/// it. A root the filesystem answers for with nothing is registrable rather
/// than resolved, and classifies against nothing.
pub(crate) fn recheck<'a>(
    roots: impl IntoIterator<Item = (&'a VaultName, &'a Path)>,
    requested: &VaultName,
) -> Result<RootReading, Refusal> {
    let identities = roots_by_identity(roots, |name, refusal| {
        if name == requested {
            Err(refusal)
        } else {
            Ok(())
        }
    })?;
    let resolved = identities
        .iter()
        .find_map(|(identity, names)| names.contains(requested).then_some(*identity));
    Ok(RootReading {
        identity: resolved,
        conflict: conflicts_from_identities(identities).remove(requested),
    })
}

fn conflicts_from_identities(
    identities: BTreeMap<Identity, BTreeSet<VaultName>>,
) -> BTreeMap<VaultName, AliasConflict> {
    let mut conflicts = BTreeMap::new();
    // A root one registration reaches is no conflict, and the floor the
    // conflict keeps is what says so: the names an identity gathered either
    // make a conflict or there was never one to record.
    for aliases in identities.into_values() {
        let Ok(conflict) = AliasConflict::new(aliases.iter().cloned()) else {
            continue;
        };
        for alias in aliases {
            conflicts.insert(alias, conflict.clone());
        }
    }
    conflicts
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // fixtures impersonate external filesystem retargets.
mod tests {
    use super::*;
    use norn_config::registry::{SchemaSource, VaultRoot};
    use norn_testkit::scratch::Scratch;

    fn entry(name: &str, root: &str) -> Entry {
        Entry::new(VaultName::new(name).unwrap(), VaultRoot::new(root).unwrap())
    }

    /// Classify `entries` as a host serving exactly those roots would.
    fn recheck_over(entries: &[Entry], requested: &VaultName) -> Result<RootReading, Refusal> {
        recheck(
            entries
                .iter()
                .map(|entry| (&entry.name, entry.root.as_path())),
            requested,
        )
    }

    /// A tree of one case's own: directories under one scratch root, created
    /// as the case names them.
    struct Tree(Scratch);

    impl Tree {
        fn new(label: &str) -> Self {
            Tree(Scratch::new(&format!("norn-host-resolve-{label}")))
        }

        /// The tree's root at its canonical spelling, which is how a
        /// registration records a root. A temporary directory is reached
        /// through a link on some hosts, and a root recorded as spelled there
        /// would match no directory by spelling.
        fn base(&self) -> std::path::PathBuf {
            canonical_spelling(self.0.root())
        }

        /// `relative` under the tree, created as a directory.
        fn dir(&self, relative: &str) -> std::path::PathBuf {
            let path = self.base().join(relative);
            std::fs::create_dir_all(&path).unwrap();
            path
        }

        /// `relative` under the tree, created as a link to `target`.
        fn link(&self, relative: &str, target: &Path) -> std::path::PathBuf {
            let path = self.base().join(relative);
            std::os::unix::fs::symlink(target, &path).unwrap();
            path
        }

        /// `relative` under the tree, created as nothing.
        fn path(&self, relative: &str) -> std::path::PathBuf {
            self.base().join(relative)
        }
    }

    fn served(name: &str, root: &Path) -> Entry {
        Entry::new(VaultName::new(name).unwrap(), VaultRoot::new(root).unwrap())
    }

    /// `registrations` keyed by name, as the serving set holds them.
    fn by_name(registrations: &[Entry]) -> BTreeMap<VaultName, Entry> {
        registrations
            .iter()
            .map(|registration| (registration.name.clone(), registration.clone()))
            .collect()
    }

    /// The name of the one registration `directory` resolves to among
    /// `registrations`, or nothing.
    fn resolved(registrations: &[Entry], directory: &Path) -> Option<String> {
        match resolution(&by_name(registrations), directory)
            .expect("the resolution names one registration or none")
        {
            Resolution::Registered(entry) => Some(entry.name.to_string()),
            Resolution::Unregistered(_) => None,
        }
    }

    /// Containment resolves to the most specific registered root (including
    /// exact root matches), uses whole path components so shared prefixes do
    /// not match, and returns `None` outside all roots.
    #[test]
    fn containing_resolves_nested_exact_prefix_and_uncontained_directories() {
        let tree = Tree::new("containment");
        let registrations = [
            served("notes", &tree.dir("notes")),
            served("work", &tree.dir("work")),
            served("outer", &tree.dir("vault")),
            served("inner", &tree.dir("vault/inner")),
            served("a", &tree.dir("v/a")),
        ];
        let cases = [
            ("contained", tree.dir("notes/journal/2026"), Some("notes")),
            ("nested inner", tree.dir("vault/inner/deep"), Some("inner")),
            ("nested outer", tree.dir("vault/beside"), Some("outer")),
            ("exact root", tree.path("vault/inner"), Some("inner")),
            ("prefix sibling", tree.dir("v/ab"), None),
            ("prefix sibling deep", tree.dir("v/ab/deeper"), None),
            ("uncontained", tree.dir("elsewhere"), None),
        ];
        for (label, dir, expected) in cases {
            assert_eq!(
                resolved(&registrations, &dir),
                expected.map(str::to_owned),
                "{label}"
            );
        }
    }

    /// Two registrations over one root refuse naming both, unless a single
    /// more specific registration shadows the alias pair.
    #[test]
    fn containing_refuses_ambiguous_alias_roots_unless_shadowed_by_more_specific_root() {
        let tree = Tree::new("ambiguous");
        let shared = tree.dir("shared");
        let alias = tree.link("alias", &shared);
        let pair = [served("beta", &alias), served("alpha", &shared)];
        assert_eq!(
            resolution(&by_name(&pair), &tree.dir("shared/sub")),
            Err(ResolveRefusal::AmbiguousRoot(
                AliasConflict::new([
                    VaultName::new("alpha").unwrap(),
                    VaultName::new("beta").unwrap(),
                ])
                .unwrap()
            ))
        );

        let with_inner = [
            served("alpha", &shared),
            served("beta", &alias),
            served("inner", &tree.dir("shared/inner")),
        ];
        assert_eq!(
            resolved(&with_inner, &tree.dir("shared/inner/deep")),
            Some("inner".to_owned())
        );
    }

    /// Containment follows symlinks on both the queried directory and
    /// registered roots, and `..` after a symlink leaves the link's target.
    #[test]
    fn containing_follows_symlinks_on_directories_roots_and_parent_steps() {
        let tree = Tree::new("links");
        let root = tree.dir("elsewhere/vault");
        tree.dir("elsewhere/vault/sub");
        let shortcut = tree.link("shortcut", &root);
        let target = tree.dir("target");
        let root_link = tree.link("root-link", &target);
        let registrations = [served("notes", &root), served("linked", &root_link)];

        assert_eq!(
            resolved(&registrations, &shortcut.join("sub")),
            Some("notes".to_owned())
        );
        assert_eq!(resolved(&registrations, &shortcut.join("..")), None);
        assert_eq!(
            resolved(&registrations, &tree.dir("target/sub")),
            Some("linked".to_owned())
        );
    }

    /// Absent directories are judged on their spelling beneath resolved
    /// ancestors (including symlinks and `..` stepping back into a symlink).
    #[test]
    fn containing_judges_absent_directories_and_links_after_parent_steps() {
        let tree = Tree::new("absent");
        let root = tree.dir("v/root");
        let other = tree.dir("other");
        tree.dir("other/r2/x");
        let shortcut = tree.link("shortcut", &root);
        tree.link("v/root/sub", &tree.path("other/r2"));
        tree.link("v/root/out", &tree.dir("elsewhere"));
        let registrations = [served("root", &root), served("other", &other)];

        assert_eq!(
            resolved(&registrations, &tree.path("v/root/not/yet")),
            Some("root".to_owned())
        );
        assert_eq!(
            resolved(&registrations, &shortcut.join("not-yet")),
            Some("root".to_owned())
        );
        assert_eq!(resolved(&registrations, &tree.path("nowhere/yet")), None);
        assert_eq!(
            resolved(&registrations, &root.join("notyet/../sub/x")),
            Some("other".to_owned())
        );
        assert_eq!(resolved(&registrations, &root.join("notyet/../out")), None);
    }

    /// Ancestors the filesystem refuses to stat (names beneath a regular
    /// file, symlink loops) are passed over while healthy roots still answer,
    /// and a directory under a registered root it refuses to stat is refused.
    #[test]
    fn containing_skips_unstatable_ancestors_and_roots() {
        let tree = Tree::new("refused");
        let root = tree.dir("vault");
        std::fs::write(tree.path("vault/file.md"), b"").unwrap();
        tree.link("vault/loop", &tree.path("vault/loop"));
        let broken_root = tree.link("broken-loop", &tree.path("broken-loop"));

        assert!(path_identity(&tree.path("vault/file.md/sub")).is_err());
        assert!(path_identity(&tree.path("vault/loop")).is_err());
        assert!(path_identity(&broken_root).is_err());

        let registrations = [served("broken", &broken_root), served("notes", &root)];
        assert_eq!(
            resolved(&registrations, &tree.path("vault/file.md/sub")),
            Some("notes".to_owned())
        );
        assert_eq!(
            resolved(&registrations, &tree.path("vault/loop/sub")),
            Some("notes".to_owned())
        );
        assert_eq!(
            resolved(&registrations, &tree.dir("vault/sub")),
            Some("notes".to_owned())
        );
        // A root the filesystem refuses to stat still holds what lies beneath
        // its recorded path: that is not an unregistered directory.
        assert_eq!(
            unavailable(&registrations, &tree.path("broken-loop/sub")),
            Some("broken".to_owned())
        );
    }

    /// The name of the registration whose unreadable root `directory` is
    /// under, when the resolution refuses with one.
    fn unavailable(registrations: &[Entry], directory: &Path) -> Option<String> {
        match resolution(&by_name(registrations), directory) {
            Err(ResolveRefusal::RootUnavailable(entry)) => Some(entry.name.to_string()),
            _ => None,
        }
    }

    /// **A directory at or under the recorded root of a registration whose
    /// root is missing is refused, by whole components; one no recorded root
    /// reaches is none; a more specific readable root still answers.**
    #[test]
    fn containing_refuses_directories_under_a_missing_registered_root() {
        let tree = Tree::new("unavailable");
        let gone = tree.dir("gone");
        let sibling = tree.dir("gone-too");
        let outer = tree.dir("outer");
        let inner = tree.dir("outer/inner");
        let deep = tree.dir("outer/inner/deep");
        std::fs::remove_dir_all(&gone).unwrap();
        std::fs::remove_dir_all(&inner).unwrap();
        let readable_inner = tree.dir("outer/kept");
        let registrations = [
            served("gone", &gone),
            served("sibling", &sibling),
            served("outer", &outer),
            served("inner", &inner),
            served("kept", &readable_inner),
        ];
        for directory in [
            gone.clone(),
            gone.join("sub/dir"),
            deep.clone(),
            inner.clone(),
        ] {
            let expected = if directory.starts_with(&gone) {
                "gone"
            } else {
                "inner"
            };
            assert_eq!(
                unavailable(&registrations, &directory),
                Some(expected.to_owned()),
                "{}",
                directory.display()
            );
        }
        // Not under it by component, though its spelling begins with the name.
        assert_eq!(resolved(&registrations, &tree.dir("gone2")), None);
        assert_eq!(unavailable(&registrations, &tree.path("gone2")), None);
        assert_eq!(
            resolved(&registrations, &readable_inner),
            Some("kept".to_owned())
        );
        assert_eq!(
            resolved(&registrations, &outer.join("other")),
            Some("outer".to_owned())
        );
        // Nothing but an unreadable root registered: the directory under it
        // is still refused, and one outside it is none.
        let only = [served("gone", &gone)];
        assert_eq!(unavailable(&only, &gone.join("x")), Some("gone".to_owned()));
        assert_eq!(resolved(&only, &tree.dir("elsewhere")), None);
    }

    /// **A directory reached through a link that dangles, because the
    /// registered root it pointed at is gone, is refused like one spelled
    /// under that root.** The registry records the link's target, and the
    /// directory's canonical spelling keeps a dangling link as spelled.
    #[test]
    fn containing_refuses_a_directory_reached_through_a_link_to_a_missing_registered_root() {
        let tree = Tree::new("unavailable-link");
        let target = tree.dir("target");
        let link = tree.link("link", &target);
        let registrations = [served("linked", &canonical_spelling(&target))];
        assert_eq!(
            resolved(&registrations, &link.join("sub")),
            Some("linked".to_owned())
        );
        std::fs::remove_dir_all(&target).unwrap();
        for directory in [link.clone(), link.join("sub"), target.join("sub")] {
            assert_eq!(
                unavailable(&registrations, &directory),
                Some("linked".to_owned()),
                "{}",
                directory.display()
            );
        }
        // A link that dangles toward a path no registration records is none.
        let stray = tree.link("stray", &tree.path("nowhere"));
        assert_eq!(resolved(&registrations, &stray.join("sub")), None);
        assert_eq!(unavailable(&registrations, &stray.join("sub")), None);
    }

    /// The registry's sanity over `registrations`, as a doctor reads it.
    fn sanity_over(registrations: &[Entry]) -> RegistrySanity {
        sanity(registrations)
    }

    fn name(name: &str) -> VaultName {
        VaultName::new(name).unwrap()
    }

    /// **Distinct readable roots (and empty registries) are sound; absent
    /// roots are reported missing without affecting healthy neighbors.**
    #[test]
    fn sanity_accepts_distinct_readable_roots_and_reports_missing_roots() {
        let tree = Tree::new("sanity-sound-missing");
        let notes = tree.dir("notes");
        let work = tree.dir("work");
        assert_eq!(
            sanity_over(&[served("notes", &notes), served("work", &work)]),
            RegistrySanity::sound()
        );
        assert_eq!(sanity_over(&[]), RegistrySanity::sound());
        assert_eq!(
            sanity_over(&[served("gone", &tree.path("gone")), served("notes", &notes)]),
            RegistrySanity::problems([RegistryProblem::root_missing(name("gone"))]).unwrap()
        );
    }

    /// **Registrations sharing a root via symlink report one duplicate-root
    /// problem, and non-directory or looping roots report `RootUnreadable`.**
    #[cfg(unix)]
    #[test]
    fn sanity_reports_duplicate_and_unreadable_roots() {
        let tree = Tree::new("sanity-dup-unreadable");
        let shared = tree.dir("shared");
        let registrations = [
            served("alpha", &shared),
            served("beta", &tree.link("alias", &shared)),
            served("gamma", &tree.dir("gamma")),
        ];
        assert_eq!(
            sanity_over(&registrations),
            RegistrySanity::problems([RegistryProblem::duplicate_root(
                NameSet::new([name("alpha"), name("beta")]).unwrap()
            )])
            .unwrap()
        );

        let looping = tree.link("loop", &tree.path("loop"));
        let file = tree.path("file");
        std::fs::write(&file, b"").unwrap();
        let RegistrySanity::Problems { problems, .. } =
            sanity_over(&[served("file", &file), served("looping", &looping)])
        else {
            panic!("a registry over a file and a loop is sound");
        };
        let unreadable: Vec<&VaultName> = problems
            .iter()
            .map(|problem| match problem {
                RegistryProblem::RootUnreadable { name, detail, .. } if !detail.is_empty() => name,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(unreadable, [&name("file"), &name("looping")]);
    }

    /// A registration whose schema source is `source`, over `root`.
    fn sourced(name: &str, root: &Path, source: &Path) -> Entry {
        served(name, root).with_schema_source(SchemaSource::new(source).unwrap())
    }

    /// **Registrations reaching one schema file via symlink or hard link are
    /// reported as a shared schema naming them all.**
    #[cfg(unix)]
    #[test]
    fn sanity_detects_shared_schemas_across_symlinks_and_hard_links() {
        let tree = Tree::new("sanity-shared-schema");
        let (alpha, beta) = (tree.dir("alpha"), tree.dir("beta"));
        std::fs::create_dir_all(alpha.join(".norn")).unwrap();
        let schema = alpha.join(".norn/schema.yaml");
        std::fs::write(&schema, b"").unwrap();
        let sym_regs = [
            served("alpha", &alpha),
            sourced("beta", &beta, &tree.link("beta-schema.yaml", &schema)),
            served("gamma", &tree.dir("gamma")),
        ];
        let expected = RegistrySanity::problems([RegistryProblem::shared_schema(
            NameSet::new([name("alpha"), name("beta")]).unwrap(),
        )])
        .unwrap();
        assert_eq!(sanity_over(&sym_regs), expected);

        let hard = tree.path("hard.yaml");
        std::fs::hard_link(&schema, &hard).unwrap();
        assert_eq!(
            sanity_over(&[served("alpha", &alpha), sourced("beta", &beta, &hard)]),
            expected
        );
    }

    /// **A schema file that is not there yet is shared by the spelling two
    /// sources give it**, and vaults whose default schemas are both absent
    /// share nothing.
    #[test]
    fn an_absent_schema_file_is_shared_only_by_a_spelling_both_name() {
        let tree = Tree::new("sanity-absent-schema");
        let (alpha, beta) = (tree.dir("alpha"), tree.dir("beta"));
        let absent = tree.path("elsewhere/schema.yaml");
        assert_eq!(
            sanity_over(&[served("alpha", &alpha), served("beta", &beta)]),
            RegistrySanity::sound()
        );
        assert_eq!(
            sanity_over(&[
                sourced("alpha", &alpha, &absent),
                sourced("beta", &beta, &absent)
            ]),
            RegistrySanity::problems([RegistryProblem::shared_schema(
                NameSet::new([name("alpha"), name("beta")]).unwrap()
            )])
            .unwrap()
        );
    }

    /// **Names sharing a root leave to the duplicate root only the default
    /// schema file the root gives them**: sources they also share are a second
    /// cause and named, and defaults shared with no root in common are named.
    #[cfg(unix)]
    #[test]
    fn only_a_default_schema_shared_through_one_root_is_the_duplicate_roots_to_name() {
        let tree = Tree::new("sanity-duplicate-root-schema");
        let shared = tree.dir("shared");
        let alias = tree.link("alias", &shared);
        let third = tree.path("third.yaml");
        let duplicate = || {
            RegistryProblem::duplicate_root(NameSet::new([name("alpha"), name("beta")]).unwrap())
        };

        let both_sourced = [
            sourced("alpha", &shared, &third),
            sourced("beta", &alias, &third),
        ];
        assert_eq!(
            sanity_over(&both_sourced),
            RegistrySanity::problems([
                duplicate(),
                RegistryProblem::shared_schema(
                    NameSet::new([name("alpha"), name("beta")]).unwrap()
                ),
            ])
            .unwrap(),
            "a source both name outlives a fix of their root"
        );

        let one_sourced_apart = [
            served("alpha", &shared),
            served("beta", &alias),
            sourced("gamma", &alias, &tree.path("gamma.yaml")),
        ];
        assert_eq!(
            sanity_over(&one_sourced_apart),
            RegistrySanity::problems([RegistryProblem::duplicate_root(
                NameSet::new([name("alpha"), name("beta"), name("gamma")]).unwrap()
            )])
            .unwrap(),
            "the defaults two of three names share are the root's"
        );

        let norn = tree.dir("common/.norn");
        let (delta, epsilon) = (tree.dir("delta"), tree.dir("epsilon"));
        std::os::unix::fs::symlink(&norn, delta.join(".norn")).unwrap();
        std::os::unix::fs::symlink(&norn, epsilon.join(".norn")).unwrap();
        assert_eq!(
            sanity_over(&[served("delta", &delta), served("epsilon", &epsilon)]),
            RegistrySanity::problems([RegistryProblem::shared_schema(
                NameSet::new([name("delta"), name("epsilon")]).unwrap()
            )])
            .unwrap(),
            "defaults shared through a linked .norn share no root"
        );
    }

    /// **Absent schema sources reached through a linked ancestor or a dangling
    /// link to another vault's default location are detected as shared.**
    #[cfg(unix)]
    #[test]
    fn absent_and_dangling_linked_schema_sources_are_detected_as_shared() {
        let tree = Tree::new("sanity-absent-dangling-schema");
        let (alpha, beta) = (tree.dir("alpha"), tree.dir("beta"));
        let through = tree.link("alink", &alpha).join(".norn/schema.yaml");
        assert!(
            unshared_schema(
                &[served("alpha", &alpha)],
                &sourced("beta", &beta, &through)
            )
            .is_err()
        );

        let dangling_dir = tree.link("dangling-dir", &alpha.join(".norn"));
        let candidate = sourced("beta", &beta, &dangling_dir.join("schema.yaml"));
        assert!(unshared_schema(&[served("alpha", &alpha)], &candidate).is_err());

        std::fs::create_dir_all(alpha.join(".norn")).unwrap();
        let file_link = tree.link("file-link.yaml", &alpha.join(".norn/schema.yaml"));
        let registrations = [served("alpha", &alpha), sourced("beta", &beta, &file_link)];
        assert_eq!(
            sanity_over(&registrations),
            RegistrySanity::problems([RegistryProblem::shared_schema(
                NameSet::new([name("alpha"), name("beta")]).unwrap()
            )])
            .unwrap(),
            "a source that is itself a dangling link to another vault's absent default"
        );
    }

    /// Only a change of the file a registration is served under is a move of
    /// its schema file: a root that moves under a source leaves the file where
    /// it was.
    #[test]
    fn a_root_move_under_a_schema_source_does_not_move_the_schema_file() {
        let source = SchemaSource::new("/schemas/one.yaml").unwrap();
        let other = SchemaSource::new("/schemas/two.yaml").unwrap();
        let plain = |root: &str| served("alpha", Path::new(root));
        let sourced_at =
            |root: &str, source: &SchemaSource| plain(root).with_schema_source(source.clone());
        assert!(!schema_file_moves(
            &sourced_at("/a", &source),
            &sourced_at("/b", &source)
        ));
        assert!(schema_file_moves(
            &sourced_at("/a", &source),
            &sourced_at("/a", &other)
        ));
        assert!(schema_file_moves(&plain("/a"), &plain("/b")));
        assert!(schema_file_moves(&plain("/a"), &sourced_at("/a", &source)));
        assert!(!schema_file_moves(&plain("/a"), &plain("/a")));
    }

    /// A conflict is between at least two registrations, and the floor is the
    /// name set's: a caller that collected one name or none has no conflict to
    /// raise and is told so at construction, so no later reader holds a
    /// duplicate-root refusal that names one vault.
    #[test]
    fn a_conflict_refuses_a_root_only_one_registration_reaches() {
        let alpha = VaultName::new("alpha").unwrap();
        assert!(AliasConflict::new([]).is_err());
        assert!(AliasConflict::new([alpha.clone()]).is_err());
        assert!(AliasConflict::new([alpha.clone(), alpha.clone()]).is_err());
        let beta = VaultName::new("beta").unwrap();
        assert_eq!(
            AliasConflict::new([beta.clone(), alpha.clone()])
                .expect("two distinct registrations")
                .aliases()
                .names(),
            [alpha, beta]
        );
    }

    /// Recheck records no conflict for a lone root, reports the whole conflict
    /// for every alias of a duplicated root, permits missing roots with no
    /// identity, and resolves only the requested entry's identity among many.
    #[test]
    fn recheck_classifies_single_alias_missing_and_distinct_roots() {
        assert!(
            recheck_over(&[entry("alpha", "/tmp")], &name("alpha"))
                .unwrap()
                .conflict
                .is_none()
        );

        let aliases = [entry("alpha", "/tmp"), entry("beta", "/tmp/.")];
        let expected = vec![name("alpha"), name("beta")];
        for requested in &expected {
            assert_eq!(
                recheck_over(&aliases, requested)
                    .unwrap()
                    .conflict
                    .unwrap()
                    .aliases()
                    .names(),
                expected
            );
        }

        let missing = recheck_over(
            &[entry("later", "/tmp/norn-host-root-that-does-not-exist")],
            &name("later"),
        )
        .unwrap();
        assert!(missing.conflict.is_none());
        assert!(missing.identity.is_none());

        let scratch = Scratch::new("norn-host-registry-requested-identity");
        let alpha_root = scratch.root().join("alpha");
        let beta_root = scratch.root().join("beta");
        std::fs::create_dir_all(&alpha_root).unwrap();
        std::fs::create_dir_all(&beta_root).unwrap();
        let alpha = name("alpha");
        let beta = name("beta");
        let entries = [
            Entry::new(alpha.clone(), VaultRoot::new(&alpha_root).unwrap()),
            Entry::new(beta.clone(), VaultRoot::new(&beta_root).unwrap()),
        ];
        let alpha_identity = path_identity(&alpha_root).unwrap();
        let beta_identity = path_identity(&beta_root).unwrap();
        assert!(
            alpha_identity.is_some() && alpha_identity != beta_identity,
            "the two roots are one root, so nothing here can tell them apart"
        );
        for (requested, expected_id) in [(&alpha, alpha_identity), (&beta, beta_identity)] {
            assert_eq!(
                recheck_over(&entries, requested).unwrap().identity,
                expected_id,
                "the recheck over {requested:?} resolved another registered root"
            );
        }
    }

    /// Recheck isolates an unreadable root's refusal so healthy entries still
    /// resolve and global alias conflicts (via `.` or symlink) still classify.
    #[cfg(unix)]
    #[test]
    fn recheck_isolates_unrelated_identity_refusals_while_preserving_healthy_and_alias_classifications()
     {
        use std::os::unix::fs::symlink;

        let scratch = Scratch::new("norn-host-registry-refusal-isolation");
        let base = scratch.root();
        let healthy = base.join("healthy");
        let refused = base.join("refused");
        std::fs::create_dir_all(&healthy).unwrap();
        symlink("refused", &refused).unwrap();

        let healthy_entries = [
            Entry::new(name("healthy"), VaultRoot::new(&healthy).unwrap()),
            Entry::new(name("refused"), VaultRoot::new(&refused).unwrap()),
        ];
        let healthy_reading =
            recheck_over(&healthy_entries, &name("healthy")).expect("the healthy root reads");
        assert!(healthy_reading.conflict.is_none());
        assert!(healthy_reading.identity.is_some());
        assert!(recheck_over(&healthy_entries, &name("refused")).is_err());

        let dot_alias_entries = [
            Entry::new(name("healthy"), VaultRoot::new(&healthy).unwrap()),
            Entry::new(
                name("healthy-alias"),
                VaultRoot::new(healthy.join(".")).unwrap(),
            ),
            Entry::new(name("refused"), VaultRoot::new(&refused).unwrap()),
        ];
        assert_eq!(
            recheck_over(&dot_alias_entries, &name("healthy"))
                .expect("an unrelated refusal must not reach the healthy root")
                .conflict
                .unwrap()
                .aliases()
                .names(),
            vec![name("healthy"), name("healthy-alias")]
        );
        assert!(recheck_over(&dot_alias_entries, &name("refused")).is_err());

        let shared = base.join("shared");
        let sym_alias = base.join("alias");
        std::fs::create_dir_all(&shared).unwrap();
        symlink(&shared, &sym_alias).unwrap();
        let sym_entries = [
            Entry::new(name("alpha"), VaultRoot::new(&shared).unwrap()),
            Entry::new(name("beta"), VaultRoot::new(&sym_alias).unwrap()),
            Entry::new(name("refused"), VaultRoot::new(&refused).unwrap()),
        ];
        assert_eq!(
            recheck_over(&sym_entries, &name("alpha"))
                .unwrap()
                .conflict
                .unwrap()
                .aliases()
                .names(),
            vec![name("alpha"), name("beta")]
        );
    }
}
