//! Construction boundaries that admit read shapes.
//!
//! The host's request-aware acquisition admits a request early once its
//! build has published the step this table names for its shape. Future wire
//! variants fall back to Ready; they never gain early admission.

use norn_wire::{
    Anchor, CollectionSelector, Column, FindParams, GetParams, Predicate, SearchParams, SortKey,
    ValidateParams, Verb,
};

/// A request's compiled name class for bounded, in-memory fact admission.
/// Refused spellings conservatively touch every root.
#[derive(Clone)]
pub struct Touch(Option<crate::TargetClass>);

impl Touch {
    /// Compile once, using the same grammar and ignore rules as resolution.
    pub fn of(target: &str, ignore: &crate::AmbiguityIgnore) -> Self {
        Self(crate::TargetClass::compile(target, ignore).ok())
    }

    /// Whether this root can change the target or one of its candidate names.
    pub fn touches(&self, root: &str, beneath: bool) -> bool {
        self.0
            .as_ref()
            .is_none_or(|class| class.touches(root, beneath))
    }
}

/// The end of the construction step that admits a shape, or canonical Ready.
/// Full text is admitted only after the closing transaction, never mid-batch.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Boundary {
    /// Fields and stored content are complete.
    Content,
    /// Document structure is complete.
    Structure,
    /// Relation judgments and findings are complete.
    Relations,
    /// The full-text closing transaction has committed.
    FullTextComplete,
    /// This shape has no early capability.
    Ready,
}

/// Earliest complete predicate facts. Future predicates stay canonical-only.
pub fn predicate(value: &Predicate) -> Boundary {
    match value {
        Predicate::Eq { .. }
        | Predicate::NotEq { .. }
        | Predicate::In { .. }
        | Predicate::Has { .. }
        | Predicate::Missing { .. }
        | Predicate::Before { .. }
        | Predicate::After { .. }
        | Predicate::On { .. }
        | Predicate::StartsWith { .. }
        | Predicate::EndsWith { .. }
        | Predicate::Contains { .. }
        | Predicate::Path { .. } => Boundary::Content,
        Predicate::Tag { .. }
        | Predicate::TagExact { .. }
        | Predicate::LinksTo { .. }
        | Predicate::Resolves { .. } => Boundary::Structure,
        Predicate::HasFinding { .. } => Boundary::Relations,
        Predicate::Matches { .. } => Boundary::FullTextComplete,
        _ => Boundary::Ready,
    }
}

/// Earliest complete projection, withholding relation parts until Relations.
pub fn column(value: &Column) -> Boundary {
    match value {
        Column::Path { .. }
        | Column::Field { .. }
        | Column::Fields { .. }
        | Column::ContentHash { .. } => Boundary::Content,
        Column::Body { .. }
        | Column::Links { .. }
        | Column::Headings { .. }
        | Column::Blocks { .. }
        | Column::Tags { .. }
        | Column::Findings { .. } => Boundary::Structure,
        _ => Boundary::Ready,
    }
}

/// Earliest complete ordering facts.
pub fn sort_key(value: &SortKey) -> Boundary {
    match value {
        SortKey::Path { .. } | SortKey::Field { .. } => Boundary::Content,
        _ => Boundary::Ready,
    }
}

/// A Find needs every predicate, projection and ordering fact it names.
pub fn find(params: &FindParams) -> Boundary {
    params
        .predicates
        .iter()
        .map(predicate)
        .chain(params.columns.iter().map(column))
        .chain(params.sort.iter().map(|sort| sort_key(&sort.key)))
        .fold(Boundary::Content, std::cmp::max)
}

/// Vault-wide Get admission. The host admits one target earlier once all its
/// candidates have content and the resolved document has committed structure.
/// An undeclared Field projection still requires vault-wide Structure, and so
/// does a list of targets, which is admitted only where each of them is.
pub fn get(params: &GetParams) -> Boundary {
    if params
        .columns
        .iter()
        .any(|value| column(value) == Boundary::Ready)
    {
        return Boundary::Ready;
    }
    match params.collection {
        Some(
            CollectionSelector::Links
            | CollectionSelector::Headings
            | CollectionSelector::Blocks
            | CollectionSelector::Tags
            | CollectionSelector::Findings,
        ) => Boundary::Structure,
        None => params
            .target
            .as_slice()
            .iter()
            .map(|target| match target.anchor() {
                None | Some(Anchor::Heading { .. } | Anchor::Block { .. }) => Boundary::Structure,
                _ => Boundary::Ready,
            })
            .fold(Boundary::Structure, std::cmp::max),
        _ => Boundary::Ready,
    }
}

/// A validate reads relation judgments, and every fact its conjunction names.
pub fn validate(params: &ValidateParams) -> Boundary {
    params
        .predicates
        .iter()
        .map(predicate)
        .fold(verb(Verb::Validate), std::cmp::max)
}

/// A search reads the full-text index the closing transaction completes, and
/// every fact its conjunction and projection name. Only its lexical rung
/// reads the store; semantic engines start after Ready.
pub fn search(params: &SearchParams) -> Boundary {
    params
        .predicates
        .iter()
        .map(predicate)
        .chain(params.columns.iter().map(column))
        .fold(verb(Verb::Search), std::cmp::max)
}

/// Earliest verb capability; Get, Find, validate and search also require
/// shape classification.
/// Plans, writes and all other verbs have no early capability.
pub fn verb(value: Verb) -> Boundary {
    match value {
        Verb::Find => Boundary::Content,
        Verb::Get => Boundary::Structure,
        Verb::Validate => Boundary::Relations,
        Verb::Search => Boundary::FullTextComplete,
        _ => Boundary::Ready,
    }
}

#[cfg(test)]
#[test]
fn every_shape_has_one_step() {
    use norn_wire::{ResolutionTarget, VaultAddress, VaultName};
    for (json, expected) in [
        (r#"{"op":"eq","key":"k","value":"v"}"#, Boundary::Content),
        (
            r#"{"op":"not_eq","key":"k","value":"v"}"#,
            Boundary::Content,
        ),
        (r#"{"op":"in","key":"k","values":["v"]}"#, Boundary::Content),
        (r#"{"op":"has","key":"k"}"#, Boundary::Content),
        (r#"{"op":"missing","key":"k"}"#, Boundary::Content),
        (
            r#"{"op":"before","key":"k","value":"v"}"#,
            Boundary::Content,
        ),
        (r#"{"op":"after","key":"k","value":"v"}"#, Boundary::Content),
        (
            r#"{"op":"on","key":"k","day":"2026-12-21"}"#,
            Boundary::Content,
        ),
        (
            r#"{"op":"starts_with","key":"k","value":"v"}"#,
            Boundary::Content,
        ),
        (
            r#"{"op":"ends_with","key":"k","value":"v"}"#,
            Boundary::Content,
        ),
        (
            r#"{"op":"contains","key":"k","value":"v"}"#,
            Boundary::Content,
        ),
        (r#"{"op":"path","glob":"**"}"#, Boundary::Content),
        (r#"{"op":"tag","name":"x"}"#, Boundary::Structure),
        (r#"{"op":"tag_exact","name":"x"}"#, Boundary::Structure),
        (r#"{"op":"links_to","target":"note"}"#, Boundary::Structure),
        (r#"{"op":"resolves","target":"note"}"#, Boundary::Structure),
        (
            r#"{"op":"has_finding","kind":"link/broken"}"#,
            Boundary::Relations,
        ),
        (
            r#"{"op":"matches","query":"word"}"#,
            Boundary::FullTextComplete,
        ),
    ] {
        assert_eq!(
            predicate(&serde_json::from_str(json).unwrap()),
            expected,
            "{json}"
        );
    }
    for (value, expected) in [
        (Column::path(), Boundary::Content),
        (Column::field("k"), Boundary::Content),
        (Column::fields(), Boundary::Content),
        (Column::content_hash(), Boundary::Content),
        (Column::body(), Boundary::Structure),
        (Column::links(), Boundary::Structure),
        (Column::headings(), Boundary::Structure),
        (Column::blocks(), Boundary::Structure),
        (Column::tags(), Boundary::Structure),
        (Column::findings(), Boundary::Structure),
    ] {
        assert_eq!(column(&value), expected);
    }
    for value in [SortKey::path(), SortKey::field("k")] {
        assert_eq!(sort_key(&value), Boundary::Content);
    }
    let verbs = [
        (Verb::Find, Boundary::Content),
        (Verb::Get, Boundary::Structure),
        (Verb::Validate, Boundary::Relations),
        (Verb::Search, Boundary::FullTextComplete),
        (Verb::Cat, Boundary::Ready),
        (Verb::Count, Boundary::Ready),
        (Verb::Describe, Boundary::Ready),
        (Verb::Apply, Boundary::Ready),
        (Verb::Set, Boundary::Ready),
        (Verb::Edit, Boundary::Ready),
        (Verb::New, Boundary::Ready),
        (Verb::Move, Boundary::Ready),
        (Verb::Delete, Boundary::Ready),
        (Verb::RewriteWikilink, Boundary::Ready),
        (Verb::Repair, Boundary::Ready),
        (Verb::Init, Boundary::Ready),
        (Verb::VaultRegister, Boundary::Ready),
        (Verb::VaultUnregister, Boundary::Ready),
        (Verb::VaultList, Boundary::Ready),
        (Verb::VaultSet, Boundary::Ready),
        (Verb::VaultSetAudit, Boundary::Ready),
        (Verb::VaultRecoverAudit, Boundary::Ready),
        (Verb::Audit, Boundary::Ready),
        (Verb::AuditExport, Boundary::Ready),
        (Verb::AuditArchives, Boundary::Ready),
        (Verb::AuditPurge, Boundary::Ready),
        (Verb::VaultResolve, Boundary::Ready),
        (Verb::VaultStatus, Boundary::Ready),
        (Verb::VaultReload, Boundary::Ready),
        (Verb::VaultRebuild, Boundary::Ready),
        (Verb::VaultMigrate, Boundary::Ready),
        (Verb::DoctorRegistry, Boundary::Ready),
        (Verb::TokenAdd, Boundary::Ready),
        (Verb::TokenList, Boundary::Ready),
        (Verb::TokenRevoke, Boundary::Ready),
        (Verb::TransitionPrepare, Boundary::Ready),
    ];
    assert_eq!(verbs.len(), Verb::ALL.len());
    for (value, expected) in verbs {
        assert_eq!(verb(value), expected, "{value:?}");
    }
    let vault = VaultAddress::name(VaultName::new("test").unwrap());
    for target in ["note", "note#heading", "note#^block"] {
        let params = GetParams::new(vault.clone(), ResolutionTarget::new(target).unwrap());
        assert_eq!(get(&params), Boundary::Structure);
        for selector in [
            CollectionSelector::Links,
            CollectionSelector::Headings,
            CollectionSelector::Blocks,
            CollectionSelector::Tags,
            CollectionSelector::Findings,
        ] {
            let page = params.clone().with_collection(selector);
            assert_eq!(get(&page), Boundary::Structure);
            let continued = page.with_after(norn_wire::Cursor::new(
                norn_wire::Snapshot::new("epoch", 1, None, None),
                norn_wire::CursorKey::ordinal("note.md", selector, 1),
            ));
            assert_eq!(get(&continued), Boundary::Structure);
        }
    }
    let several = GetParams::several(
        vault.clone(),
        ["note", "note#heading", "other#^block"].map(|text| ResolutionTarget::new(text).unwrap()),
    );
    assert_eq!(get(&several), Boundary::Structure);
    let params = FindParams::new(vault.clone()).with_predicates([Predicate::matches("word")]);
    assert_eq!(find(&params), Boundary::FullTextComplete);
    let checked = ValidateParams::new(vault.clone());
    assert_eq!(validate(&checked), Boundary::Relations);
    assert_eq!(
        validate(&checked.clone().with_predicates([Predicate::tag("x")])),
        Boundary::Relations
    );
    assert_eq!(
        validate(&checked.with_predicates([Predicate::matches("word")])),
        Boundary::FullTextComplete
    );
    let searched = SearchParams::new(vault, "word");
    assert_eq!(search(&searched), Boundary::FullTextComplete);
    assert_eq!(
        search(
            &searched
                .with_predicates([Predicate::has_finding(norn_wire::FindingKind::Broken)])
                .with_columns([Column::findings()])
        ),
        Boundary::FullTextComplete
    );
}

#[cfg(test)]
#[test]
fn touch_compares_classes_rooted_boundaries_and_ambiguity_ignore() {
    use crate::AmbiguityIgnore;
    let ignore = AmbiguityIgnore::none();
    let suffix = Touch::of("Nóte", &ignore);
    assert!(suffix.touches("folder/No\u{301}te.md", false));
    assert!(suffix.touches("elsewhere", true));
    assert!(!suffix.touches("other.md", false));
    let rooted = Touch::of("/a/note", &ignore);
    assert!(rooted.touches("a", true));
    assert!(rooted.touches("a/note.md", false));
    assert!(rooted.touches("a/note.md/child", true));
    assert!(!rooted.touches("b", true));
    assert!(!rooted.touches("a.md", false));
    assert!(!rooted.touches("ab", true));
    assert!(!rooted.touches("a/noted.md", false));
    assert!(Touch::of("../bad", &ignore).touches("anything", false));

    let archived = AmbiguityIgnore::new([norn_wire::Pattern::parse("archive").unwrap()]);
    let touch = Touch::of("note", &archived);
    assert!(!touch.touches("archive/note.md", false));
    assert!(touch.touches("public/note.md", false));
    assert!(touch.touches("public/note.md/child", false));
    assert!(touch.touches("archive", true));
}
