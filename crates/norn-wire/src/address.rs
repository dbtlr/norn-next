//! Where a request finds a vault, and the recorded paths a registration is
//! built out of.
//!
//! **A path here is a grammar, not a string.** Two demands, and they are one
//! grammar because every path a registration records or is built under has
//! both. *Absolute*, because a relative path names a different directory to
//! every process that reads it, and this state is read by a service, a CLI and
//! a shim in three different working directories. *UTF-8*, because a recorded
//! path crosses this seam as a string and is written into a text file at rest:
//! bytes that are not text survive neither trip, and rendering them lossily
//! would report success over a different directory from the one that was
//! asked for.
//!
//! **The wire form holds the text, not the platform path.** The constructor
//! refuses everything that is not UTF-8, so the string *is* the path, and
//! [`VaultRoot::as_path`] is a borrow of it rather than a second
//! representation that could disagree with the first.
//!
//! **The read path is the constructor**, as it is for
//! [`VaultName`]: a string that is empty, relative or
//! otherwise outside the grammar has no representation on either side of the
//! seam, so nothing downstream asks whether the path it holds was checked. The
//! advertised schema says the string is absolute in words rather than in a
//! `pattern`, because absoluteness is a platform question and no regular
//! expression decides it.
//!
//! **One refusal type for every path grammar.** A root and a schema source are
//! refused for the same two reasons, a document path for one of its own, and
//! the refusal names which of them was offered, so the sentence a person reads
//! is about their argument rather than about a rule.
//!
//! **Three path grammars are spelled here**, over the one absolute-UTF-8
//! grammar [`absolute_path`] holds them all to: [`VaultRoot`], the directory a
//! vault is rooted at; [`SchemaSource`], the file a vault's schema is read
//! from; and [`Directory`], a directory a client asks a question about. A
//! directory is its own type because it is not a root: a client asking which
//! vault contains where it is running passes a directory anywhere under a
//! root, and typing it as a root would say the client had named one.
//!
//! **A vault address names a registration.** Every operation over a vault
//! names one this installation holds (ADR 0033). An explicit name selects
//! the registration serving it at admission. A resolved address also requires
//! that the registration still equals the one selected by directory.

use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::name::VaultName;
use crate::status::Registration;

/// What a path refused for not being text is told.
const NOT_TEXT: &str =
    "a path here crosses the seam as a string and is written into a text file, so it is UTF-8";

/// What a path refused for being relative is told.
const NOT_ABSOLUTE: &str =
    "a path here is absolute, because it is read by processes whose working directories differ";

/// A string that spells no path this vocabulary records.
///
/// It carries what was offered, which path grammar refused it, and what that
/// grammar wanted, because a person who typed one is the reader of all
/// three.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IllegalPath {
    /// What was offered, as text. A path that was not text at all is carried
    /// as its lossy rendering: the refusal exists to be read, so a reader is
    /// shown the path the way the platform displays it rather than handed
    /// bytes, and the rendering may differ from what was typed exactly where
    /// the bytes are what earned the refusal.
    path: String,
    what: &'static str,
    problem: &'static str,
}

impl IllegalPath {
    /// The refusal that `path` is no `what`, for `problem`.
    ///
    /// Every path grammar in the vocabulary refuses through this one type, so
    /// a person who typed a root, a schema source or a document path reads one
    /// sentence shape whichever of them they typed.
    pub(crate) fn new(path: impl Into<String>, what: &'static str, problem: &'static str) -> Self {
        IllegalPath {
            path: path.into(),
            what,
            problem,
        }
    }

    /// The path that was offered, as text. A path that is not UTF-8 is carried
    /// as its lossy rendering rather than reproduced: the bytes are what
    /// earned the refusal, and what a person reads is the path as the platform
    /// displays it.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Which path it was meant to be: a vault root, a schema source, a
    /// document path, or one of the machine-local bases.
    pub const fn what(&self) -> &'static str {
        self.what
    }

    /// What the grammar wanted instead.
    pub const fn problem(&self) -> &'static str {
        self.problem
    }
}

impl fmt::Display for IllegalPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` is not a {}: {}",
            self.path, self.what, self.problem
        )
    }
}

impl std::error::Error for IllegalPath {}

/// `path` as text, if it is a path this vocabulary records: absolute, and
/// UTF-8.
///
/// `what` names which path it is, so the refusal reads as a sentence about the
/// caller's argument.
fn text_of<'a>(path: &'a Path, what: &'static str) -> Result<&'a str, IllegalPath> {
    let Some(text) = path.to_str() else {
        return Err(IllegalPath::new(path.display().to_string(), what, NOT_TEXT));
    };
    if !path.is_absolute() {
        return Err(IllegalPath::new(text, what, NOT_ABSOLUTE));
    }
    Ok(text)
}

/// `path`, if it is a path this vocabulary records: absolute, and UTF-8.
///
/// The one grammar every recorded path is held to, exposed for the paths that
/// are checked by it without being wrapped in a type of their own — the
/// machine-local config and data bases.
pub fn absolute_path(path: PathBuf, what: &'static str) -> Result<PathBuf, IllegalPath> {
    text_of(&path, what)?;
    Ok(path)
}

/// A vault's root directory: an absolute UTF-8 path.
///
/// On the wire a root is the string itself: `"/home/person/notes"`. Whether it
/// exists, whether it is a directory, and whether it is the same directory as
/// another root are filesystem questions this type does not ask.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct VaultRoot(String);

impl VaultRoot {
    /// What a refusal calls this path.
    const WHAT: &'static str = "vault root";

    /// The root `path` names, or the reason it names none.
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, IllegalPath> {
        let path = path.into();
        Ok(VaultRoot(text_of(&path, VaultRoot::WHAT)?.to_string()))
    }

    /// The root as the platform path it addresses.
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }

    /// The root as the text it is recorded and carried as.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for VaultRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for VaultRoot {
    /// A root arrives as the string it is written as and is read through the
    /// grammar, so a root that crossed is a root that parsed.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        VaultRoot::new(text).map_err(D::Error::custom)
    }
}

impl JsonSchema for VaultRoot {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("VaultRoot")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::VaultRoot")
    }

    /// A string with the grammar stated in words. There is no `pattern`:
    /// whether a path is absolute is a platform question, and a regular
    /// expression that answered it on one platform would answer it wrongly on
    /// another.
    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "A vault's root directory: an absolute UTF-8 path.",
        })
    }
}

/// Where a vault's schema is read from, when it is not the in-vault default:
/// an absolute UTF-8 path.
///
/// On the wire a source is the string itself. Whether the file exists, and
/// what is in it, belong to whoever resolves the entry.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct SchemaSource(String);

impl SchemaSource {
    /// What a refusal calls this path.
    const WHAT: &'static str = "schema source";

    /// The schema source `path` names, or the reason it names none.
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, IllegalPath> {
        let path = path.into();
        Ok(SchemaSource(
            text_of(&path, SchemaSource::WHAT)?.to_string(),
        ))
    }

    /// The source as the platform path it addresses.
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }

    /// The source as the text it is recorded and carried as.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SchemaSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SchemaSource {
    /// A source arrives as the string it is written as and is read through the
    /// grammar, so a source that crossed is a source that parsed.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        SchemaSource::new(text).map_err(D::Error::custom)
    }
}

impl JsonSchema for SchemaSource {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("SchemaSource")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::SchemaSource")
    }

    /// A string with the grammar stated in words, on the same terms as
    /// [`VaultRoot`]'s.
    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "Where a vault's schema is read from: an absolute UTF-8 path.",
        })
    }
}

/// A directory a client asks about: an absolute UTF-8 path.
///
/// On the wire a directory is the string itself:
/// `"/home/person/notes/journal"`. It is not a vault root and is not asserted
/// to be one — a client asking which vault it is running in passes its own
/// working directory, which sits anywhere under a root or under none.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct Directory(String);

impl Directory {
    /// What a refusal calls this path.
    const WHAT: &'static str = "directory";

    /// The directory `path` names, or the reason it names none.
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, IllegalPath> {
        let path = path.into();
        Ok(Directory(text_of(&path, Directory::WHAT)?.to_string()))
    }

    /// The directory as the platform path it addresses.
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }

    /// The directory as the text it is carried as.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Directory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Directory {
    /// A directory arrives as the string it is written as and is read through
    /// the grammar, so a directory that crossed is a directory that parsed.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        Directory::new(text).map_err(D::Error::custom)
    }
}

impl JsonSchema for Directory {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Directory")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::Directory")
    }

    /// A string with the grammar stated in words, on the same terms as
    /// [`VaultRoot`]'s.
    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "A directory a client asks about: an absolute UTF-8 path.",
        })
    }
}

/// A filesystem-watch backend a registration pins in place of the platform's
/// native one.
///
/// On the wire a backend is the flat string itself: `"poll"`. Absence of the
/// field is the native backend, which is why nothing here spells one: a
/// registration says something about watching only when the native backend
/// does not work for its root.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PollBackend {
    /// Walk the tree on an interval instead of subscribing to the platform's
    /// notification API.
    Poll,
}

impl PollBackend {
    /// Every backend the vocabulary holds, in declaration order.
    pub const ALL: [PollBackend; 1] = [PollBackend::Poll];

    /// The backend as the string it is on the wire and at rest.
    pub const fn as_str(&self) -> &'static str {
        match self {
            PollBackend::Poll => "poll",
        }
    }
}

impl fmt::Display for PollBackend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A string that spells no watch backend the vocabulary holds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnknownPollBackend;

impl fmt::Display for UnknownPollBackend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the string spells no watch backend")
    }
}

impl std::error::Error for UnknownPollBackend {}

impl TryFrom<&str> for PollBackend {
    type Error = UnknownPollBackend;

    /// The backend a string names, found by walking [`PollBackend::ALL`]
    /// against the strings [`PollBackend::as_str`] hands out: reading a
    /// backend back is the inverse of writing it.
    fn try_from(string: &str) -> Result<Self, UnknownPollBackend> {
        Self::ALL
            .into_iter()
            .find(|backend| backend.as_str() == string)
            .ok_or(UnknownPollBackend)
    }
}

/// The subject of an edit or removal in the registry. An explicit name
/// stays a string. Passing the resolution itself makes the change conditional
/// and prevents an older host from silently ignoring the precondition.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum RegistrationTarget {
    /// The current registration for a name.
    Name(VaultName),
    /// Only this registration.
    Resolved(Box<Registration>),
}

impl RegistrationTarget {
    /// Require the registration returned by a directory lookup.
    pub fn resolved(registration: Registration) -> Self {
        Self::Resolved(Box::new(registration))
    }

    /// The registry key in either form.
    pub const fn registered_name(&self) -> &VaultName {
        match self {
            Self::Name(name) => name,
            Self::Resolved(registration) => &registration.name,
        }
    }

    /// Select the same registration for a vault-scoped operation.
    pub fn into_address(self) -> VaultAddress {
        match self {
            Self::Name(name) => VaultAddress::name(name),
            Self::Resolved(registration) => VaultAddress::Resolved { registration },
        }
    }
}

/// How a request addresses the vault it is about.
///
/// On the wire an address is an object tagged `by`:
/// `{"by":"name","name":"notes"}` selects the current registration by name.
/// `{"by":"resolved","registration":{…}}` requires that the named
/// registration still matches the one returned by `vault resolve`. A host
/// that predates the precondition rejects the unknown tag.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "by", rename_all = "snake_case")]
#[non_exhaustive]
pub enum VaultAddress {
    /// A name this installation's registry holds.
    #[non_exhaustive]
    Name {
        /// The registered name.
        name: VaultName,
    },
    /// A registered name conditional on its registration still matching.
    #[non_exhaustive]
    Resolved {
        /// The registration returned by the host.
        registration: Box<Registration>,
    },
}

/// A vault address as a plan writes it: its tag and its
/// keys and no other.
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
enum PlanVaultAddress {
    Name { name: VaultName },
    Resolved { registration: PlanRegistration },
}

/// Plans reject extra keys even inside a precondition. A registration
/// read in a report still ignores additions from later hosts.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
struct PlanRegistration {
    #[serde(flatten)]
    registration: Registration,
}

/// A vault address read as a plan reads one: an unknown
/// key is refused, where an answer drops it.
pub(crate) fn plan_vault_address<'de, D>(deserializer: D) -> Result<VaultAddress, D::Error>
where
    D: Deserializer<'de>,
{
    match PlanVaultAddress::deserialize(deserializer)? {
        PlanVaultAddress::Name { name } => Ok(VaultAddress::name(name)),
        PlanVaultAddress::Resolved { registration } => {
            Ok(VaultAddress::resolved(registration.registration))
        }
    }
}

/// The schema of a vault address a plan carries: the
/// answer's, with each branch closed. Written inline because a closed `$ref`
/// target would close the address for the answers too.
pub(crate) fn plan_vault_address_schema(generator: &mut SchemaGenerator) -> Schema {
    PlanVaultAddress::json_schema(generator)
}

impl VaultAddress {
    /// A vault addressed by its registered `name`.
    pub const fn name(name: VaultName) -> Self {
        VaultAddress::Name { name }
    }

    /// Address the registration a directory resolved to.
    pub fn resolved(registration: Registration) -> Self {
        Self::Resolved {
            registration: Box::new(registration),
        }
    }

    /// Whether `current` satisfies this address, including its precondition.
    pub fn matches(&self, current: &Registration) -> bool {
        match self {
            Self::Name { name } => name == &current.name,
            Self::Resolved { registration } => registration.as_ref() == current,
        }
    }

    /// The registered name this address names.
    pub const fn registered_name(&self) -> &VaultName {
        match self {
            VaultAddress::Name { name } => name,
            VaultAddress::Resolved { registration } => &registration.name,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An address names the registration it was built from.
    #[test]
    fn an_address_names_its_registration() {
        let name = VaultName::new("notes").expect("a legal vault name");
        assert_eq!(VaultAddress::name(name.clone()).registered_name(), &name);
    }
}
