//! The vault schema's `paths.exclude`, read as the filesystem seam's declared
//! exclusion.
//!
//! The schema owns the grammar and `norn-fs` owns where a path is asked
//! about; this module is the one place the two meet. Every walk, reach and
//! plan the host opens over a vault reads the declaration through the
//! [`norn_fs::ExclusionSpec`] the host builds here, so a place the schema
//! keeps out of the vault is the same nothing to a heal, a watcher event, a
//! preview and an apply.

use std::sync::Arc;

use norn_config::schema::{CaseFold, Pattern, VaultSchema};
use norn_fs::{CaseSensitivity, DeclaredExclusion};

/// The places one schema keeps out of the vault: its `paths.exclude`
/// patterns, matched under the case behavior the vault root proved.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct SchemaExclusion {
    patterns: Vec<Pattern>,
}

impl SchemaExclusion {
    /// The declared exclusion `schema` states, or `None` where it states
    /// none: a vault that declares no exclusion asks the seam nothing, so its
    /// walks cost what they did before the setting existed.
    pub(crate) fn of(schema: &VaultSchema) -> Option<Arc<dyn DeclaredExclusion>> {
        (!schema.exclude().is_empty()).then(|| {
            Arc::new(SchemaExclusion {
                patterns: schema.exclude().to_vec(),
            }) as Arc<dyn DeclaredExclusion>
        })
    }
}

impl DeclaredExclusion for SchemaExclusion {
    fn names(&self, path: &str, case: CaseSensitivity) -> bool {
        // The seam's fold is ASCII's, which is the fold the pattern grammar
        // names for a root that folds.
        let case = match case {
            CaseSensitivity::Sensitive => CaseFold::Exact,
            CaseSensitivity::Insensitive => CaseFold::Ascii,
        };
        self.patterns
            .iter()
            .any(|pattern| pattern.matches(path, case))
    }
}

/// Whether `old` and `new` keep different places out of the vault: the one
/// question a schema reload asks before it decides whether the vault's
/// membership, and not only its judgment, moved.
pub(crate) fn scope_moved(old: &VaultSchema, new: &VaultSchema) -> bool {
    old.exclude() != new.exclude()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use norn_fs::{Excluded, Exclusions, PathNormalizer};

    use super::*;

    fn schema(exclude: &str) -> VaultSchema {
        VaultSchema::parse(format!("version: 1\npaths:\n  exclude: {exclude}\n").as_bytes())
            .expect("a schema")
    }

    /// The schema's patterns decide membership through the seam, by whole
    /// segments, on a folder and everything beneath it, and under the root's
    /// case behavior: a folding root excludes another ASCII case, a
    /// case-sensitive one does not.
    #[test]
    fn schema_patterns_exclude_through_the_seam_under_either_case_behavior() {
        let declared = SchemaExclusion::of(&schema(
            "[\"archive/**\", \"**/*.pdf\", \"drafts/*\", \"notes/secret.md\"]",
        ));
        for sensitivity in [CaseSensitivity::Sensitive, CaseSensitivity::Insensitive] {
            let normalizer = PathNormalizer::for_sensitivity(sensitivity);
            let exclusions = Exclusions::new(&normalizer, &[] as &[PathBuf])
                .unwrap()
                .declaring(declared.clone());
            let reason =
                |path: &str| exclusions.reason(&normalizer.normalize(Path::new(path)).unwrap());
            let excluded = Some(Excluded::Declared);
            assert_eq!(reason("archive"), excluded);
            assert_eq!(reason("archive/deep/old.md"), excluded);
            assert_eq!(reason("archive-2024/kept.md"), None);
            assert_eq!(reason("assets/scan.pdf"), excluded);
            assert_eq!(reason("scan.pdf"), excluded);
            assert_eq!(reason("assets/scan.png"), None);
            assert_eq!(reason("drafts/one.md"), excluded);
            assert_eq!(reason("drafts"), None);
            assert_eq!(reason("notes/secret.md"), excluded);
            assert_eq!(reason("notes/secret.md.bak"), None);
            let folds = sensitivity == CaseSensitivity::Insensitive;
            assert_eq!(reason("Archive/old.md").is_some(), folds);
            assert_eq!(reason("assets/SCAN.PDF").is_some(), folds);
            assert_eq!(reason("Notes/Secret.md").is_some(), folds);
        }
    }

    #[test]
    fn a_schema_without_exclusions_declares_none_and_a_reload_compares_the_patterns() {
        let bare = VaultSchema::parse(b"version: 1\n").unwrap();
        assert!(SchemaExclusion::of(&bare).is_none());
        let ignore_only =
            VaultSchema::parse(b"version: 1\npaths:\n  ambiguity_ignore: [\"a/**\"]\n").unwrap();
        assert!(SchemaExclusion::of(&ignore_only).is_none());
        assert!(!scope_moved(&bare, &ignore_only));
        assert!(scope_moved(&bare, &schema("[\"a/**\"]")));
        assert!(scope_moved(&schema("[\"a/**\"]"), &schema("[\"b/**\"]")));
        assert!(!scope_moved(&schema("[\"a/**\"]"), &schema("[\"a/**\"]")));
    }
}
