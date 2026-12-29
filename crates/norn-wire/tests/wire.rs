//! Wire contract integration suite: verb registry, JSON Schema census, round-trip, and deserialization boundary safety.

mod verbs {
    use norn_wire::{
        Addressing, ApplyReport, CatReport, CountReport, DescribeReport, DoctorRegistryReport,
        FindReport, GetReport, InitReport, ListReport, MigrateReport, RebuildReport,
        RegisterReport, ReloadReport, ResolveReport, SearchReport, StatusReport, TokenAddReport,
        TokenListReport, TokenRevokeReport, UnregisterReport, ValidateReport, VaultSetReport, Verb,
    };
    use serde_json::Value;
    use std::collections::BTreeSet;

    fn schema_of<T: schemars::JsonSchema>() -> Value {
        serde_json::to_value(schemars::schema_for!(T)).expect("a schema as JSON")
    }

    /// One verb, the two types that spell it named by hand, and the schemas those
    /// two types advertise.
    ///
    /// The names are written out beside the schemas so that a row spelling a verb
    /// by the wrong type fails: a schema advertises its own `title`, and the suite
    /// holds the title against the name the row claims. Without that, a table that
    /// spelled `vault_set` by `ResolveParams` would still pass every other check
    /// here, because both are params types that derive a schema and carry no
    /// vault.
    ///
    /// A report aliasing `Page` advertises that title whatever its row is, so
    /// that row names the row type as well. A search report holds its page beside
    /// the ladder that ranked it, and a count report is a page of tallies or a
    /// summary, so each is a type of its own rather than a page.
    struct Spelling {
        verb: Verb,
        /// Where the request's vault address sits.
        vault_at: VaultAt,
        params_type: &'static str,
        report_type: &'static str,
        /// The row a paged report carries, and `None` where the report is not a
        /// page.
        report_rows: Option<&'static str>,
        params: Value,
        report: Value,
    }

    /// Where a request's vault address sits.
    #[derive(Clone, Copy)]
    enum VaultAt {
        /// On the params themselves, as their `vault` field.
        Params,
        /// On every plan document the params' `plan` field can hold.
        Plan,
    }

    /// Every verb the registry holds, paired with the two types that spell it.
    fn verb_table() -> Vec<Spelling> {
        vec![
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Find,
                params_type: "FindParams",
                report_type: "FindReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Find.params_schema()).unwrap(),
                report: schema_of::<FindReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Search,
                params_type: "SearchParams",
                report_type: "SearchReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Search.params_schema()).unwrap(),
                report: schema_of::<SearchReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Get,
                params_type: "GetParams",
                report_type: "GetReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Get.params_schema()).unwrap(),
                report: schema_of::<GetReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Cat,
                params_type: "CatParams",
                report_type: "CatReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Cat.params_schema()).unwrap(),
                report: schema_of::<CatReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Count,
                params_type: "CountParams",
                report_type: "CountReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Count.params_schema()).unwrap(),
                report: schema_of::<CountReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Validate,
                params_type: "ValidateParams",
                report_type: "ValidateReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Validate.params_schema()).unwrap(),
                report: schema_of::<ValidateReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Describe,
                params_type: "DescribeParams",
                report_type: "Page",
                report_rows: Some("Facet"),
                params: serde_json::to_value(Verb::Describe.params_schema()).unwrap(),
                report: schema_of::<DescribeReport>(),
            },
            Spelling {
                vault_at: VaultAt::Plan,
                verb: Verb::Apply,
                params_type: "ApplyParams",
                report_type: "ApplyReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Apply.params_schema()).unwrap(),
                report: schema_of::<ApplyReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Set,
                params_type: "SetParams",
                report_type: "ApplyReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Set.params_schema()).unwrap(),
                report: schema_of::<ApplyReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Edit,
                params_type: "EditParams",
                report_type: "ApplyReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Edit.params_schema()).unwrap(),
                report: schema_of::<ApplyReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::New,
                params_type: "NewParams",
                report_type: "ApplyReport",
                report_rows: None,
                params: serde_json::to_value(Verb::New.params_schema()).unwrap(),
                report: schema_of::<ApplyReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Move,
                params_type: "MoveParams",
                report_type: "ApplyReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Move.params_schema()).unwrap(),
                report: schema_of::<ApplyReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Delete,
                params_type: "DeleteParams",
                report_type: "ApplyReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Delete.params_schema()).unwrap(),
                report: schema_of::<ApplyReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::RewriteWikilink,
                params_type: "RewriteWikilinkParams",
                report_type: "ApplyReport",
                report_rows: None,
                params: serde_json::to_value(Verb::RewriteWikilink.params_schema()).unwrap(),
                report: schema_of::<ApplyReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Repair,
                params_type: "RepairParams",
                report_type: "ApplyReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Repair.params_schema()).unwrap(),
                report: schema_of::<ApplyReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Init,
                params_type: "InitParams",
                report_type: "InitReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Init.params_schema()).unwrap(),
                report: schema_of::<InitReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::VaultRegister,
                params_type: "RegisterParams",
                report_type: "RegisterReport",
                report_rows: None,
                params: serde_json::to_value(Verb::VaultRegister.params_schema()).unwrap(),
                report: schema_of::<RegisterReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::VaultUnregister,
                params_type: "UnregisterParams",
                report_type: "UnregisterReport",
                report_rows: None,
                params: serde_json::to_value(Verb::VaultUnregister.params_schema()).unwrap(),
                report: schema_of::<UnregisterReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::VaultList,
                params_type: "ListParams",
                report_type: "ListReport",
                report_rows: None,
                params: serde_json::to_value(Verb::VaultList.params_schema()).unwrap(),
                report: schema_of::<ListReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::VaultSet,
                params_type: "VaultSetParams",
                report_type: "VaultSetReport",
                report_rows: None,
                params: serde_json::to_value(Verb::VaultSet.params_schema()).unwrap(),
                report: schema_of::<VaultSetReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::VaultSetAudit,
                params_type: "VaultSetAuditParams",
                report_type: "VaultSetAuditReport",
                report_rows: None,
                params: serde_json::to_value(Verb::VaultSetAudit.params_schema()).unwrap(),
                report: schema_of::<norn_wire::VaultSetAuditReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::VaultRecoverAudit,
                params_type: "VaultRecoverAuditParams",
                report_type: "VaultRecoverAuditReport",
                report_rows: None,
                params: serde_json::to_value(Verb::VaultRecoverAudit.params_schema()).unwrap(),
                report: schema_of::<norn_wire::VaultRecoverAuditReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::Audit,
                params_type: "AuditParams",
                report_type: "AuditReport",
                report_rows: None,
                params: serde_json::to_value(Verb::Audit.params_schema()).unwrap(),
                report: schema_of::<norn_wire::AuditReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::AuditExport,
                params_type: "AuditExportParams",
                report_type: "AuditExportReport",
                report_rows: None,
                params: serde_json::to_value(Verb::AuditExport.params_schema()).unwrap(),
                report: schema_of::<norn_wire::AuditExportReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::AuditArchives,
                params_type: "AuditArchivesParams",
                report_type: "AuditArchivesReport",
                report_rows: None,
                params: serde_json::to_value(Verb::AuditArchives.params_schema()).unwrap(),
                report: schema_of::<norn_wire::AuditArchivesReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::AuditPurge,
                params_type: "AuditPurgeParams",
                report_type: "AuditPurgeReport",
                report_rows: None,
                params: serde_json::to_value(Verb::AuditPurge.params_schema()).unwrap(),
                report: schema_of::<norn_wire::AuditPurgeReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::VaultResolve,
                params_type: "ResolveParams",
                report_type: "ResolveReport",
                report_rows: None,
                params: serde_json::to_value(Verb::VaultResolve.params_schema()).unwrap(),
                report: schema_of::<ResolveReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::VaultStatus,
                params_type: "StatusParams",
                report_type: "StatusReport",
                report_rows: None,
                params: serde_json::to_value(Verb::VaultStatus.params_schema()).unwrap(),
                report: schema_of::<StatusReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::VaultReload,
                params_type: "ReloadParams",
                report_type: "ReloadReport",
                report_rows: None,
                params: serde_json::to_value(Verb::VaultReload.params_schema()).unwrap(),
                report: schema_of::<ReloadReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::VaultRebuild,
                params_type: "RebuildParams",
                report_type: "RebuildReport",
                report_rows: None,
                params: serde_json::to_value(Verb::VaultRebuild.params_schema()).unwrap(),
                report: schema_of::<RebuildReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::VaultMigrate,
                params_type: "MigrateParams",
                report_type: "MigrateReport",
                report_rows: None,
                params: serde_json::to_value(Verb::VaultMigrate.params_schema()).unwrap(),
                report: schema_of::<MigrateReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::DoctorRegistry,
                params_type: "DoctorRegistryParams",
                report_type: "DoctorRegistryReport",
                report_rows: None,
                params: serde_json::to_value(Verb::DoctorRegistry.params_schema()).unwrap(),
                report: schema_of::<DoctorRegistryReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::TokenAdd,
                params_type: "TokenAddParams",
                report_type: "TokenAddReport",
                report_rows: None,
                params: serde_json::to_value(Verb::TokenAdd.params_schema()).unwrap(),
                report: schema_of::<TokenAddReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::TokenList,
                params_type: "TokenListParams",
                report_type: "TokenListReport",
                report_rows: None,
                params: serde_json::to_value(Verb::TokenList.params_schema()).unwrap(),
                report: schema_of::<TokenListReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::TokenRevoke,
                params_type: "TokenRevokeParams",
                report_type: "TokenRevokeReport",
                report_rows: None,
                params: serde_json::to_value(Verb::TokenRevoke.params_schema()).unwrap(),
                report: schema_of::<TokenRevokeReport>(),
            },
            Spelling {
                vault_at: VaultAt::Params,
                verb: Verb::TransitionPrepare,
                params_type: "TransitionRequest",
                report_type: "TransitionReceipt",
                report_rows: None,
                params: serde_json::to_value(Verb::TransitionPrepare.params_schema()).unwrap(),
                report: schema_of::<norn_wire::TransitionReceipt>(),
            },
        ]
    }

    /// The property names a params schema advertises.
    fn property_names(schema: &Value) -> BTreeSet<&str> {
        schema
            .get("properties")
            .and_then(Value::as_object)
            .map(|properties| properties.keys().map(String::as_str).collect())
            .unwrap_or_default()
    }

    /// The names a params schema advertises as required. A shape that requires
    /// nothing advertises no list at all, which is an empty one.
    fn required_names(schema: &Value) -> BTreeSet<&str> {
        schema
            .get("required")
            .and_then(Value::as_array)
            .map(|required| required.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// The type a params schema names its vault by: the reference a field carries
    /// directly, or the one the nullable half of an optional field carries.
    fn vault_reference(params: &Value) -> Option<&str> {
        let vault = params.get("properties")?.get("vault")?;
        if let Some(reference) = vault.get("$ref").and_then(Value::as_str) {
            return Some(reference);
        }
        vault
            .get("anyOf")?
            .as_array()?
            .iter()
            .find_map(|branch| branch.get("$ref").and_then(Value::as_str))
    }

    /// Whether a plan document's `vault` is the vault address advertised closed:
    /// an inline set of branches, each tagged `by` and refusing any other key.
    fn is_closed_vault_address(holder: &Value) -> bool {
        let Some(branches) = holder["properties"]["vault"]["oneOf"].as_array() else {
            return false;
        };
        branches
            .iter()
            .filter_map(|branch| branch["properties"]["by"]["const"].as_str())
            .collect::<BTreeSet<_>>()
            == BTreeSet::from(["name", "resolved"])
            && branches
                .iter()
                .all(|branch| branch["additionalProperties"] == Value::Bool(false))
    }

    /// The schemas a request's vault address is read off: the params themselves,
    /// or each plan document their `plan` field can hold.
    fn vault_holders(spelling: &Spelling) -> Vec<&Value> {
        match spelling.vault_at {
            VaultAt::Params => vec![&spelling.params],
            VaultAt::Plan => {
                let reference = spelling.params["properties"]["plan"]["$ref"]
                    .as_str()
                    .unwrap_or_else(|| panic!("{} names no plan type", spelling.verb));
                let name = reference.strip_prefix("#/$defs/").unwrap_or_else(|| {
                    panic!("{} refers to its plan as {reference}", spelling.verb)
                });
                let documents = spelling.params["$defs"][name]["oneOf"]
                    .as_array()
                    .unwrap_or_else(|| panic!("{} carries a plan of no kinds", spelling.verb));
                assert!(
                    !documents.is_empty(),
                    "{} carries a plan of no kinds",
                    spelling.verb
                );
                assert!(
                    !property_names(&spelling.params).contains("vault"),
                    "{} names its vault twice, on its params and on its plan",
                    spelling.verb
                );
                documents
                    .iter()
                    .map(
                        |document| match document.get("$ref").and_then(Value::as_str) {
                            Some(reference) => {
                                let name =
                                    reference.strip_prefix("#/$defs/").unwrap_or_else(|| {
                                        panic!("{} refers to a plan as {reference}", spelling.verb)
                                    });
                                &spelling.params["$defs"][name]
                            }
                            None => document,
                        },
                    )
                    .collect()
            }
        }
    }

    /// Every verb the registry holds is spelled by a params type and a report
    /// type, and both of them derive a schema a surface can advertise.
    #[test]
    fn every_verb_is_spelled_by_a_params_type_and_a_report_type() {
        let spelled: BTreeSet<&str> = verb_table()
            .iter()
            .map(|spelling| spelling.verb.as_str())
            .collect();
        assert_eq!(
            spelled,
            Verb::ALL.into_iter().map(|verb| verb.as_str()).collect(),
            "the verbs spelled here are not the verbs the registry holds"
        );
        assert_eq!(
            spelled.len(),
            verb_table().len(),
            "a verb is spelled twice in the table"
        );
        for spelling in verb_table() {
            for schema in [&spelling.params, &spelling.report] {
                assert!(
                    schema.get("$schema").is_some(),
                    "{} is spelled by a type that advertises no schema: {schema}",
                    spelling.verb
                );
            }
        }
    }

    /// Each row names the two types its verb is spelled by, and the schema beside
    /// the name is that type's own: a row that reached for the wrong type
    /// advertises a title the row did not claim.
    #[test]
    fn every_row_pins_the_two_types_its_verb_is_spelled_by() {
        for spelling in verb_table() {
            for (claimed, schema) in [
                (spelling.params_type, &spelling.params),
                (spelling.report_type, &spelling.report),
            ] {
                assert_eq!(
                    schema.get("title").and_then(Value::as_str),
                    Some(claimed),
                    "{} is spelled by a type that is not {claimed}",
                    spelling.verb
                );
            }
            assert_eq!(
                spelling.report["properties"]["rows"]["items"]["$ref"].as_str(),
                spelling
                    .report_rows
                    .map(|rows| format!("#/$defs/{rows}"))
                    .as_deref(),
                "{} pages a row it does not page",
                spelling.verb
            );
        }
    }

    /// What a verb says about its addressing and what its params type carries are
    /// one statement: a required address is a required field, an optional one is a
    /// field that may be left out, and a registry verb's params carry no vault at
    /// all.
    #[test]
    fn every_verbs_params_carry_the_vault_its_addressing_says_it_does() {
        let table = verb_table();
        for (spelling, holder) in table.iter().flat_map(|spelling| {
            vault_holders(spelling)
                .into_iter()
                .map(move |holder| (spelling, holder))
        }) {
            let properties = property_names(holder);
            let required = required_names(holder);
            match spelling.verb.addressing() {
                Addressing::Required => {
                    assert!(
                        properties.contains("vault"),
                        "{} carries a vault address and its params name no vault",
                        spelling.verb
                    );
                    assert!(
                        required.contains("vault"),
                        "{} advertises its vault as optional",
                        spelling.verb
                    );
                }
                Addressing::Optional => {
                    assert!(
                        properties.contains("vault"),
                        "{} may carry a vault and its params name none",
                        spelling.verb
                    );
                    assert!(
                        !required.contains("vault"),
                        "{} advertises as required the vault its addressing says is optional",
                        spelling.verb
                    );
                }
                Addressing::None => {
                    assert!(
                        !properties.contains("vault"),
                        "{} is answered from the registry and its params address a vault",
                        spelling.verb
                    );
                }
                Addressing::Installation => {
                    assert!(
                        !properties.contains("vault"),
                        "{} acts on the installation and its params address a vault",
                        spelling.verb
                    );
                }
                // `Addressing` is `#[non_exhaustive]`, so a suite outside the
                // crate cannot match it without an arm for what it does not know.
                // An addressing minted without a rule here fails rather than
                // passing unchecked.
                addressing => panic!("{addressing} says nothing about what a params type carries"),
            }
        }
    }

    /// Every verb that carries a vault names it by the one vault address the
    /// vocabulary has, read off the registry's own addressing rather than off a
    /// second list. `vault status` and `vault reload` are in that set.
    #[test]
    fn every_verb_that_carries_a_vault_names_it_by_the_one_vault_address() {
        for spelling in verb_table() {
            let expected = match spelling.verb.addressing() {
                Addressing::None | Addressing::Installation => None,
                _ => Some("#/$defs/VaultAddress"),
            };
            for holder in vault_holders(&spelling) {
                // A plan reads the address through a strict mirror and advertises
                // it inline, closed; every other holder refers to the one type.
                if expected.is_some()
                    && matches!(spelling.vault_at, VaultAt::Plan)
                    && vault_reference(holder).is_none()
                {
                    assert!(
                        is_closed_vault_address(holder),
                        "{} names its vault by the wrong type",
                        spelling.verb
                    );
                    continue;
                }
                assert_eq!(
                    vault_reference(holder),
                    expected,
                    "{} names its vault by the wrong type",
                    spelling.verb
                );
            }
        }
    }

    #[test]
    fn mode_metadata_matches_required_schema_property() {
        for verb in Verb::ALL {
            let schema = serde_json::to_value(verb.params_schema()).unwrap();
            assert_eq!(verb.takes_mode(), required_names(&schema).contains("mode"));
            assert!(!verb.summary().is_empty());
        }
    }
}

mod schema {
    use norn_wire::{
        Addressing, AdvisoriesOmitted, Advisory, AdvisoryValueType, AmbiguousEnd, Anchor,
        AnswerAdvisory, AnswerReading, AppliedTarget, ApplyMode, ApplyParams, ApplyReport,
        Attention, AuthorCondition, AuthoredPlan, AuthoredValue, BlockRow, BodyText,
        CANDIDATE_HEAD, Candidate, CandidateHead, ChangesetOutcome, Citation, CitedFinding,
        Collection, CollectionPage, CollectionSelector, Column, ComparedBy, ComputedAdvisories,
        Confidence, ContainerKind, ContentHash, ControlFileFailure, CountParams, CountReport,
        Cursor, CursorKey, DeleteParams, DescribeParams, DescribeReport, Direction, Directory,
        DoctorRegistryParams, DoctorRegistryReport, DocumentEdit, DocumentPath, DocumentPathHead,
        DocumentRow, Drift, EditParams, EngineHealth, EngineSection, EngineStatus, ErrorDetail,
        ErrorEnvelope, ExpectedField, Facet, FacetKind, FieldChange, FieldType, FieldValue,
        FilePath, FileState, FindParams, FindReport, FindingKind, FindingRow, FindingScope,
        FindingSelector, Fingerprints, FolderPath, Forecast, Freshness, GetParams, GetReport,
        GroupEntry, GroupKey, HeadingRow, Hint, Hit, HygieneConflict, InterruptionCause, KindTally,
        LadderDeclaration, LinkAdvisory, LinkFamily, LinkHealth, LinkKey, LinkRewrite, LinkRow,
        ListParams, ListReport, MaintainerIdentity, MoveParams, Moved, NameSet, NewParams,
        NotReady, Operation, OperationId, OperationKind, Page, PathRuleKind, PlanCondition,
        PlanDocument, PlanFault, PollBackend, Predicate, Provenance, Published, ReasonCode,
        RefusedCheck, RegisterParams, RegisterReport, Registration, RegistryProblem,
        RegistrySanity, ReloadFailure, ReloadOutcome, ReloadParams, ReloadReport, RepairAdvisories,
        RepairAdvisory, RepairParams, RequestScope, RequiredField, RequiredFieldHead,
        ResolutionTarget, ResolveParams, ResolveReport, ResolvedPlan, Resolves,
        RewriteWikilinkParams, RollUp, RootIdentity, Rung, RungReport, RungSelection, RungSet,
        RungSkipReason, SchemaHygiene, SchemaSource, SchemaViolation, Score, SearchParams,
        SearchReport, SetParams, Severity, ShapeUse, SidecarRevision, SkipReason,
        SkippedCandidates, SkippedFinding, Snapshot, Sort, SortKey, Span, SpellingUse,
        StatusParams, StatusReport, TagRow, TagSource, TagStance, Tally, TargetResult, Transition,
        TrustState, TypeUse, UnregisterParams, UnregisterReport, UnresolvedOperation,
        UnresolvedReason, Unsatisfied, UntrustedReason, VALUE_HEAD_BYTES, ValidateParams,
        ValidateReport, ValueCandidate, ValueCandidateHead, ValueHead, ValueMap, VaultAddress,
        VaultAnswer, VaultChange, VaultName, VaultReplace, VaultRoot, VaultSetParams,
        VaultSetReport, VaultStatus, Verb, WarmingPhase, WatcherLossCause, WriteTarget,
    };
    use serde_json::Value;
    use std::collections::BTreeSet;

    fn schema_of<T: schemars::JsonSchema>() -> Value {
        serde_json::to_value(schemars::schema_for!(T)).expect("a schema as JSON")
    }

    /// The branches of a `oneOf`, which is how schemars describes an enum.
    fn branches(schema: &Value) -> &Vec<Value> {
        schema
            .get("oneOf")
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("the schema describes no enum: {schema}"))
    }

    /// The constant a branch pins its `tag` property to, for an internally tagged
    /// enum. Absent when the branch is not that shape at all — an externally
    /// tagged enum names the variant as a property instead, and has no such
    /// constant to report.
    fn tag_constant<'a>(branch: &'a Value, tag: &str) -> Option<&'a str> {
        let property = branch.get("properties")?.get(tag)?;
        if property.get("type")? != "string" {
            return None;
        }
        let required: BTreeSet<&str> = branch
            .get("required")?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        if !required.contains(tag) {
            return None;
        }
        property.get("const")?.as_str()
    }

    /// The constant a branch is pinned to, for an enum that is a flat string.
    fn string_constant(branch: &Value) -> Option<&str> {
        if branch.get("type")? != "string" {
            return None;
        }
        branch.get("const")?.as_str()
    }

    fn property_names(schema: &Value) -> BTreeSet<&str> {
        schema
            .get("properties")
            .and_then(Value::as_object)
            .map(|properties| properties.keys().map(String::as_str).collect())
            .unwrap_or_default()
    }

    /// Every constant an internally tagged enum's branches pin their tag to.
    fn tag_constants<'a>(schema: &'a Value, tag: &str) -> Vec<&'a str> {
        branches(schema)
            .iter()
            .map(|branch| {
                tag_constant(branch, tag).unwrap_or_else(|| {
                    panic!("a branch does not pin `{tag}` to a constant: {branch}")
                })
            })
            .collect()
    }

    /// The same members in ascending order. A membership assertion sorts both
    /// sides, so it pins the set a surface renders and leaves the order schemars
    /// declared the variants in unpinned.
    fn sorted<'a>(members: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
        let mut members: Vec<&str> = members.into_iter().collect();
        members.sort_unstable();
        members
    }

    /// Every schema a surface renders against, built once and read by the census
    /// tests below.
    ///
    /// A generic carrier joins the census at one concrete instantiation —
    /// `Page<String>`, `Collection<String>` and `VaultAnswer<String>` — because
    /// what the census reads is the carrier's own type and field documentation,
    /// which is the same whatever it carries. The row and report types a surface
    /// fills them with are walked on lines of their own.
    fn every_wire_schema() -> Vec<Value> {
        vec![
            schema_of::<TrustState>(),
            schema_of::<UntrustedReason>(),
            schema_of::<WatcherLossCause>(),
            schema_of::<WarmingPhase>(),
            schema_of::<ReasonCode>(),
            schema_of::<FindingKind>(),
            schema_of::<FindingSelector>(),
            schema_of::<FindingScope>(),
            schema_of::<Severity>(),
            schema_of::<MaintainerIdentity>(),
            schema_of::<norn_wire::AnswerForm>(),
            schema_of::<norn_wire::Approval>(),
            schema_of::<norn_wire::FreshPlanning>(),
            schema_of::<norn_wire::EarlierAttempt>(),
            schema_of::<norn_wire::RecordedAttempt>(),
            schema_of::<norn_wire::Review>(),
            schema_of::<ErrorDetail>(),
            schema_of::<NameSet>(),
            schema_of::<ErrorEnvelope>(),
            schema_of::<VaultName>(),
            schema_of::<VaultRoot>(),
            schema_of::<SchemaSource>(),
            schema_of::<PollBackend>(),
            schema_of::<VaultAddress>(),
            schema_of::<Verb>(),
            schema_of::<RequestScope>(),
            schema_of::<Addressing>(),
            schema_of::<ResolutionTarget>(),
            schema_of::<Anchor>(),
            schema_of::<Predicate>(),
            schema_of::<Cursor>(),
            schema_of::<CursorKey>(),
            schema_of::<FacetKind>(),
            schema_of::<Moved>(),
            schema_of::<Snapshot>(),
            schema_of::<Page<String>>(),
            schema_of::<AnswerReading>(),
            schema_of::<Rung>(),
            schema_of::<RungReport>(),
            schema_of::<LadderDeclaration>(),
            schema_of::<Freshness>(),
            schema_of::<Score>(),
            schema_of::<SidecarRevision>(),
            schema_of::<EngineSection>(),
            schema_of::<Unsatisfied>(),
            schema_of::<ComparedBy>(),
            schema_of::<AnswerAdvisory>(),
            schema_of::<RungSkipReason>(),
            schema_of::<VaultAnswer<String>>(),
            schema_of::<NotReady>(),
            schema_of::<ControlFileFailure>(),
            schema_of::<ReloadFailure>(),
            schema_of::<DocumentPath>(),
            schema_of::<Span>(),
            schema_of::<Column>(),
            schema_of::<Collection<String>>(),
            schema_of::<BodyText>(),
            schema_of::<norn_wire::Content<String>>(),
            schema_of::<norn_wire::UnknownReason>(),
            schema_of::<LinkHealth>(),
            schema_of::<LinkFamily>(),
            schema_of::<LinkRow>(),
            schema_of::<HeadingRow>(),
            schema_of::<BlockRow>(),
            schema_of::<TagSource>(),
            schema_of::<TagRow>(),
            schema_of::<FieldValue>(),
            schema_of::<DocumentRow>(),
            schema_of::<Candidate>(),
            schema_of::<CandidateHead>(),
            schema_of::<Hint>(),
            schema_of::<FindingRow>(),
            schema_of::<Direction>(),
            schema_of::<SortKey>(),
            schema_of::<Sort>(),
            schema_of::<RungSet>(),
            schema_of::<RungSelection>(),
            schema_of::<Hit>(),
            schema_of::<CollectionSelector>(),
            schema_of::<CollectionPage>(),
            schema_of::<GetReport>(),
            schema_of::<norn_wire::GetResult>(),
            schema_of::<norn_wire::SectionResult>(),
            schema_of::<norn_wire::CatParams>(),
            schema_of::<norn_wire::CatReport>(),
            schema_of::<norn_wire::SourceRefusal>(),
            schema_of::<GroupKey>(),
            schema_of::<GroupEntry>(),
            schema_of::<Tally>(),
            schema_of::<KindTally>(),
            schema_of::<ValidateReport>(),
            schema_of::<FieldType>(),
            schema_of::<ContainerKind>(),
            schema_of::<PathRuleKind>(),
            schema_of::<TagStance>(),
            schema_of::<Facet>(),
            schema_of::<FindParams>(),
            schema_of::<FindReport>(),
            schema_of::<SearchParams>(),
            schema_of::<SearchReport>(),
            schema_of::<GetParams>(),
            schema_of::<CountParams>(),
            schema_of::<CountReport>(),
            schema_of::<ValidateParams>(),
            schema_of::<DescribeParams>(),
            schema_of::<DescribeReport>(),
            schema_of::<Directory>(),
            schema_of::<Registration>(),
            schema_of::<Published>(),
            schema_of::<Fingerprints>(),
            schema_of::<Drift>(),
            schema_of::<EngineStatus>(),
            schema_of::<norn_wire::EmbeddingCoverage>(),
            schema_of::<Advisory>(),
            schema_of::<Attention>(),
            schema_of::<VaultStatus>(),
            schema_of::<norn_wire::RollingHealStatus>(),
            schema_of::<norn_wire::RollingHealProgress>(),
            schema_of::<norn_wire::RollingHealPhase>(),
            schema_of::<norn_wire::WatcherMisses>(),
            schema_of::<RollUp>(),
            schema_of::<VaultChange<SchemaSource>>(),
            schema_of::<VaultReplace<VaultRoot>>(),
            schema_of::<RegisterParams>(),
            schema_of::<RegisterReport>(),
            schema_of::<UnregisterParams>(),
            schema_of::<UnregisterReport>(),
            schema_of::<ListParams>(),
            schema_of::<ListReport>(),
            schema_of::<VaultSetParams>(),
            schema_of::<VaultSetReport>(),
            schema_of::<ResolveParams>(),
            schema_of::<ResolveReport>(),
            schema_of::<StatusParams>(),
            schema_of::<StatusReport>(),
            schema_of::<ReloadOutcome>(),
            schema_of::<ReloadParams>(),
            schema_of::<ReloadReport>(),
            schema_of::<DoctorRegistryParams>(),
            schema_of::<DoctorRegistryReport>(),
            schema_of::<RegistrySanity>(),
            schema_of::<RegistryProblem>(),
            schema_of::<EngineHealth>(),
            schema_of::<ContentHash>(),
            schema_of::<RootIdentity>(),
            schema_of::<OperationId>(),
            schema_of::<OperationKind>(),
            schema_of::<AuthorCondition>(),
            schema_of::<Operation>(),
            schema_of::<FileState>(),
            schema_of::<Transition>(),
            schema_of::<PlanCondition>(),
            schema_of::<Confidence>(),
            schema_of::<SkipReason>(),
            schema_of::<SkippedCandidates>(),
            schema_of::<ValueCandidate>(),
            schema_of::<ValueCandidateHead>(),
            schema_of::<RequiredField>(),
            schema_of::<RequiredFieldHead>(),
            schema_of::<CitedFinding>(),
            schema_of::<Citation>(),
            schema_of::<SkippedFinding>(),
            schema_of::<DocumentPathHead>(),
            schema_of::<AdvisoryValueType>(),
            schema_of::<HygieneConflict>(),
            schema_of::<TypeUse>(),
            schema_of::<ShapeUse>(),
            schema_of::<SpellingUse>(),
            schema_of::<SchemaHygiene>(),
            schema_of::<RepairAdvisory>(),
            schema_of::<AdvisoriesOmitted>(),
            schema_of::<ComputedAdvisories>(),
            schema_of::<RepairAdvisories>(),
            schema_of::<Provenance>(),
            schema_of::<AuthoredPlan>(),
            schema_of::<ResolvedPlan>(),
            schema_of::<PlanDocument>(),
            schema_of::<FolderPath>(),
            schema_of::<Forecast>(),
            schema_of::<RefusedCheck>(),
            schema_of::<UnresolvedReason>(),
            schema_of::<AmbiguousEnd>(),
            schema_of::<UnresolvedOperation>(),
            schema_of::<InterruptionCause>(),
            schema_of::<PlanFault>(),
            schema_of::<ApplyMode>(),
            schema_of::<ApplyParams>(),
            schema_of::<ChangesetOutcome>(),
            schema_of::<TargetResult>(),
            schema_of::<AppliedTarget>(),
            schema_of::<ApplyReport>(),
            schema_of::<AuthoredValue>(),
            schema_of::<norn_wire::FiniteFloat>(),
            schema_of::<ValueMap>(),
            schema_of::<WriteTarget>(),
            schema_of::<ExpectedField>(),
            schema_of::<SchemaViolation>(),
            schema_of::<FieldChange>(),
            schema_of::<SetParams>(),
            schema_of::<DocumentEdit>(),
            schema_of::<EditParams>(),
            schema_of::<NewParams>(),
            schema_of::<MoveParams>(),
            schema_of::<DeleteParams>(),
            schema_of::<RewriteWikilinkParams>(),
            schema_of::<RepairParams>(),
            schema_of::<norn_wire::InitParams>(),
            schema_of::<norn_wire::InitReport>(),
            schema_of::<norn_wire::MigrateParams>(),
            schema_of::<norn_wire::MigrateReport>(),
            schema_of::<LinkRewrite>(),
            schema_of::<LinkKey>(),
            schema_of::<Resolves>(),
            schema_of::<LinkAdvisory>(),
            schema_of::<FilePath>(),
            schema_of::<norn_wire::HistoryId>(),
            schema_of::<norn_wire::RecordId>(),
            schema_of::<norn_wire::AuditDetail>(),
            schema_of::<norn_wire::AuditMaxAge>(),
            schema_of::<norn_wire::AuditFault>(),
            schema_of::<norn_wire::AuditSettings>(),
            schema_of::<norn_wire::UnsavedMark>(),
            schema_of::<norn_wire::ChangeRecord>(),
            schema_of::<norn_wire::UnsavedOutcome>(),
            schema_of::<norn_wire::AuditTrouble>(),
            schema_of::<norn_wire::VaultSetAuditParams>(),
            schema_of::<norn_wire::VaultSetAuditReport>(),
            schema_of::<norn_wire::AuditLook>(),
            schema_of::<norn_wire::VaultRecoverAuditParams>(),
            schema_of::<norn_wire::VaultRecoverAuditReport>(),
            schema_of::<norn_wire::AuditRecovery>(),
            schema_of::<norn_wire::AuditRecoveryRefusal>(),
            schema_of::<norn_wire::ReplacedHistory>(),
            schema_of::<norn_wire::PreservedFile>(),
            schema_of::<norn_wire::AuditParams>(),
            schema_of::<norn_wire::AuditReport>(),
            schema_of::<norn_wire::AuditExportParams>(),
            schema_of::<norn_wire::AuditExportReport>(),
            schema_of::<norn_wire::AuditExportHeader>(),
            schema_of::<norn_wire::AuditExportEnd>(),
            schema_of::<norn_wire::AuditReadRefusal>(),
            schema_of::<norn_wire::AuditArchivesParams>(),
            schema_of::<norn_wire::AuditArchivesReport>(),
            schema_of::<norn_wire::AuditArchive>(),
            schema_of::<norn_wire::ArchiveContents>(),
            schema_of::<norn_wire::AuditPurgeParams>(),
            schema_of::<norn_wire::AuditPurgeReport>(),
            schema_of::<norn_wire::AuditPurgeRefusal>(),
            schema_of::<norn_wire::ArchiveToPurge>(),
            schema_of::<norn_wire::ArchiveFile>(),
            schema_of::<norn_wire::ArchivedHistory>(),
            schema_of::<norn_wire::UnsavedArchive>(),
        ]
    }

    /// Every `description` the schemas carry, at every depth, with the pointer it
    /// sits at so a failure names where to look.
    ///
    /// `description` is a JSON Schema keyword and a field name a wire type may
    /// carry at once: a schema property named `description` sits at
    /// `properties/description` and holds a whole sub-schema of its own. The walk
    /// therefore descends into every object and array value without exception, and
    /// collects text only where the key is `description` and the value is a
    /// string, so a property by that name is walked rather than mistaken for the
    /// keyword and skipped.
    fn descriptions(schema: &Value, at: String, found: &mut Vec<(String, String)>) {
        match schema {
            Value::Object(members) => {
                for (key, value) in members {
                    if key == "description"
                        && let Some(text) = value.as_str()
                    {
                        found.push((at.clone(), text.to_string()));
                    }
                    descriptions(value, format!("{at}/{key}"), found);
                }
            }
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    descriptions(item, format!("{at}/{index}"), found);
                }
            }
            _ => {}
        }
    }

    /// Every description the wire schemas publish, each with the pointer it sits
    /// at.
    fn published_descriptions() -> Vec<(String, String)> {
        let mut found = Vec::new();
        for schema in every_wire_schema() {
            let title = schema
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("a schema")
                .to_string();
            descriptions(&schema, title, &mut found);
        }
        assert!(
            !found.is_empty(),
            "the census walked no descriptions at all"
        );
        found
    }

    /// Whether a description carries a Rust intralink, in any spelling rustdoc
    /// accepts: a shortcut link, which opens with a bracketed backtick, and a
    /// reference link whose target is a Rust path. `](crate:` covers the `crate::`
    /// spelling as well as the bare `crate:` one rustdoc also resolves. A vault's
    /// own link grammars — `[[target]]` and `[title](target)` — are wire
    /// documentation rather than intralinks and carry none of these.
    fn publishes_an_intralink(description: &str) -> bool {
        description.contains("[`")
            || description.contains("](crate:")
            || description.contains("](super::")
    }

    /// Whether a description carries a Rust attribute. An attribute is maintainer
    /// documentation about the Rust type: a consumer reading the schema cannot see
    /// one, cannot write one, and has no vocabulary for what it governs.
    fn publishes_an_attribute(description: &str) -> bool {
        description.contains("#[")
    }

    /// The names a schema advertises as required.
    fn required_names(schema: &Value) -> BTreeSet<&str> {
        schema
            .get("required")
            .and_then(Value::as_array)
            .map(|required| required.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// Whether a schema object advertises that it refuses a key it does not name.
    fn refuses_unknown_keys(schema: &Value) -> bool {
        schema.get("additionalProperties") == Some(&Value::Bool(false))
    }

    /// The branch of an internally tagged enum that pins `tag` to `constant`.
    fn branch<'a>(schema: &'a Value, tag: &str, constant: &str) -> &'a Value {
        branches(schema)
            .iter()
            .find(|branch| tag_constant(branch, tag) == Some(constant))
            .unwrap_or_else(|| panic!("no branch pins `{tag}` to `{constant}`: {schema}"))
    }

    /// A schema's definition of `name`, from its `$defs`.
    fn definition<'a>(schema: &'a Value, name: &str) -> &'a Value {
        schema
            .get("$defs")
            .and_then(|defs| defs.get(name))
            .unwrap_or_else(|| panic!("the schema defines no `{name}`: {schema}"))
    }

    /// What a delete may not carry, as its schema's `not` states it: a
    /// `rewrite_to` beside an `allow_broken_links` of `true`, which its reader
    /// refuses. `false` beside it reads as left out.
    fn rewrite_to_beside_broken_links() -> Value {
        serde_json::json!({
            "required": ["rewrite_to", "allow_broken_links"],
            "properties": {"allow_broken_links": {"const": true}},
        })
    }

    /// Hold that `schema` advertises a target naming a whole document, as its
    /// reader reads one: a string with no `#`, since the first `#` opens an
    /// anchor, which the reader refuses.
    fn assert_names_a_whole_document(schema: &Value, what: &str) {
        assert_eq!(schema["type"].as_str(), Some("string"), "{what}: {schema}");
        assert_eq!(
            schema["pattern"].as_str(),
            Some("^[^#]+$"),
            "{what} admits an anchor its reader refuses: {schema}"
        );
    }

    /// Whether a schema admits `null`: its type is `null` or a list naming it, or
    /// one of its alternatives admits it.
    fn admits_null(schema: &Value) -> bool {
        let typed = match schema.get("type") {
            Some(Value::String(name)) => name == "null",
            Some(Value::Array(names)) => names.iter().any(|name| name == "null"),
            _ => false,
        };
        typed
            || ["anyOf", "oneOf"].iter().any(|keyword| {
                schema
                    .get(keyword)
                    .and_then(Value::as_array)
                    .is_some_and(|alternatives| alternatives.iter().any(admits_null))
            })
    }

    /// Whether an object holding exactly the keys `present` satisfies the
    /// structure of `schema` the three-form rule is stated with: `required`,
    /// `not`, `anyOf` and `oneOf`. The crate holds no schema validator, so the
    /// subset its exclusivity is written in is evaluated here.
    fn admits_keys(schema: &Value, present: &BTreeSet<&str>) -> bool {
        let required = schema
            .get("required")
            .and_then(Value::as_array)
            .is_none_or(|names| {
                names
                    .iter()
                    .filter_map(Value::as_str)
                    .all(|name| present.contains(name))
            });
        let count = |keyword: &str| {
            schema
                .get(keyword)
                .and_then(Value::as_array)
                .map(|branches| branches.iter().filter(|b| admits_keys(b, present)).count())
        };
        required
            && schema
                .get("not")
                .is_none_or(|forbidden| !admits_keys(forbidden, present))
            && count("anyOf").is_none_or(|admitted| admitted >= 1)
            && count("oneOf").is_none_or(|admitted| admitted == 1)
    }

    /// The retrieval rungs as the schemas spell them, derived from the rung
    /// vocabulary itself.
    fn retrieval_rung_spellings() -> Vec<Value> {
        [Rung::Lexical, Rung::Vector, Rung::Expansion, Rung::Rerank]
            .into_iter()
            .filter(|rung| rung.retrieves())
            .map(|rung| serde_json::to_value(rung).expect("a rung as JSON"))
            .collect()
    }

    /// Every public wire type derives a JSON Schema declaring its dialect.
    #[test]
    fn every_wire_type_derives_a_schema() {
        // every_wire_type_derives_a_schema
        {
            for schema in every_wire_schema() {
                assert!(
                    schema.get("$schema").is_some(),
                    "the schema declares no dialect: {schema}"
                );
            }
        }
    }

    /// No published JSON Schema description leaks a Rust intralink or attribute, and the census detects all spellings including fields named `description`.
    #[test]
    fn no_published_description_carries_a_rust_intralink_or_attribute() {
        // no_published_description_carries_a_rust_intralink
        {
            for (at, description) in &published_descriptions() {
                assert!(
                    !publishes_an_intralink(description),
                    "the description at {at} publishes a Rust intralink: {description}"
                );
            }
        }
        // no_published_description_carries_a_rust_attribute
        {
            for (at, description) in &published_descriptions() {
                assert!(
                    !publishes_an_attribute(description),
                    "the description at {at} publishes a Rust attribute: {description}"
                );
            }
        }
        // the_intralink_census_reads_every_spelling_a_rust_link_takes
        {
            for leaked in [
                "the head [`CandidateHead`] carries",
                "see [the head](crate::finding_row::CandidateHead)",
                "see [the head](crate:finding_row)",
                "see [the head](super::CandidateHead)",
            ] {
                assert!(
                    publishes_an_intralink(leaked),
                    "the census reads no intralink in: {leaked}"
                );
            }
            for kept in [
                "A wikilink, `[[target]]`.",
                "An inline Markdown link, `[title](target)`.",
            ] {
                assert!(
                    !publishes_an_intralink(kept),
                    "the census reads a link grammar as an intralink: {kept}"
                );
            }
        }
        // the_census_walks_a_schema_property_named_description
        {
            let schema = serde_json::json!({
                "title": "Facet",
                "description": "A facet of the vault's schema.",
                "properties": {
                    "description": {
                        "type": "string",
                        "description": "What the schema says the folder is for.",
                    },
                },
            });
            let mut found = Vec::new();
            descriptions(&schema, "Facet".to_string(), &mut found);
            assert!(
                found.contains(&(
                    "Facet/properties/description".to_string(),
                    "What the schema says the folder is for.".to_string()
                )),
                "the census walked past the sub-schema of a property named description: {found:?}"
            );
        }
    }

    /// ErrorEnvelope, ReasonCode, ErrorDetail, FindingKind, TrustState, UntrustedReason, NameSet, and Severity advertise their contracted tags and references.
    #[test]
    fn envelope_error_and_trust_schema_tags_and_references() {
        // an_envelope_requires_three_fields_and_can_name_a_record
        {
            let schema = schema_of::<ErrorEnvelope>();
            assert_eq!(schema.get("type").and_then(Value::as_str), Some("object"));
            assert_eq!(
                property_names(&schema),
                ["code", "message", "detail", "record"]
                    .into_iter()
                    .collect()
            );
            let required: BTreeSet<&str> = schema["required"]
                .as_array()
                .expect("the required list")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert_eq!(
                required,
                ["code", "message", "detail"].into_iter().collect(),
                "every field of the envelope is present on every refusal"
            );
        }
        // an_envelope_refers_to_the_code_and_the_detail
        {
            let schema = schema_of::<ErrorEnvelope>();
            assert_eq!(
                schema["properties"]["code"]["$ref"].as_str(),
                Some("#/$defs/ReasonCode")
            );
            assert_eq!(
                schema["properties"]["detail"]["$ref"].as_str(),
                Some("#/$defs/ErrorDetail")
            );
            for definition in [
                "ReasonCode",
                "ErrorDetail",
                "UntrustedReason",
                "MaintainerIdentity",
            ] {
                assert!(
                    schema["$defs"][definition].is_object(),
                    "the envelope's schema carries no definition of {definition}"
                );
            }
        }
        // an_error_detail_advertises_the_code_as_its_tag
        {
            let schema = schema_of::<ErrorDetail>();
            assert_eq!(
                sorted(tag_constants(&schema, "code")),
                sorted([
                    "host/duplicate-root",
                    "host/shared-schema",
                    "host/entry-untrusted",
                    "host/maintainer-contended",
                    "host/unknown-vault",
                    "host/registration-changed",
                    "host/already-served",
                    "host/entry-held",
                    "host/entry-not-ready",
                    "host/reader-unavailable",
                    "host/registry-unwritable",
                    "host/read-failed",
                    "host/apply-not-run",
                    "host/apply-outcome-unknown",
                    "vault/ambiguous-root",
                    "vault/root-unavailable",
                    "vault/ambiguous-target",
                    "vault/unknown-target",
                    "vault/unknown-rule",
                    "vault/unknown-field",
                    "vault/reload-busy",
                    "vault/reload-failed",
                    "vault/cursor-order-changed",
                    "vault/unreadable-bound",
                    "vault/plan-refused",
                    "vault/approval-refused",
                    "vault/root-changed",
                    "vault/plan-interrupted",
                    "vault/write-failed",
                    "vault/migration-refused",
                    "request/out-of-bound",
                    "request/part-not-taken",
                    "request/cursor-not-taken",
                    "request/unreadable-target",
                    "request/plan-invalid",
                    "request/unsatisfied",
                    "engine/not-enabled",
                    "engine/unavailable",
                    "engine/failed",
                    "serve/bad-request",
                    "serve/unauthorized",
                    "serve/hello-refused",
                    "serve/request-too-large",
                    "serve/token-file-unreadable",
                    "serve/unknown-verb",
                    "serve/busy",
                    "serve/draining",
                    "serve/outcome-unknown",
                    "serve/drain-refused",
                    "token/label-taken",
                    "token/unknown-label",
                    "token/last-token",
                    "token/file-unwritable",
                    "host/transition-ledger-refused",
                    "vault/transition-withheld",
                    "host/transition-unapproved",
                    "serve/report-stale",
                    "serve/host-unprepared",
                    "vault/rebuild-refused",
                    "vault/source-refused",
                    "host/audit-unavailable",
                    "vault/audit-recovery-refused",
                    "host/audit-purge-refused",
                    "host/audit-read-refused",
                ])
            );
        }
        // a_reason_code_advertises_its_flat_namespaced_string
        {
            let schema = schema_of::<ReasonCode>();
            let codes: Vec<&str> = branches(&schema)
                .iter()
                .map(|branch| {
                    string_constant(branch)
                        .unwrap_or_else(|| panic!("a code branch is not a pinned string: {branch}"))
                })
                .collect();
            assert_eq!(
                sorted(codes),
                sorted([
                    "host/duplicate-root",
                    "host/shared-schema",
                    "host/entry-untrusted",
                    "host/maintainer-contended",
                    "host/unknown-vault",
                    "host/registration-changed",
                    "host/already-served",
                    "host/entry-held",
                    "host/entry-not-ready",
                    "host/reader-unavailable",
                    "host/registry-unwritable",
                    "host/read-failed",
                    "host/apply-not-run",
                    "host/apply-outcome-unknown",
                    "vault/ambiguous-root",
                    "vault/root-unavailable",
                    "vault/ambiguous-target",
                    "vault/unknown-target",
                    "vault/unknown-rule",
                    "vault/unknown-field",
                    "vault/reload-busy",
                    "vault/reload-failed",
                    "vault/cursor-order-changed",
                    "vault/unreadable-bound",
                    "vault/plan-refused",
                    "vault/approval-refused",
                    "vault/root-changed",
                    "vault/plan-interrupted",
                    "vault/write-failed",
                    "vault/migration-refused",
                    "request/out-of-bound",
                    "request/part-not-taken",
                    "request/cursor-not-taken",
                    "request/unreadable-target",
                    "request/plan-invalid",
                    "request/unsatisfied",
                    "engine/not-enabled",
                    "engine/unavailable",
                    "engine/failed",
                    "serve/bad-request",
                    "serve/unauthorized",
                    "serve/hello-refused",
                    "serve/request-too-large",
                    "serve/token-file-unreadable",
                    "serve/unknown-verb",
                    "serve/busy",
                    "serve/draining",
                    "serve/outcome-unknown",
                    "serve/drain-refused",
                    "token/label-taken",
                    "token/unknown-label",
                    "token/last-token",
                    "token/file-unwritable",
                    "host/transition-ledger-refused",
                    "vault/transition-withheld",
                    "host/transition-unapproved",
                    "serve/report-stale",
                    "serve/host-unprepared",
                    "vault/rebuild-refused",
                    "vault/source-refused",
                    "host/audit-unavailable",
                    "vault/audit-recovery-refused",
                    "host/audit-purge-refused",
                    "host/audit-read-refused",
                ])
            );
        }
        // a_finding_kind_advertises_its_flat_namespaced_string
        {
            let schema = schema_of::<FindingKind>();
            let kinds: Vec<&str> = branches(&schema)
                .iter()
                .map(|branch| {
                    string_constant(branch)
                        .unwrap_or_else(|| panic!("a kind branch is not a pinned string: {branch}"))
                })
                .collect();
            assert_eq!(
                sorted(kinds.clone()),
                sorted([
                    "document/path-bytes-not-utf8",
                    "document/path-names-no-document",
                    "document/body-bytes-not-utf8",
                    "document/unreadable",
                    "document/frontmatter-too-large",
                    "document/frontmatter-unclosed",
                    "document/frontmatter-unreadable",
                    "document/undeclared-tag",
                    "link/broken",
                    "link/ambiguous",
                    "link/missing-heading",
                    "link/missing-block",
                    "link/vault-scheme",
                    "document/misplaced",
                    "document/rules-conflict",
                    "field/required-missing",
                    "field/forbidden",
                    "field/not-one-of",
                    "field/too-long",
                    "field/wrong-target-type",
                    "field/type-mismatch",
                    "field/shape-mismatch",
                    "field/rules-conflict",
                    "directory/unreadable"
                ])
            );
            // The derived schema enumerates the enum itself, so holding ALL equal to
            // it keeps the walkable registry from drifting behind a new variant.
            assert_eq!(
                sorted(kinds),
                sorted(FindingKind::ALL.map(|kind| kind.as_str()))
            );
        }
        // a_finding_selector_advertises_every_kind_the_families_and_the_shorthand
        {
            let schema = schema_of::<FindingSelector>();
            let branches = schema["anyOf"].as_array().expect("a choice of branches");
            let constants: Vec<&str> = branches.iter().filter_map(string_constant).collect();
            assert_eq!(constants, ["link/missing-anchor"]);
            assert!(
                branches
                    .iter()
                    .any(|branch| branch["$ref"].as_str() == Some("#/$defs/FindingKind")),
                "a selector restates the kinds: {schema}"
            );
            let families = branches
                .iter()
                .find(|branch| branch["enum"].is_array())
                .expect("a branch of families");
            assert_eq!(
                families["enum"],
                serde_json::json!(["directory/*", "document/*", "field/*", "link/*"])
            );
        }
        // a_request_selects_by_selector_and_a_response_reports_a_kind
        {
            for schema in [schema_of::<ValidateParams>(), schema_of::<RepairParams>()] {
                assert_eq!(
                    schema["properties"]["kinds"]["items"]["$ref"].as_str(),
                    Some("#/$defs/FindingSelector")
                );
            }
            for schema in [
                schema_of::<ValidateReport>(),
                schema_of::<FindingRow>(),
                schema_of::<KindTally>(),
                schema_of::<CursorKey>(),
            ] {
                assert!(
                    schema["$defs"]["FindingKind"].is_object(),
                    "a response names no kind: {schema}"
                );
                for selector in ["link/missing-anchor", "link/*", "field/*"] {
                    assert!(
                        !schema.to_string().contains(selector),
                        "a response offers `{selector}`: {schema}"
                    );
                }
            }
        }
        // a_trust_state_advertises_its_state_tag
        {
            let schema = schema_of::<TrustState>();
            assert_eq!(
                sorted(tag_constants(&schema, "state")),
                sorted(["unattached", "warming", "ready", "untrusted"])
            );
        }
        // an_untrusted_reason_advertises_its_kind_tag
        {
            let schema = schema_of::<UntrustedReason>();
            assert_eq!(
                sorted(tag_constants(&schema, "kind")),
                sorted([
                    "watcher_overflow",
                    "watcher_lost",
                    "environmental_refusal",
                    "store_damaged_rebuilding",
                    "store_damaged_awaiting_demand",
                    "schema_unreadable",
                    "control_file_refused",
                    "leg_unwound",
                ])
            );
        }
        // a_lost_watcher_advertises_a_typed_cause_beside_its_prose
        {
            let schema = schema_of::<UntrustedReason>();
            let lost = branches(&schema)
                .iter()
                .find(|branch| tag_constant(branch, "kind") == Some("watcher_lost"))
                .expect("the watcher_lost branch");
            assert_eq!(
                property_names(lost),
                ["kind", "cause", "detail"].into_iter().collect()
            );
            assert_eq!(
                lost["properties"]["cause"]["$ref"].as_str(),
                Some("#/$defs/WatcherLossCause")
            );
            assert_eq!(
                lost["properties"]["detail"]["type"].as_str(),
                Some("string")
            );
            assert_eq!(
                sorted(
                    branches(&schema_of::<WatcherLossCause>())
                        .iter()
                        .map(|branch| string_constant(branch).unwrap_or_else(|| panic!(
                            "a cause branch is not a pinned string: {branch}"
                        )))
                ),
                sorted(["backend", "coverage_lost", "synchronization_expired",])
            );
        }
        // a_warming_state_advertises_its_phase_and_its_two_counters_in_snake_case
        {
            let schema = schema_of::<TrustState>();
            let warming = branches(&schema)
                .iter()
                .find(|branch| tag_constant(branch, "state") == Some("warming"))
                .expect("the warming branch");
            assert_eq!(
                property_names(warming),
                ["state", "phase", "run", "step", "healed", "total_estimate"]
                    .into_iter()
                    .collect()
            );
            assert_eq!(
                warming["properties"]["phase"]["$ref"].as_str(),
                Some("#/$defs/WarmingPhase")
            );
            assert_eq!(
                sorted(branches(&schema_of::<WarmingPhase>()).iter().map(|branch| {
                    string_constant(branch).unwrap_or_else(|| {
                        panic!("a phase branch is not a pinned string: {branch}")
                    })
                })),
                sorted(["installing_coverage", "healing", "releasing_coverage"])
            );
            let estimate: BTreeSet<&str> = warming["properties"]["total_estimate"]["type"]
                .as_array()
                .expect("the estimate's advertised types")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert_eq!(estimate, ["integer", "null"].into_iter().collect());
        }
        // a_name_set_advertises_the_two_distinct_names_it_holds
        {
            let schema = schema_of::<NameSet>();
            assert_eq!(schema["type"].as_str(), Some("array"));
            assert_eq!(schema["items"]["$ref"].as_str(), Some("#/$defs/VaultName"));
            assert_eq!(
                schema["minItems"].as_u64(),
                Some(2),
                "the name set advertises a list that names one collision party or none: {schema}"
            );
            assert_eq!(
                schema["uniqueItems"].as_bool(),
                Some(true),
                "the name set advertises a list that names one party twice: {schema}"
            );
            assert_eq!(
                schema["$defs"]["VaultName"]["pattern"].as_str(),
                schema_of::<VaultName>()["pattern"].as_str(),
                "the referenced definition is not the name's own grammar: {schema}"
            );
        }
        // every_collision_advertises_the_one_name_set
        {
            let detail = schema_of::<ErrorDetail>();
            for (code, field) in [
                ("host/duplicate-root", "aliases"),
                ("host/shared-schema", "aliases"),
                ("vault/ambiguous-root", "candidates"),
            ] {
                let branch = branches(&detail)
                    .iter()
                    .find(|branch| tag_constant(branch, "code") == Some(code))
                    .unwrap_or_else(|| panic!("the {code} branch is not advertised: {detail}"));
                assert_eq!(
                    property_names(branch),
                    ["code", field].into_iter().collect()
                );
                assert_eq!(
                    branch["properties"][field]["$ref"].as_str(),
                    Some("#/$defs/NameSet"),
                    "{code} does not carry the one name set: {detail}"
                );
            }
            assert_eq!(
                detail["$defs"]["NameSet"]["minItems"].as_u64(),
                Some(2),
                "the referenced definition carries no floor: {detail}"
            );

            let problem = schema_of::<RegistryProblem>();
            let branch = branches(&problem)
                .iter()
                .find(|branch| tag_constant(branch, "problem") == Some("duplicate_root"))
                .unwrap_or_else(|| {
                    panic!("the duplicate-root problem is not advertised: {problem}")
                });
            assert_eq!(
                property_names(branch),
                ["problem", "aliases"].into_iter().collect()
            );
            assert_eq!(
                branch["properties"]["aliases"]["$ref"].as_str(),
                Some("#/$defs/NameSet"),
                "the problem does not carry the one name set: {problem}"
            );
            assert_eq!(
                problem["$defs"]["NameSet"]["uniqueItems"].as_bool(),
                Some(true),
                "the referenced definition holds no name to being named once: {problem}"
            );
        }
    }

    /// Hand-written string and opaque schemas match their parser grammars.
    #[test]
    fn grammar_backed_string_and_opaque_schemas() {
        // a_vault_name_advertises_the_grammar_it_is_parsed_through
        {
            let schema = schema_of::<VaultName>();
            assert_eq!(schema["type"].as_str(), Some("string"));
            assert_eq!(schema["pattern"].as_str(), Some(VaultName::PATTERN));
            assert_eq!(
                schema["maxLength"].as_u64(),
                Some(VaultName::MAXIMUM_BYTES as u64)
            );
            assert_eq!(
                schema["description"].as_str(),
                Some(
                    "A vault's name: a lowercase letter, then lowercase letters, digits, `+`, `.` and `-`, at most 255 bytes of them."
                )
            );
        }
        // a_recorded_path_advertises_the_grammar_it_is_parsed_through
        {
            for (schema, description) in [
                (
                    schema_of::<VaultRoot>(),
                    "A vault's root directory: an absolute UTF-8 path.",
                ),
                (
                    schema_of::<SchemaSource>(),
                    "Where a vault's schema is read from: an absolute UTF-8 path.",
                ),
            ] {
                assert_eq!(schema["type"].as_str(), Some("string"));
                assert_eq!(schema["description"].as_str(), Some(description));
                assert!(
                    schema.get("pattern").is_none(),
                    "a recorded path advertises a pattern: {schema}"
                );
            }
        }
        // a_vault_address_advertises_its_by_tag_and_the_grammar_behind_it
        {
            let schema = schema_of::<VaultAddress>();
            assert_eq!(
                sorted(tag_constants(&schema, "by")),
                sorted(["name", "resolved"])
            );
            let branch = branches(&schema)
                .iter()
                .find(|branch| tag_constant(branch, "by") == Some("name"))
                .expect("the name branch");
            assert_eq!(property_names(branch), ["by", "name"].into_iter().collect());
            assert_eq!(
                branch["properties"]["name"]["$ref"].as_str(),
                Some("#/$defs/VaultName")
            );
            assert!(
                schema["$defs"]["VaultName"].is_object(),
                "the referenced definition is absent: {schema}"
            );
        }
        // a_verb_and_a_scope_advertise_their_bare_strings
        {
            let members = |schema: &Value| -> Vec<String> {
                branches(schema)
                    .iter()
                    .map(|branch| {
                        string_constant(branch)
                            .unwrap_or_else(|| panic!("a branch is not a pinned string: {branch}"))
                            .to_owned()
                    })
                    .collect()
            };
            let verbs = members(&schema_of::<Verb>());
            assert_eq!(verbs.len(), Verb::ALL.len());
            assert_eq!(
                sorted(verbs.iter().map(String::as_str)),
                sorted(Verb::ALL.map(|verb| verb.as_str()))
            );
            let scopes = members(&schema_of::<RequestScope>());
            assert_eq!(
                sorted(scopes.iter().map(String::as_str)),
                sorted(["vault", "registry", "installation"])
            );
        }
        // a_resolution_target_advertises_the_grammar_it_is_parsed_through
        {
            let schema = schema_of::<ResolutionTarget>();
            assert_eq!(schema["type"].as_str(), Some("string"));
            assert_eq!(
                schema["description"].as_str(),
                Some(
                    "What a request names one document by: a path suffix, optionally followed by `#` and a heading, or `#^` and a block identifier. The path suffix is not empty."
                )
            );
            assert!(
                schema.get("pattern").is_none(),
                "a target advertises a pattern: {schema}"
            );
        }
        // a_document_path_advertises_the_grammar_it_is_parsed_through
        {
            let schema = schema_of::<DocumentPath>();
            assert_eq!(schema["type"].as_str(), Some("string"));
            assert_eq!(schema["minLength"].as_u64(), Some(1));
            assert!(schema.get("pattern").is_none(), "{schema}");
            for sentence in [
                "Not empty",
                "relative to the vault root",
                "backslash",
                "control character",
                "empty, `.` or `..`",
                "extension",
            ] {
                assert!(
                    schema["description"]
                        .as_str()
                        .is_some_and(|text| text.contains(sentence)),
                    "the description does not say `{sentence}`: {schema}"
                );
            }
        }
        // a_cursor_advertises_one_opaque_string
        {
            let schema = schema_of::<Cursor>();
            assert_eq!(schema["type"].as_str(), Some("string"));
            assert_eq!(schema["pattern"].as_str(), Some("^[A-Za-z0-9_-]+$"));
            let description = schema["description"]
                .as_str()
                .expect("a cursor advertises a description");
            assert!(
                description.contains("Opaque") && description.contains("unchanged"),
                "the description does not say the string is opaque: {description}"
            );
            assert!(
                schema.get("properties").is_none(),
                "a cursor advertises fields a consumer could read: {schema}"
            );
        }
        // a_content_hash_advertises_the_grammar_it_is_parsed_through
        {
            let schema = schema_of::<ContentHash>();
            assert_eq!(schema["type"].as_str(), Some("string"));
            assert_eq!(schema["pattern"].as_str(), Some(ContentHash::PATTERN));
            assert_eq!(ContentHash::PATTERN, "^sha256:[0-9a-f]{64}$");
        }
        // a_root_identity_advertises_an_opaque_string_compared_for_equality
        {
            let schema = schema_of::<RootIdentity>();
            assert_eq!(schema["type"].as_str(), Some("string"));
            assert_eq!(schema["pattern"].as_str(), Some("^[0-9a-f]{32}$"));
            assert!(
                schema["description"]
                    .as_str()
                    .is_some_and(|text| text.contains("equality")),
                "the description does not say the identity is compared for equality: {schema}"
            );
        }
    }

    /// Bounded heads advertise their ceilings, recursive value trees refer to themselves, and rung schemas exclude presets.
    #[test]
    fn bounded_heads_rungs_and_tree_value_schemas() {
        // a_candidate_head_advertises_the_ceiling_it_is_read_through
        {
            let schema = schema_of::<CandidateHead>();
            assert_eq!(
                schema["description"].as_str(),
                Some(
                    "The bounded head of the documents a target could have named, with how many there were. The candidates are in the resolution ladder's deterministic order and stop at the ceiling this schema advertises, and the total beside them is never below the candidates carried: a smaller total heads nothing, and the read refuses it."
                ),
                "the hand-written head states less than the read enforces: {schema}"
            );
            let candidates = &schema["properties"]["candidates"];
            assert_eq!(candidates["type"].as_str(), Some("array"));
            assert_eq!(
                candidates["maxItems"].as_u64(),
                Some(CANDIDATE_HEAD as u64),
                "the head does not advertise the ceiling it is read through: {schema}"
            );
            assert_eq!(
                candidates["items"]["$ref"].as_str(),
                Some("#/$defs/Candidate"),
                "the head restates a candidate rather than referring to it: {schema}"
            );
        }
        // a_value_head_advertises_the_bound_it_is_read_through
        {
            let schema = schema_of::<ValueHead>();
            assert_eq!(
                property_names(&schema),
                ["text", "byte_length", "hash"].into_iter().collect()
            );
            let text = &schema["properties"]["text"];
            assert_eq!(text["type"].as_str(), Some("string"));
            assert_eq!(
                text["maxLength"].as_u64(),
                Some(VALUE_HEAD_BYTES as u64),
                "the head does not advertise the bound it is read through: {schema}"
            );
            assert_eq!(
                schema["required"],
                serde_json::json!(["text", "byte_length", "hash"])
            );
            assert_eq!(
                schema["properties"]["hash"]["$ref"].as_str(),
                Some("#/$defs/ContentHash"),
                "the head restates a hash rather than referring to it: {schema}"
            );
        }
        // the_repair_heads_advertise_the_ceiling_they_are_read_through
        {
            for (schema, list, item) in [
                (
                    schema_of::<ValueCandidateHead>(),
                    "candidates",
                    "#/$defs/ValueCandidate",
                ),
                (
                    schema_of::<RequiredFieldHead>(),
                    "fields",
                    "#/$defs/RequiredField",
                ),
            ] {
                assert_eq!(
                    property_names(&schema),
                    [list, "total"].into_iter().collect()
                );
                assert_eq!(
                    required_names(&schema),
                    [list, "total"].into_iter().collect()
                );
                assert!(refuses_unknown_keys(&schema), "{schema} admits any key");
                assert_eq!(
                    schema["properties"][list]["maxItems"].as_u64(),
                    Some(CANDIDATE_HEAD as u64),
                    "the head does not advertise the ceiling it is read through: {schema}"
                );
                assert_eq!(
                    schema["properties"][list]["items"]["$ref"].as_str(),
                    Some(item)
                );
            }
            assert_eq!(
                property_names(&schema_of::<ValueCandidate>()),
                ["value", "rule"].into_iter().collect()
            );
            assert_eq!(
                required_names(&schema_of::<ValueCandidate>()),
                ["value"].into_iter().collect()
            );
            assert_eq!(
                required_names(&schema_of::<RequiredField>()),
                ["field"].into_iter().collect()
            );
        }
        // a_field_value_advertises_a_tree_rather_than_json_in_a_string
        {
            let schema = schema_of::<FieldValue>();
            let branch = |kind: &str| {
                branches(&schema)
                    .iter()
                    .find(|branch| tag_constant(branch, "kind") == Some(kind))
                    .unwrap_or_else(|| panic!("the {kind} branch"))
                    .clone()
            };
            let sequence = branch("sequence");
            assert_eq!(
                property_names(&sequence),
                ["kind", "items"].into_iter().collect()
            );
            assert_eq!(
                sequence["properties"]["items"]["items"]["$ref"].as_str(),
                Some("#"),
                "a sequence does not hold field values: {sequence}"
            );
            let map = branch("map");
            assert_eq!(
                property_names(&map),
                ["kind", "entries"].into_iter().collect()
            );
            assert_eq!(
                map["properties"]["entries"]["additionalProperties"]["$ref"].as_str(),
                Some("#"),
                "a map does not hold field values: {map}"
            );
            assert!(
                !schema.to_string().contains("raw_json"),
                "a field value advertises JSON in a string: {schema}"
            );
        }
        // a_written_value_advertises_a_tree_of_plain_values
        {
            let schema = schema_of::<AuthoredValue>();
            assert_eq!(
                schema["type"],
                serde_json::json!([
                    "null", "boolean", "integer", "number", "string", "array", "object"
                ])
            );
            assert_eq!(schema["items"]["$ref"].as_str(), Some("#"));
            assert_eq!(schema["additionalProperties"]["$ref"].as_str(), Some("#"));
            assert!(
                schema.get("properties").is_none(),
                "a value is tagged: {schema}"
            );
            let description = schema["description"].as_str().expect("a description");
            for promise in [
                "finite",
                "order",
                "each key once",
                "signed 64-bit",
                "fraction",
                "exponent",
            ] {
                assert!(description.contains(promise), "{description}");
            }
        }
        // a_rung_set_advertises_the_resolved_set_and_no_preset
        {
            let schema = schema_of::<RungSet>();
            assert_eq!(schema["type"].as_str(), Some("array"));
            assert_eq!(
                schema["minItems"].as_u64(),
                Some(1),
                "the set advertises a ladder that runs no rung: {schema}"
            );
            assert_eq!(schema["uniqueItems"].as_bool(), Some(true));
            assert_eq!(
                schema["contains"]["enum"].as_array(),
                Some(&retrieval_rung_spellings()),
                "the set advertises a ladder holding no retrieval rung: {schema}"
            );
            assert!(
                schema["$defs"]["Rung"].is_object(),
                "a rung set carries no definition of a rung: {schema}"
            );
            for preset in ["hybrid", "semantic"] {
                assert!(
                    !schema.to_string().contains(preset),
                    "the set advertises the preset spelling `{preset}`"
                );
            }
        }
        // a_rung_selection_advertises_two_disjoint_members_and_no_preset
        {
            let schema = schema_of::<RungSelection>();
            assert_eq!(
                sorted(tag_constants(&schema, "select")),
                sorted(["enabled", "exactly"])
            );
            for branch in branches(&schema) {
                let fields: BTreeSet<&str> = property_names(branch);
                let expected: BTreeSet<&str> = match tag_constant(branch, "select") {
                    Some("enabled") => ["select", "without"].into_iter().collect(),
                    Some("exactly") => ["select", "rungs"].into_iter().collect(),
                    other => panic!("a selection advertises the member {other:?}"),
                };
                assert_eq!(fields, expected, "a selection holds another's field");
                if tag_constant(branch, "select") == Some("enabled") {
                    let without = &schema["$defs"]["RungSubtraction"];
                    assert_eq!(
                        branch["properties"]["without"]["$ref"].as_str(),
                        Some("#/$defs/RungSubtraction")
                    );
                    assert_eq!(without["type"].as_str(), Some("array"));
                    assert_eq!(without["uniqueItems"].as_bool(), Some(true));
                    let every: Vec<Value> = without["not"]["allOf"]
                        .as_array()
                        .expect("a subtraction advertises what it may not leave out")
                        .iter()
                        .map(|clause| clause["contains"]["const"].clone())
                        .collect();
                    assert_eq!(
                        every,
                        retrieval_rung_spellings(),
                        "a subtraction advertises that it may leave out every retrieval rung: {without}"
                    );
                }
                assert_eq!(
                    branch["additionalProperties"].as_bool(),
                    Some(false),
                    "a selection advertises that it drops a field it does not hold: {branch}"
                );
            }
            for preset in ["hybrid", "semantic"] {
                assert!(
                    !schema.to_string().contains(preset),
                    "the selection advertises the preset spelling `{preset}`"
                );
            }
        }
        // a_predicate_advertises_its_op_tag_and_the_types_behind_it
        {
            let schema = schema_of::<Predicate>();
            assert_eq!(
                sorted(tag_constants(&schema, "op")),
                sorted([
                    "eq",
                    "not_eq",
                    "in",
                    "has",
                    "missing",
                    "before",
                    "after",
                    "on",
                    "starts_with",
                    "ends_with",
                    "contains",
                    "matches",
                    "path",
                    "links_to",
                    "resolves",
                    "tag",
                    "tag_exact",
                    "has_finding",
                ])
            );
            let branch = |op: &str| {
                branches(&schema)
                    .iter()
                    .find(|branch| tag_constant(branch, "op") == Some(op))
                    .unwrap_or_else(|| panic!("the {op} branch"))
                    .clone()
            };
            assert_eq!(
                property_names(&branch("eq")),
                ["op", "key", "value"].into_iter().collect()
            );
            assert_eq!(
                branch("in")["properties"]["values"]["minItems"].as_u64(),
                Some(1),
                "the in branch advertises a membership in no value: {schema}"
            );
            for op in ["starts_with", "ends_with", "contains"] {
                assert_eq!(
                    property_names(&branch(op)),
                    ["op", "key", "value"].into_iter().collect()
                );
                assert_eq!(
                    branch(op)["properties"]["value"]["minLength"].as_u64(),
                    Some(1),
                    "the {op} branch advertises an empty text"
                );
            }
            for op in ["links_to", "resolves"] {
                assert_eq!(
                    branch(op)["properties"]["target"]["$ref"].as_str(),
                    Some("#/$defs/ResolutionTarget"),
                    "the {op} branch restates the target grammar"
                );
            }
            assert_eq!(
                branch("has_finding")["properties"]["kind"]["$ref"].as_str(),
                Some("#/$defs/FindingSelector")
            );
            assert_eq!(
                branch("on")["properties"]["day"]["pattern"].as_str(),
                Some("^(today|[0-9]{4}-[0-9]{2}-[0-9]{2})$")
            );
            for definition in ["ResolutionTarget", "FindingSelector", "FindingKind"] {
                assert!(
                    schema["$defs"][definition].is_object(),
                    "the referenced definition is absent: {schema}"
                );
            }
        }
    }

    /// Plan, write, and repair schemas enforce closed objects, strict nullability, closed vault addresses, and closed embedded heads while answer types stay open.
    #[test]
    fn plan_and_write_schemas_enforce_closed_objects_and_vault_address() {
        // an_operation_advertises_null_exactly_where_its_reader_takes_one
        {
            let schema = schema_of::<Operation>();
            let branch = branch(&schema, "kind", "delete_document");
            for part in ["id", "requires", "footnote", "conditions", "cascade"] {
                let json = format!(
                    r#"{{"kind":"delete_document","fields":{{"path":"notes/b.md"}},"{part}":null}}"#
                );
                assert_eq!(
                    admits_null(&branch["properties"][part]),
                    serde_json::from_str::<Operation>(&json).is_ok(),
                    "the schema and the reader disagree on a null `{part}`: {}",
                    branch["properties"][part]
                );
            }
        }
        // every_plan_type_advertises_its_fields_and_admits_no_other
        {
            for (schema, fields) in [
                (
                    schema_of::<ResolvedPlan>(),
                    vec![
                        "plan",
                        "vault",
                        "root",
                        "operations",
                        "transitions",
                        "conditions",
                        "provenance",
                        "force",
                        "footnote",
                    ],
                ),
                (
                    schema_of::<AuthoredPlan>(),
                    vec!["plan", "vault", "operations", "force", "footnote"],
                ),
                (schema_of::<Transition>(), vec!["path", "before", "after"]),
                (
                    schema_of::<Provenance>(),
                    vec![
                        "finding_generation",
                        "citations",
                        "skipped",
                        "remaining",
                        "cursor",
                        "advisories",
                    ],
                ),
                (
                    schema_of::<SkippedFinding>(),
                    vec![
                        "finding",
                        "reason",
                        "path",
                        "kind",
                        "field",
                        "link",
                        "tag",
                        "value",
                        "candidates",
                        "required_fields",
                        "proposed",
                        "note",
                    ],
                ),
                (schema_of::<Citation>(), vec!["operation", "findings"]),
                (
                    schema_of::<CitedFinding>(),
                    vec!["finding", "value", "confidence", "notes"],
                ),
            ] {
                assert_eq!(property_names(&schema), fields.into_iter().collect());
                assert!(refuses_unknown_keys(&schema), "{schema} admits any key");
            }
            assert_eq!(
                required_names(&schema_of::<ResolvedPlan>()),
                [
                    "plan",
                    "vault",
                    "root",
                    "operations",
                    "transitions",
                    "conditions"
                ]
                .into_iter()
                .collect()
            );
            assert_eq!(
                sorted(tag_constants(&schema_of::<AuthorCondition>(), "condition")),
                sorted(["content_hash", "expected_value", "match_set"])
            );
            assert_eq!(
                sorted(tag_constants(&schema_of::<PlanCondition>(), "condition")),
                sorted([
                    "content_hash",
                    "link_resolution",
                    "address_resolution",
                    "match_set"
                ])
            );
            let conditions = schema_of::<PlanCondition>();
            let address = branch(&conditions, "condition", "address_resolution");
            assert_eq!(
                required_names(address),
                ["condition", "link", "after"].into_iter().collect()
            );
            assert_eq!(
                property_names(address),
                ["condition", "link", "after"].into_iter().collect()
            );
            assert!(refuses_unknown_keys(address), "{address} admits any key");
            let entry = branch(&conditions, "condition", "link_resolution");
            assert_eq!(
                required_names(entry),
                ["condition", "link", "before", "after"]
                    .into_iter()
                    .collect()
            );
            assert!(refuses_unknown_keys(entry), "{entry} admits any key");
            let key = definition(&conditions, "LinkKey");
            assert_eq!(
                property_names(key),
                ["holder", "syntax", "address"].into_iter().collect()
            );
            assert!(refuses_unknown_keys(key), "{key} admits any key");
            let resolves = definition(&conditions, "Resolves");
            assert_eq!(
                sorted(tag_constants(resolves, "resolves")),
                sorted(["one", "none", "several"])
            );
            for resolution in ["one", "none", "several"] {
                assert!(refuses_unknown_keys(branch(
                    resolves, "resolves", resolution
                )));
            }
            for schema in [schema_of::<AuthorCondition>(), schema_of::<PlanCondition>()] {
                let branch = branch(&schema, "condition", "content_hash");
                assert!(refuses_unknown_keys(branch), "{branch} admits any key");
                assert_eq!(
                    branch["properties"]["hash"]["$ref"].as_str(),
                    Some("#/$defs/ContentHash")
                );
            }
            let states = schema_of::<FileState>();
            assert_eq!(
                sorted(tag_constants(&states, "state")),
                sorted(["absent", "present"])
            );
            for state in ["absent", "present"] {
                assert!(refuses_unknown_keys(branch(&states, "state", state)));
            }
            // Whether a present file's bytes decode as a document is advertised and
            // optional, since its absence reads as the bytes decoding.
            let present = branch(&states, "state", "present");
            assert_eq!(
                property_names(present),
                ["state", "hash", "quarantined"].into_iter().collect()
            );
            assert_eq!(
                required_names(present),
                ["state", "hash"].into_iter().collect()
            );
            assert_eq!(
                present["properties"]["quarantined"]["type"].as_str(),
                Some("boolean")
            );
        }
        // a_plan_document_advertises_both_plans_under_its_plan_tag
        {
            let schema = schema_of::<PlanDocument>();
            let plans: Vec<&Value> = branches(&schema)
                .iter()
                .map(|branch| {
                    let name = branch["$ref"]
                        .as_str()
                        .and_then(|reference| reference.strip_prefix("#/$defs/"))
                        .unwrap_or_else(|| panic!("a document branch is not a plan: {branch}"));
                    definition(&schema, name)
                })
                .collect();
            assert_eq!(
                sorted(plans.iter().map(|plan| {
                    tag_constant(plan, "plan")
                        .unwrap_or_else(|| panic!("a plan advertises no `plan` tag: {plan}"))
                })),
                sorted(["operations", "resolved"])
            );
            let plan = |tag: &str| {
                *plans
                    .iter()
                    .find(|plan| tag_constant(plan, "plan") == Some(tag))
                    .expect("the plan under the tag")
            };
            for (plan_type, tag) in [
                (schema_of::<AuthoredPlan>(), "operations"),
                (schema_of::<ResolvedPlan>(), "resolved"),
            ] {
                assert_eq!(
                    tag_constant(&plan_type, "plan"),
                    Some(tag),
                    "a plan written alone does not advertise the tag its document does"
                );
            }
            let operations = plan("operations");
            assert_eq!(
                property_names(operations),
                ["plan", "vault", "operations", "force", "footnote"]
                    .into_iter()
                    .collect()
            );
            let resolved = plan("resolved");
            assert_eq!(
                property_names(resolved),
                [
                    "plan",
                    "vault",
                    "root",
                    "operations",
                    "transitions",
                    "conditions",
                    "provenance",
                    "force",
                    "footnote",
                ]
                .into_iter()
                .collect()
            );
            for branch in [operations, resolved] {
                assert!(refuses_unknown_keys(branch), "{branch} admits any key");
                // The address is inline and closed, not a reference to the open one.
                assert!(
                    branches(&branch["properties"]["vault"])
                        .iter()
                        .all(refuses_unknown_keys),
                    "{branch} admits any key under its vault"
                );
            }
            assert_eq!(
                resolved["properties"]["root"]["$ref"].as_str(),
                Some("#/$defs/RootIdentity")
            );
        }
        // an_apply_request_advertises_a_required_mode_and_a_plan
        {
            let schema = schema_of::<ApplyParams>();
            assert_eq!(
                property_names(&schema),
                ["mode", "plan", "answer", "approve"].into_iter().collect()
            );
            assert_eq!(
                required_names(&schema),
                ["mode", "plan"].into_iter().collect()
            );
            assert_eq!(
                schema["properties"]["plan"]["$ref"].as_str(),
                Some("#/$defs/PlanDocument")
            );
            assert_eq!(
                sorted(
                    branches(&schema_of::<ApplyMode>())
                        .iter()
                        .map(|branch| string_constant(branch).expect("a bare string"))
                ),
                sorted(["preview", "apply"])
            );
        }
        // an_expected_value_advertises_its_state_tag
        {
            let schema = schema_of::<ExpectedField>();
            assert_eq!(
                sorted(tag_constants(&schema, "state")),
                sorted(["absent", "present"])
            );
            assert_eq!(
                property_names(branch(&schema, "state", "absent")),
                ["state"].into_iter().collect()
            );
            let present = branch(&schema, "state", "present");
            assert_eq!(
                required_names(present),
                ["state", "value"].into_iter().collect()
            );
            assert_eq!(
                present["properties"]["value"]["$ref"].as_str(),
                Some("#/$defs/AuthoredValue")
            );
            for state in ["absent", "present"] {
                assert!(refuses_unknown_keys(branch(&schema, "state", state)));
            }
            let condition = branch(
                &schema_of::<AuthorCondition>(),
                "condition",
                "expected_value",
            )
            .clone();
            assert_eq!(
                required_names(&condition),
                ["condition", "path", "field", "expect"]
                    .into_iter()
                    .collect()
            );
            assert!(
                refuses_unknown_keys(&condition),
                "{condition} admits any key"
            );
        }
        // a_forced_violation_advertises_the_shape_a_refusal_carries
        {
            let violation = schema_of::<SchemaViolation>();
            let fields: BTreeSet<&str> = ["path", "kind", "target", "message", "value", "rule_set"]
                .into_iter()
                .collect();
            assert_eq!(property_names(&violation), fields);
            let checks = schema_of::<RefusedCheck>();
            let check = branch(&checks, "check", "schema_violation");
            let mut with_tag = fields.clone();
            with_tag.insert("check");
            assert_eq!(property_names(check), with_tag, "{check}");
            assert_eq!(
                required_names(check),
                ["check", "path", "kind", "message"].into_iter().collect()
            );
            assert_eq!(
                schema_of::<Forecast>()["properties"]["forced"]["items"]["$ref"].as_str(),
                Some("#/$defs/SchemaViolation")
            );
            assert_eq!(
                branch(&schema_of::<ApplyReport>(), "outcome", "applied")["properties"]["forced"]["items"]
                    ["$ref"]
                    .as_str(),
                Some("#/$defs/SchemaViolation")
            );
            assert_eq!(
                violation["properties"]["value"]["anyOf"][0]["$ref"].as_str(),
                Some("#/$defs/ValueHead"),
                "{violation}"
            );
            let details = schema_of::<ErrorDetail>();
            for answer in [
                schema_of::<Forecast>(),
                branch(&schema_of::<ApplyReport>(), "outcome", "applied").clone(),
                branch(&details, "code", "vault/plan-refused").clone(),
                branch(&details, "code", "vault/plan-interrupted").clone(),
            ] {
                assert_eq!(
                    answer["properties"]["rule_sets"]["items"]["$ref"].as_str(),
                    Some("#/$defs/RuleSet"),
                    "{answer}"
                );
            }
        }
        // every_write_request_advertises_what_it_carries_and_admits_no_other
        {
            for (schema, fields, required) in [
                (
                    schema_of::<SetParams>(),
                    vec![
                        "vault",
                        "mode",
                        "path",
                        "where",
                        "changes",
                        "conditions",
                        "force",
                    ],
                    vec!["vault", "mode", "changes"],
                ),
                (
                    schema_of::<EditParams>(),
                    vec!["vault", "mode", "path", "edits", "conditions", "force"],
                    vec!["vault", "mode", "path", "edits"],
                ),
                (
                    schema_of::<NewParams>(),
                    vec![
                        "vault",
                        "mode",
                        "path",
                        "content",
                        "as",
                        "variables",
                        "fields",
                        "body",
                        "conditions",
                        "force",
                    ],
                    vec!["vault", "mode"],
                ),
                (
                    schema_of::<MoveParams>(),
                    vec!["vault", "mode", "from", "to", "conditions", "force"],
                    vec!["vault", "mode", "from", "to"],
                ),
                (
                    schema_of::<DeleteParams>(),
                    vec![
                        "vault",
                        "mode",
                        "path",
                        "rewrite_to",
                        "allow_broken_links",
                        "conditions",
                        "force",
                    ],
                    vec!["vault", "mode", "path"],
                ),
                (
                    schema_of::<RewriteWikilinkParams>(),
                    vec!["vault", "mode", "old", "new", "conditions", "force"],
                    vec!["vault", "mode", "old", "new"],
                ),
                (
                    schema_of::<RepairParams>(),
                    vec![
                        "vault",
                        "mode",
                        "predicates",
                        "kinds",
                        "fields",
                        "targets",
                        "severity",
                        "rule",
                        "limit",
                        "after",
                        "threshold",
                    ],
                    vec!["vault", "mode"],
                ),
            ] {
                let mut fields: BTreeSet<&str> = fields.into_iter().collect();
                fields.extend(["answer", "approve"]);
                assert_eq!(property_names(&schema), fields);
                for (field, held) in [("answer", "AnswerForm"), ("approve", "Approval")] {
                    assert_eq!(
                        schema["properties"][field]["$ref"].as_str(),
                        Some(format!("#/$defs/{held}").as_str()),
                        "{schema}"
                    );
                }
                assert_eq!(required_names(&schema), required.into_iter().collect());
                assert!(refuses_unknown_keys(&schema), "{schema} admits any key");
                assert_eq!(
                    schema["properties"]["mode"]["$ref"].as_str(),
                    Some("#/$defs/ApplyMode")
                );
            }
            // A move's two ends admit what its reader refuses: a document moved to a
            // name that is not a document's, and a folder to one that is. Which
            // grammar reads `to` is decided by `from`'s last segment, a rule the
            // schema states in words rather than as a pattern on each end, so the
            // over-admission is pinned here and changes only on purpose.
            let move_schema = schema_of::<MoveParams>();
            for end in ["from", "to"] {
                let schema = &move_schema["properties"][end];
                assert_eq!(schema["type"].as_str(), Some("string"));
                assert_eq!(schema["minLength"].as_u64(), Some(1));
                assert!(
                    schema.get("pattern").is_none(),
                    "a move's `{end}` advertises a pattern: {schema}"
                );
                assert!(
                    schema["description"]
                        .as_str()
                        .is_some_and(|text| text.contains("document extension")),
                    "a move's `{end}` does not state in words what decides its grammar: {schema}"
                );
            }
            assert!(
                move_schema.get("if").is_none() && move_schema.get("oneOf").is_none(),
                "a move's schema now relates its two ends; unpin the over-admission: {move_schema}"
            );
            let delete = schema_of::<DeleteParams>();
            assert_names_a_whole_document(
                &delete["properties"]["rewrite_to"],
                "a delete's `rewrite_to`",
            );
            assert_eq!(
                delete["not"],
                rewrite_to_beside_broken_links(),
                "a delete admits `rewrite_to` beside `allow_broken_links: true`"
            );
            let rewrite = schema_of::<RewriteWikilinkParams>();
            for end in ["old", "new"] {
                assert_names_a_whole_document(
                    &rewrite["properties"][end],
                    &format!("a wikilink rewrite's `{end}`"),
                );
            }
            let set = schema_of::<SetParams>();
            assert_eq!(
                set["oneOf"],
                serde_json::json!([{"required": ["path"]}, {"required": ["where"]}])
            );
            assert_eq!(set["properties"]["changes"]["minItems"].as_u64(), Some(1));
            assert_eq!(
                schema_of::<EditParams>()["properties"]["edits"]["minItems"].as_u64(),
                Some(1)
            );
            let target = schema_of::<WriteTarget>();
            assert_eq!(
                property_names(&target),
                ["path", "where"].into_iter().collect()
            );
            assert_eq!(target["properties"]["where"]["minItems"].as_u64(), Some(1));
            assert_eq!(set["properties"]["where"]["minItems"].as_u64(), Some(1));
            assert!(refuses_unknown_keys(&target), "{target} admits any key");
        }
        // a_change_and_an_edit_advertise_their_tags
        {
            let changes = schema_of::<FieldChange>();
            assert_eq!(
                sorted(tag_constants(&changes, "change")),
                sorted(["set", "remove", "push", "pop"])
            );
            let edits = schema_of::<DocumentEdit>();
            assert_eq!(
                sorted(tag_constants(&edits, "edit")),
                sorted([
                    "str_replace",
                    "replace_section",
                    "append_to_section",
                    "delete_section",
                    "insert_before_heading",
                    "insert_after_heading",
                    "replace_body",
                ])
            );
            for branch in branches(&changes).iter().chain(branches(&edits)) {
                assert!(refuses_unknown_keys(branch), "{branch} admits any key");
            }
            assert_eq!(
                branch(&changes, "change", "set")["properties"]["value"]["$ref"].as_str(),
                Some("#/$defs/AuthoredValue")
            );
        }
        // a_provenance_advertises_the_heads_it_embeds_as_closed
        {
            let closed = |schema: &Value, what: &str| {
                assert!(
                    refuses_unknown_keys(schema),
                    "{what} admits any key: {schema}"
                );
            };
            let skipped = schema_of::<SkippedFinding>();
            let value = &skipped["properties"]["value"]["anyOf"][0];
            closed(value, "a skipped finding's value head");
            assert_eq!(
                property_names(value),
                ["text", "byte_length", "hash"].into_iter().collect()
            );
            let cited = schema_of::<CitedFinding>();
            closed(
                &cited["properties"]["value"]["anyOf"][0],
                "a cited value head",
            );
            closed(
                &schema_of::<RequiredField>()["properties"]["default"]["anyOf"][0],
                "a required field's default",
            );
            closed(
                &schema_of::<ValueCandidate>()["properties"]["value"],
                "a value candidate's value head",
            );
            let documents = schema_of::<SkippedCandidates>();
            let head = &branch(&documents, "of", "documents")["properties"]["head"];
            closed(head, "a skipped finding's document head");
            assert_eq!(
                head["properties"]["candidates"]["maxItems"].as_u64(),
                Some(CANDIDATE_HEAD as u64)
            );
            let candidate = &head["properties"]["candidates"]["items"];
            closed(candidate, "a skipped finding's candidate");
            assert_eq!(
                property_names(candidate),
                ["path", "suffix"].into_iter().collect()
            );

            // The answer types themselves are unchanged, and a finding row refers to
            // them rather than closing them.
            let row = schema_of::<FindingRow>();
            assert_eq!(
                row["properties"]["head"]["$ref"].as_str(),
                Some("#/$defs/CandidateHead")
            );
            for open in [
                schema_of::<ValueHead>(),
                schema_of::<CandidateHead>(),
                schema_of::<Candidate>(),
            ] {
                assert!(!refuses_unknown_keys(&open), "{open} is closed");
            }
        }
        // a_plan_advertises_its_vault_address_as_closed
        {
            for (what, schema) in [
                ("an operations plan", schema_of::<AuthoredPlan>()),
                ("a resolved plan", schema_of::<ResolvedPlan>()),
            ] {
                let vault = &schema["properties"]["vault"];
                let registration = &branch(vault, "by", "resolved")["properties"]["registration"];
                assert!(refuses_unknown_keys(registration), "{what}: {registration}");
                assert_eq!(
                    property_names(registration),
                    property_names(&schema_of::<Registration>())
                );
                let branches = branches(vault);
                assert!(!branches.is_empty(), "{what}: {vault}");
                for branch in branches {
                    assert!(
                        refuses_unknown_keys(branch),
                        "{what} admits any key: {vault}"
                    );
                }
            }
            for branch in branches(&schema_of::<VaultAddress>()) {
                assert!(!refuses_unknown_keys(branch), "{branch} is closed");
            }
        }
        // the_repair_advisories_advertise_the_shapes_they_are_read_through
        {
            let provenance = schema_of::<Provenance>();
            assert!(
                !required_names(&provenance).contains("advisories"),
                "a continuation batch carries none"
            );
            assert!(
                provenance["properties"]["advisories"]
                    .to_string()
                    .contains("RepairAdvisories"),
                "{provenance}"
            );

            let state = schema_of::<RepairAdvisories>();
            let members: BTreeSet<&str> = branches(&state)
                .iter()
                .flat_map(|branch| property_names(branch))
                .collect();
            assert_eq!(members, ["omitted", "computed"].into_iter().collect());
            for branch in branches(&state) {
                assert!(refuses_unknown_keys(branch), "{branch} admits any key");
            }

            let computed = schema_of::<ComputedAdvisories>();
            assert_eq!(
                property_names(&computed),
                ["items", "total"].into_iter().collect()
            );
            assert_eq!(
                required_names(&computed),
                ["items", "total"].into_iter().collect()
            );
            assert!(refuses_unknown_keys(&computed), "{computed} admits any key");

            let advisory = schema_of::<RepairAdvisory>();
            assert_eq!(
                sorted(tag_constants(&advisory, "kind")),
                sorted([
                    "mixed_types",
                    "mixed_shapes",
                    "undeclared_uniform",
                    "near_duplicate_fields",
                    "schema_hygiene"
                ])
            );
            for branch in branches(&advisory) {
                assert!(refuses_unknown_keys(branch), "{branch} admits any key");
            }
            let yamls: Vec<&str> = branches(&advisory)
                .iter()
                .filter(|branch| property_names(branch).contains("yaml"))
                .filter_map(|branch| tag_constant(branch, "kind"))
                .collect();
            assert_eq!(
                sorted(yamls),
                sorted(["undeclared_uniform", "near_duplicate_fields"])
            );
            assert!(
                branches(&advisory)
                    .iter()
                    .all(|branch| !property_names(branch).contains("operation")),
                "an advisory names no operation"
            );

            let sample = schema_of::<DocumentPathHead>();
            assert_eq!(
                property_names(&sample),
                ["paths", "total"].into_iter().collect()
            );
            assert!(refuses_unknown_keys(&sample), "{sample} admits any key");
            assert_eq!(
                sample["properties"]["paths"]["maxItems"].as_u64(),
                Some(CANDIDATE_HEAD as u64)
            );

            let hygiene = schema_of::<SchemaHygiene>();
            assert_eq!(
                sorted(tag_constants(&hygiene, "case")),
                sorted([
                    "rule_matches_nothing",
                    "unused_one_of_value",
                    "empty_combination"
                ])
            );
            let conflict = schema_of::<HygieneConflict>();
            assert_eq!(
                sorted(tag_constants(&conflict, "of")),
                sorted([
                    "required_and_forbidden",
                    "empty_one_of",
                    "disjoint_placement"
                ])
            );
            for branch in branches(&conflict) {
                assert!(refuses_unknown_keys(branch), "{branch} admits any key");
            }
            for (conflicting, fields) in [
                ("required_and_forbidden", vec!["of", "field"]),
                ("empty_one_of", vec!["of", "field"]),
                ("disjoint_placement", vec!["of"]),
            ] {
                let case = branch(&conflict, "of", conflicting);
                assert_eq!(property_names(case), fields.into_iter().collect());
                assert_eq!(required_names(case), property_names(case));
            }
            assert_eq!(
                schema_of::<ShapeUse>()["properties"]["shape"]["$ref"].as_str(),
                Some("#/$defs/ContainerKind"),
                "a shape is the container the store records"
            );
            assert!(refuses_unknown_keys(&schema_of::<ShapeUse>()));
            let combination = branch(&hygiene, "case", "empty_combination");
            assert_eq!(combination["properties"]["rules"]["minItems"], 2);
            assert_eq!(combination["properties"]["rules"]["maxItems"], 2);
        }
        // a_rewrite_anchor_appears_in_the_plan_schema
        {
            let schema = schema_of::<AuthoredPlan>();
            let operation = definition(&schema, "Operation");
            let fields = &branch(operation, "kind", "rewrite_anchor")["properties"]["fields"];
            let names = ["path", "syntax", "address", "from", "to"]
                .into_iter()
                .collect();
            assert_eq!(property_names(fields), names);
            assert_eq!(required_names(fields), names);
            assert!(refuses_unknown_keys(fields));
            for name in ["from", "to"] {
                assert_eq!(fields["properties"][name]["minLength"], 1);
            }
        }
        // a_rewrite_tag_appears_in_the_plan_schema
        {
            let schema = schema_of::<AuthoredPlan>();
            let operation = definition(&schema, "Operation");
            let fields = &branch(operation, "kind", "rewrite_tag")["properties"]["fields"];
            let names = ["path", "from", "to"].into_iter().collect();
            assert_eq!(property_names(fields), names);
            assert_eq!(required_names(fields), names);
            assert!(refuses_unknown_keys(fields));
            for name in ["from", "to"] {
                assert_eq!(fields["properties"][name]["minLength"], 1);
            }
        }
    }

    /// NewParams admits exactly its three forms, admits no null, and VaultReplace forbids clearing a root.
    #[test]
    fn new_request_schema_admits_exactly_its_three_forms_and_no_null() {
        // a_creation_by_rule_and_a_new_admit_no_null
        {
            let new = schema_of::<NewParams>();
            let operation = schema_of::<Operation>();
            let by_rule = &branch(&operation, "kind", "create_by_rule")["properties"]["fields"];
            for (what, schema) in [("a new request", &new), ("a create_by_rule", by_rule)] {
                let properties = schema["properties"]
                    .as_object()
                    .unwrap_or_else(|| panic!("{what} describes no properties: {schema}"));
                for (key, property) in properties {
                    assert!(
                        !admits_null(property) && property.get("default") != Some(&Value::Null),
                        "{what} advertises `null` for `{key}`: {property}"
                    );
                }
            }
            let rule = &new["properties"]["as"];
            assert_eq!(rule["type"].as_str(), Some("string"), "{rule}");
            assert_eq!(rule["minLength"].as_u64(), Some(1), "{rule}");
            let rule = &by_rule["properties"]["rule"];
            assert_eq!(rule["type"].as_str(), Some("string"), "{rule}");
            assert_eq!(rule["minLength"].as_u64(), Some(1), "{rule}");
        }
        // a_new_request_schema_admits_exactly_its_three_forms
        {
            let schema = schema_of::<NewParams>();
            // The reader and the schema must agree on every request here.
            let admitted = |keys: &[&str]| {
                let mut present: BTreeSet<&str> = keys.iter().copied().collect();
                present.extend(["vault", "mode"]);
                let mut request = serde_json::json!({"vault": {"by": "name", "name": "notes"}, "mode": "preview"});
                for key in keys {
                    request[*key] = match *key {
                        "variables" | "fields" => serde_json::json!({}),
                        "path" => serde_json::json!("a.md"),
                        _ => serde_json::json!("text"),
                    };
                }
                let read = serde_json::from_value::<NewParams>(request).is_ok();
                let schema_admits = admits_keys(&schema, &present);
                assert_eq!(
                    read, schema_admits,
                    "the reader and the schema disagree on {keys:?}"
                );
                schema_admits
            };
            for keys in [
                vec!["path", "content"],
                vec!["as"],
                vec!["as", "variables"],
                vec!["as", "variables", "fields", "body"],
                vec![],
                vec!["fields"],
                vec!["body"],
                vec!["fields", "body"],
            ] {
                assert!(admitted(&keys), "the schema refuses the form {keys:?}");
            }
            for keys in [
                vec!["path"],
                vec!["content"],
                vec!["path", "as"],
                vec!["path", "as", "content"],
                vec!["as", "content"],
                vec!["variables"],
                vec!["path", "content", "body"],
                vec!["path", "content", "fields"],
                vec!["path", "content", "variables"],
            ] {
                assert!(!admitted(&keys), "the schema admits the mix {keys:?}");
            }
            assert_eq!(
                required_names(&schema),
                ["vault", "mode"].into_iter().collect()
            );
        }
        // a_change_advertises_its_change_tag_and_a_root_that_cannot_be_cleared
        {
            assert_eq!(
                sorted(tag_constants(
                    &schema_of::<VaultChange<SchemaSource>>(),
                    "change"
                )),
                sorted(["keep", "set", "clear"])
            );
            assert_eq!(
                sorted(tag_constants(
                    &schema_of::<VaultReplace<VaultRoot>>(),
                    "change"
                )),
                sorted(["keep", "set"])
            );
        }
    }

    /// Content<T> and CollectionPage schemas distinguish known values from unknown reasons.
    #[test]
    fn content_and_collection_page_schemas_distinguish_known_and_unknown() {
        // content_schema_distinguishes_known_values_and_unknown_reasons
        {
            use norn_wire::{Content, UnknownReason};

            let schema = schema_of::<Content<BodyText>>();
            assert_eq!(
                sorted(tag_constants(&schema, "state")),
                ["known", "unknown"]
            );
            let known = branches(&schema)
                .iter()
                .find(|branch| tag_constant(branch, "state") == Some("known"))
                .expect("known branch");
            let unknown = branches(&schema)
                .iter()
                .find(|branch| tag_constant(branch, "state") == Some("unknown"))
                .expect("unknown branch");
            assert_eq!(known["properties"]["value"]["$ref"], "#/$defs/BodyText");
            assert_eq!(
                unknown["properties"]["reason"]["$ref"],
                "#/$defs/UnknownReason"
            );
            assert!(
                unknown["required"]
                    .as_array()
                    .expect("required keys")
                    .contains(&Value::from("reason"))
            );
            assert_eq!(
                branches(&schema_of::<UnknownReason>())
                    .iter()
                    .map(|branch| string_constant(branch).expect("a reason"))
                    .collect::<Vec<_>>(),
                ["loading", "unreadable"]
            );

            let document = schema_of::<DocumentRow>();
            for column in [
                "fields", "body", "links", "headings", "blocks", "tags", "findings",
            ] {
                let choices = document["properties"][column]["anyOf"]
                    .as_array()
                    .expect("optional content");
                let reference = choices
                    .iter()
                    .find_map(|choice| choice["$ref"].as_str())
                    .expect("typed content carrier");
                let definition = &document["$defs"][reference
                    .strip_prefix("#/$defs/")
                    .expect("local definition")];
                assert_eq!(
                    sorted(tag_constants(definition, "state")),
                    ["known", "unknown"],
                    "{column}"
                );
            }
            assert!(
                document["properties"]["findings"]
                    .to_string()
                    .contains("Content")
            );
            let get = schema_of::<GetReport>();
            for (shape, metadata) in [("section", "heading"), ("block", "block")] {
                let branch = branches(&get)
                    .iter()
                    .find(|branch| tag_constant(branch, "shape") == Some(shape))
                    .expect("anchored get branch");
                for column in [metadata, "body"] {
                    let reference = branch["properties"][column]["$ref"]
                        .as_str()
                        .expect("typed content");
                    let definition = &get["$defs"][reference
                        .strip_prefix("#/$defs/")
                        .expect("local definition")];
                    assert_eq!(
                        sorted(tag_constants(definition, "state")),
                        ["known", "unknown"]
                    );
                }
            }
        }
        // collection_content_pages_advertise_unknown_content
        {
            let schema = schema_of::<CollectionPage>();
            for selector in ["links", "headings", "blocks", "tags", "findings"] {
                let page = &branch(&schema, "of", selector)["properties"]["page"];
                let reference = page["$ref"].as_str().expect("a typed content carrier");
                let content = definition(&schema, reference.strip_prefix("#/$defs/").unwrap());
                assert_eq!(
                    sorted(tag_constants(content, "state")),
                    ["known", "unknown"],
                    "{selector}"
                );
                let known = branch(content, "state", "known");
                let value = known["properties"]["value"]["$ref"]
                    .as_str()
                    .expect("a typed page");
                assert!(
                    property_names(definition(&schema, value.strip_prefix("#/$defs/").unwrap()))
                        .contains("rows")
                );
            }
        }
    }
}

mod round_trip {
    use norn_wire::{
        Addressing, AdvisoriesOmitted, Advisory, AdvisoryValueType, AllowedTypes, AmbiguousEnd,
        Anchor, AnswerAdvisory, AnswerReading, AnswerShape, AppliedTarget, ApplyMode, ApplyParams,
        ApplyReport, Approval, ApprovedTime, Attention, AuthorCondition, AuthorMatch, AuthoredPlan,
        AuthoredValue, BlockRow, BodyText, BuildStep, CANDIDATE_HEAD, Candidate, CandidateHead,
        ChangesetOutcome, CheckFinding, CheckLevel, Citation, CitedFinding, Collection,
        CollectionPage, CollectionSelector, Column, ComparedBy, ComputedAdvisories, Confidence,
        ConflictingDefault, ContainerKind, ContentHash, ControlFile, ControlFileFailure,
        CountParams, Cursor, CursorKey, CursorOrderChanged, DefaultCandidate, DeleteParams,
        DescribeParams, Direction, Directory, DoctorRegistryParams, DoctorRegistryReport,
        DocumentEdit, DocumentPath, DocumentPathHead, DocumentRow, Drift, EditParams,
        ElsewhereNamesDocuments, EmbeddingCoverage, EngineHealth, EngineSection, EngineStatus,
        ErrorDetail, ErrorEnvelope, ExpectedField, Facet, FacetKind, FieldChange, FieldEquals,
        FieldShape, FieldType, FieldValue, FilePath, FileState, FilledDocument, FilledDocuments,
        FindParams, FindReport, FindingKind, FindingRow, FindingScope, FindingSelector,
        Fingerprints, FolderPath, Forecast, FreshPlanning, Freshness, GetParams, GetReport,
        GroupEntry, GroupKey, HeadingRow, Hint, Hit, HygieneConflict, IllegalContentHash,
        IllegalOperationId, IllegalRuleSet, IllegalValueHead, InitParams, InitReport,
        InterruptionCause, KindTally, LadderDeclaration, LinkAddress, LinkAdvisory, LinkFamily,
        LinkHealth, LinkKey, LinkRewrite, LinkRow, ListParams, ListReport, MaintainerIdentity,
        MalformedLadder, MigrateParams, MigrateReport, MigrationRefusal, ModelIdentity, MoveParams,
        MoveSubject, Moved, NameSet, NewParams, NewSubject, NoProblems, NoRetrievalRung,
        NonFiniteScore, NotReady, Operation, OperationId, OperationKind, Page, PagedRows,
        PathProblem, PathRuleKind, PendingTransition, PlanCondition, PlanDocument, PlanFault,
        PlanMatch, PlannedWork, PollBackend, Predicate, Provenance, Published, ROOT_FOLDER,
        ReadFailure, ReasonCode, RefusedCheck, RegisterParams, RegisterReport, Registration,
        RegistryProblem, RegistrySanity, ReloadFailure, ReloadOutcome, ReloadParams, ReloadReport,
        ReloadStage, RepairAdvisories, RepairAdvisory, RepairParams, RequestBound, RequestPart,
        RequestScope, RequiredField, RequiredFieldHead, ResolutionTarget, ResolveParams,
        ResolveReport, ResolvedPlan, Resolves, Review, ReviewSources, RewriteWikilinkParams,
        RollUp, RootIdentity, RuleAllowedPaths, RuleClosedSet, RuleExclude, RuleForbiddenFix,
        RuleMatch, RuleSet, Rung, RungReport, RungSelection, RungSet, RungSkipReason,
        SchemaHygiene, SchemaRule, SchemaSource, SchemaViolation, Score, SearchParams,
        SearchReport, SetParams, Severity, ShapeUse, SidecarRevision, SkipReason,
        SkippedCandidates, SkippedFinding, Snapshot, Sort, SortKey, Span, SpellingUse,
        StatusParams, StatusReport, TagRow, TagSource, TagStance, Tally, TargetResult,
        TotalBelowHead, Transition, TransitionDirection, TransitionWithheld, TrustState, TypeUse,
        UnknownPollBackend, UnregisterParams, UnregisterReport, UnresolvedOperation,
        UnresolvedReason, Unsatisfied, UntrustedReason, VALUE_HEAD_BYTES, ValidateParams,
        ValidateReport, ValueCandidate, ValueCandidateHead, ValueHead, ValueMap, Variables,
        VaultAddress, VaultAnswer, VaultChange, VaultName, VaultReplace, VaultRoot, VaultSetParams,
        VaultSetReport, VaultStatus, VaultTransition, Verb, WarmingPhase, WatcherLossCause,
        WriteTarget, WrongTargetType, is_refused_character, is_refused_segment, leaf_stem,
    };
    use serde::de::value::{Error as ValueError, F64Deserializer};
    use serde::de::{DeserializeOwned, IntoDeserializer};
    use serde::{Deserialize, Serialize};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt::Debug;

    /// Every cause a lost watcher carries.
    fn watcher_loss_causes() -> Vec<WatcherLossCause> {
        vec![
            WatcherLossCause::Backend,
            WatcherLossCause::CoverageLost,
            WatcherLossCause::SynchronizationExpired,
        ]
    }

    /// Every reason the vocabulary carries.
    fn untrusted_reasons() -> Vec<UntrustedReason> {
        let mut reasons = vec![UntrustedReason::WatcherOverflow];
        reasons.extend(
            watcher_loss_causes()
                .into_iter()
                .map(|cause| UntrustedReason::watcher_lost(cause, "the watch ended")),
        );
        reasons.push(UntrustedReason::environmental_refusal("the disk is full"));
        reasons.push(UntrustedReason::store_damaged_rebuilding(
            "the database disk image is malformed",
        ));
        reasons.push(UntrustedReason::store_damaged_awaiting_demand(
            "the database disk image is malformed",
        ));
        reasons.push(UntrustedReason::schema_unreadable(
            "the vault schema is at version 9 and this build reads 1",
        ));
        reasons.push(UntrustedReason::control_file_refused(
            ControlFileFailure::new(
                ControlFile::Config,
                ReloadStage::Parse,
                "the vault config is invalid: expected `]`",
            ),
        ));
        reasons.push(UntrustedReason::leg_unwound("the heal panicked"));
        reasons
    }

    /// Every kind a finding is filed under.
    fn finding_kinds() -> Vec<FindingKind> {
        FindingKind::ALL.to_vec()
    }

    /// Every scope a kind's findings may stand in.
    fn finding_scopes() -> Vec<FindingScope> {
        vec![FindingScope::Place, FindingScope::Document]
    }

    /// Every severity a finding carries.
    fn severities() -> Vec<Severity> {
        Severity::ALL.to_vec()
    }

    /// Every phase an entry warms in.
    fn warming_phases() -> Vec<WarmingPhase> {
        vec![
            WarmingPhase::InstallingCoverage,
            WarmingPhase::Healing,
            WarmingPhase::ReleasingCoverage,
        ]
    }

    /// Every trust state, with one entry per phase behind `Warming` and one per
    /// reason behind `Untrusted`.
    fn trust_states() -> Vec<TrustState> {
        let mut states = vec![TrustState::Unattached, TrustState::Ready];
        states.extend(warming_phases().into_iter().flat_map(|phase| {
            [
                TrustState::warming(phase, 1, None, 0, None),
                TrustState::warming(phase, 1, None, 0, Some(0)),
                TrustState::warming(phase, 2, None, 12, Some(400)),
                TrustState::warming(phase, 3, Some(BuildStep::FullText), 12, Some(400)),
            ]
        }));
        states.extend(untrusted_reasons().into_iter().map(TrustState::untrusted));
        states
    }

    /// Every code the list holds.
    fn reason_codes() -> Vec<ReasonCode> {
        vec![
            ReasonCode::HostDuplicateRoot,
            ReasonCode::HostSharedSchema,
            ReasonCode::HostEntryUntrusted,
            ReasonCode::HostMaintainerContended,
            ReasonCode::HostUnknownVault,
            ReasonCode::HostRegistrationChanged,
            ReasonCode::HostAlreadyServed,
            ReasonCode::HostEntryHeld,
            ReasonCode::HostEntryNotReady,
            ReasonCode::HostReaderUnavailable,
            ReasonCode::HostRegistryUnwritable,
            ReasonCode::HostReadFailed,
            ReasonCode::HostApplyNotRun,
            ReasonCode::HostApplyOutcomeUnknown,
            ReasonCode::VaultAmbiguousRoot,
            ReasonCode::VaultRootUnavailable,
            ReasonCode::VaultAmbiguousTarget,
            ReasonCode::VaultUnknownTarget,
            ReasonCode::VaultUnknownRule,
            ReasonCode::VaultUnknownField,
            ReasonCode::VaultReloadBusy,
            ReasonCode::VaultReloadFailed,
            ReasonCode::VaultCursorOrderChanged,
            ReasonCode::VaultUnreadableBound,
            ReasonCode::VaultPlanRefused,
            ReasonCode::VaultApprovalRefused,
            ReasonCode::VaultRootChanged,
            ReasonCode::VaultPlanInterrupted,
            ReasonCode::VaultWriteFailed,
            ReasonCode::VaultMigrationRefused,
            ReasonCode::RequestOutOfBound,
            ReasonCode::RequestPartNotTaken,
            ReasonCode::RequestCursorNotTaken,
            ReasonCode::RequestUnreadableTarget,
            ReasonCode::RequestPlanInvalid,
            ReasonCode::RequestUnsatisfied,
            ReasonCode::EngineNotEnabled,
            ReasonCode::EngineUnavailable,
            ReasonCode::EngineFailed,
            ReasonCode::ServeBadRequest,
            ReasonCode::ServeUnauthorized,
            ReasonCode::ServeHelloRefused,
            ReasonCode::ServeRequestTooLarge,
            ReasonCode::ServeTokenFileUnreadable,
            ReasonCode::ServeUnknownVerb,
            ReasonCode::ServeBusy,
            ReasonCode::ServeDraining,
            ReasonCode::ServeOutcomeUnknown,
            ReasonCode::ServeDrainRefused,
            ReasonCode::TokenLabelTaken,
            ReasonCode::TokenUnknownLabel,
            ReasonCode::TokenLastToken,
            ReasonCode::TokenFileUnwritable,
            ReasonCode::HostTransitionLedgerRefused,
            ReasonCode::HostAuditUnavailable,
            ReasonCode::VaultTransitionWithheld,
            ReasonCode::HostTransitionUnapproved,
            ReasonCode::ServeReportStale,
            ReasonCode::ServeHostUnprepared,
            ReasonCode::VaultRebuildRefused,
            ReasonCode::VaultAuditRecoveryRefused,
            ReasonCode::HostAuditPurgeRefused,
            ReasonCode::HostAuditReadRefused,
            ReasonCode::VaultSourceRefused,
        ]
    }

    /// Every state an entry that holds nothing yet publishes.
    fn not_ready_states() -> Vec<NotReady> {
        let mut states = vec![NotReady::unattached()];
        states.extend(
            warming_phases()
                .into_iter()
                .map(|phase| NotReady::warming(phase, 2, Some(BuildStep::Content), 12, Some(400))),
        );
        states
    }

    /// Every control file a reload met a refusal on, at every boundary.
    fn control_file_failures() -> Vec<ControlFileFailure> {
        let mut failures = Vec::new();
        for file in [ControlFile::Schema, ControlFile::Config] {
            for stage in [ReloadStage::Read, ReloadStage::Parse, ReloadStage::Apply] {
                failures.push(ControlFileFailure::new(
                    file,
                    stage,
                    "the vault schema cannot be read",
                ));
            }
        }
        failures
    }

    /// Every failure a reload carries.
    fn reload_failures() -> Vec<ReloadFailure> {
        let mut failures: Vec<ReloadFailure> = control_file_failures()
            .into_iter()
            .map(ReloadFailure::control_file)
            .collect();
        failures.push(ReloadFailure::environmental("the disk is full"));
        failures.push(ReloadFailure::store_damaged("the disk image is malformed"));
        failures.push(ReloadFailure::watcher_terminal(
            "the watcher backend stopped",
        ));
        failures.push(ReloadFailure::lost_maintainership());
        failures.push(ReloadFailure::maintainer_contended(
            MaintainerIdentity::unknown(),
        ));
        failures.push(ReloadFailure::unsupported());
        failures
    }

    /// The set a collision is spelled with, from names this coverage knows are
    /// two or more distinct legal ones.
    fn names(named: impl IntoIterator<Item = VaultName>) -> NameSet {
        NameSet::new(named).expect("at least two distinct names")
    }

    /// Every detail variant, over every payload it can carry.
    fn error_details() -> Vec<ErrorDetail> {
        let mut details: Vec<_> = untrusted_reasons()
            .into_iter()
            .map(ErrorDetail::entry_untrusted)
            .collect();
        details.extend([
            ErrorDetail::duplicate_root(names([name("notes"), name("vault")])),
            ErrorDetail::shared_schema(names([name("notes"), name("vault")])),
            ErrorDetail::maintainer_contended(MaintainerIdentity::unknown()),
            ErrorDetail::maintainer_contended(MaintainerIdentity::named(
                41,
                "0.1.0",
                1_700_000_000,
            )),
            ErrorDetail::unknown_vault(name("notes")),
            ErrorDetail::registration_changed(name("notes")),
            ErrorDetail::already_served(name("notes"), Some(name("notes-2"))),
            ErrorDetail::already_served(name("notes"), None),
            ErrorDetail::entry_held(name("notes")),
            ErrorDetail::reader_unavailable("this coverage mints no read handle"),
            ErrorDetail::registry_unwritable("the registry file is read-only"),
            ErrorDetail::read_failed(
                ReadFailure::statement(),
                "the database disk image is malformed",
            ),
            ErrorDetail::read_failed(
                ReadFailure::declaration_not_pinned(Some("fp-1".to_string()), None),
                "the declaration was read from the schema `fp-1`, and the snapshot pins no schema",
            ),
            ErrorDetail::read_failed(
                ReadFailure::declaration_not_pinned(None, Some("fp-2".to_string())),
                "the declaration was read from no schema, and the snapshot pins the schema `fp-2`",
            ),
            ErrorDetail::ambiguous_root(names([name("notes"), name("vault")])),
            ErrorDetail::root_unavailable(
                name("notes"),
                VaultRoot::new("/vaults/notes").expect("a legal root"),
            ),
            ErrorDetail::ambiguous_target(
                target("glossary"),
                head(
                    [candidate("notes/glossary"), candidate("archive/glossary")],
                    4,
                ),
                Hint::resolves(target("glossary")),
            ),
            ErrorDetail::unknown_target(target("glossary")),
            ErrorDetail::source_refused(path("notes/a.md"), norn_wire::SourceRefusal::changed()),
            ErrorDetail::reload_busy(),
            ErrorDetail::cursor_order_changed(CursorOrderChanged::new(
                "fp-1",
                Some("fp-2".to_string()),
            )),
            ErrorDetail::cursor_order_changed(CursorOrderChanged::new("fp-1", None)),
            ErrorDetail::cursor_order_changed(CursorOrderChanged::minted_raw(Some(
                "fp-2".to_string(),
            ))),
            ErrorDetail::cursor_order_changed(CursorOrderChanged::minted_raw(None).in_orders(
                Sort::new(SortKey::path(), Direction::Ascending),
                Sort::new(SortKey::field("due"), Direction::Descending),
            )),
            ErrorDetail::unreadable_bound("due", "not-a-date"),
            ErrorDetail::unknown_rule("tasks"),
            ErrorDetail::unknown_field("stauts", vec!["status".to_string()]),
            ErrorDetail::unknown_field("due", Vec::new()),
            ErrorDetail::unreadable_target("[[gone"),
            ErrorDetail::out_of_bound(RequestBound::page_rows(5_000, 1_024)),
            ErrorDetail::out_of_bound(RequestBound::page_rows(0, 1_024)),
            ErrorDetail::out_of_bound(RequestBound::membership_values("status", 257, 256)),
            ErrorDetail::out_of_bound(RequestBound::empty_membership("type")),
            ErrorDetail::out_of_bound(RequestBound::summary_groups(3, 500, 1_024)),
            ErrorDetail::out_of_bound(RequestBound::empty_summary()),
            ErrorDetail::out_of_bound(RequestBound::targets(0, 100)),
            ErrorDetail::out_of_bound(RequestBound::sections(21, 20)),
            ErrorDetail::part_not_taken(RequestPart::Section, Some(AnswerShape::Section)),
            ErrorDetail::part_not_taken(RequestPart::Collection, Some(AnswerShape::Targets)),
            ErrorDetail::part_not_taken(RequestPart::Anchor, Some(AnswerShape::CollectionPage)),
            ErrorDetail::part_not_taken(RequestPart::Column, Some(AnswerShape::Section)),
            ErrorDetail::part_not_taken(RequestPart::Column, Some(AnswerShape::Block)),
            ErrorDetail::part_not_taken(RequestPart::Limit, Some(AnswerShape::Record)),
            ErrorDetail::part_not_taken(RequestPart::Cursor, Some(AnswerShape::Summary)),
            ErrorDetail::part_not_taken(RequestPart::Anchor, Some(AnswerShape::Source)),
            ErrorDetail::part_not_taken(RequestPart::unknown("a sort key"), None),
            ErrorDetail::unsatisfied(unsatisfied_parts()),
            ErrorDetail::unsatisfied(vec![Unsatisfied::unknown_predicate_key("stauts", vec![])]),
            ErrorDetail::cursor_not_taken(PagedRows::Tally, PagedRows::Document),
            ErrorDetail::cursor_not_taken(PagedRows::Document, PagedRows::Tally),
            ErrorDetail::cursor_not_taken(PagedRows::Hit, PagedRows::Finding),
            ErrorDetail::cursor_not_taken(PagedRows::Finding, PagedRows::Facet),
            ErrorDetail::cursor_not_taken(PagedRows::Facet, PagedRows::Hit),
            ErrorDetail::cursor_not_taken(
                PagedRows::Collection {
                    of: CollectionSelector::Headings,
                },
                PagedRows::Collection {
                    of: CollectionSelector::Tags,
                },
            ),
            ErrorDetail::cursor_order_changed(
                CursorOrderChanged::minted_raw(None).in_ladders(RungSet::lexical(), fused_ladder()),
            ),
        ]);
        details.extend(
            not_ready_states()
                .into_iter()
                .map(ErrorDetail::entry_not_ready),
        );
        details.extend(
            reload_failures()
                .into_iter()
                .map(ErrorDetail::reload_failed),
        );
        for rung in rungs() {
            details.push(ErrorDetail::engine_not_enabled(rung, "enable the engine"));
            details.push(ErrorDetail::engine_unavailable(rung, "the slot is empty"));
            details.push(ErrorDetail::engine_failed(rung, "the answer failed"));
        }
        details.extend(apply_details());
        details.extend(
            norn_wire::AuditFault::ALL
                .map(|cause| ErrorDetail::audit_unavailable(name("notes"), cause, "refused")),
        );
        details.extend(
            recovery_refusals()
                .into_iter()
                .map(|refused| ErrorDetail::audit_recovery_refused(name("notes"), refused)),
        );
        details.extend(purge_refusals().into_iter().map(|refused| {
            let history = norn_wire::HistoryId::from_bytes([1; 16]);
            ErrorDetail::audit_purge_refused(history, refused)
        }));
        details.extend(
            read_refusals()
                .into_iter()
                .map(ErrorDetail::audit_read_refused),
        );
        details.extend([
            ErrorDetail::bad_request(),
            ErrorDetail::unauthorized(),
            ErrorDetail::hello_refused(),
            ErrorDetail::request_too_large(),
            ErrorDetail::token_file_unreadable(),
            ErrorDetail::unknown_verb(),
            ErrorDetail::busy(),
            ErrorDetail::draining(),
            ErrorDetail::outcome_unknown(),
            ErrorDetail::drain_refused(),
            ErrorDetail::token_label_taken(norn_wire::TokenLabel::new("laptop").unwrap()),
            ErrorDetail::token_unknown_label(norn_wire::TokenLabel::new("laptop").unwrap()),
            ErrorDetail::token_last_token(norn_wire::TokenLabel::default_label()),
            ErrorDetail::token_file_unwritable("the config directory is read-only"),
            ErrorDetail::transition_ledger_refused(
                "/config/transitions.toml",
                "remove the file or restore a readable one",
            ),
            ErrorDetail::transition_withheld(
                name("notes"),
                TransitionWithheld::regeneration_unapproved(
                    "the semantic sidecar's embeddings",
                    vec![CheckFinding::new(
                        CheckLevel::Warning,
                        "sidecar",
                        "would be rebuilt",
                    )],
                ),
            ),
            ErrorDetail::transition_withheld(
                name("notes"),
                TransitionWithheld::blocked(vec![
                    CheckFinding::new(CheckLevel::Refusal, "config", "unreadable")
                        .at(".norn/config.toml")
                        .remedy("migrate the config"),
                ]),
            ),
            ErrorDetail::transition_unapproved(vec![name("notes"), name("work")]),
            ErrorDetail::report_stale("the report was made for another build"),
            ErrorDetail::host_unprepared("0.1.0+abc"),
        ]);
        details.extend(
            rebuild_refusals()
                .into_iter()
                .map(|refused| ErrorDetail::rebuild_refused(name("notes"), refused)),
        );
        details.extend(migration_refusals().into_iter().flat_map(|reason| {
            [ControlFile::Schema, ControlFile::Config]
                .map(|file| ErrorDetail::migration_refused(file, reason.clone()))
        }));
        details
    }

    /// The judgment a rebuild report carries.
    fn registration_check() -> norn_wire::RegistrationCheck {
        norn_wire::RegistrationCheck {
            name: name("notes"),
            root: norn_wire::VaultRoot::new("/vaults/notes").unwrap(),
            schema_source: None,
            schema_path: "/vaults/notes/.norn/schema.yaml".into(),
            poll_backend: None,
            semantic: norn_wire::EngineSetting::Enabled,
            compatibility: norn_wire::Compatibility::EmbeddingsDiscarded,
            findings: Vec::new(),
            work: vec![PlannedWork::DiscardEmbeddings {
                reason: "another model".into(),
            }],
            activated: None,
        }
    }

    /// A regeneration a rebuild would need approved.
    fn regeneration() -> norn_wire::Regeneration {
        norn_wire::Regeneration::new(
            "0.2.0+bbbbbbbb",
            "/data/vaults/notes/semantic.db",
            "the sidecar was written for model other/9",
            "regenerate-0123456789abcdef",
        )
    }

    fn a_replaced_history() -> norn_wire::ReplacedHistory {
        norn_wire::ReplacedHistory::new(
            norn_wire::HistoryId::from_bytes([1; 16]),
            (norn_wire::AuditFault::Damaged, "torn".to_owned()),
            (
                "/data/audit/01".to_owned(),
                vec![norn_wire::PreservedFile::new("history.sqlite3", 8192)],
            ),
            vec![norn_wire::RecordId::from_bytes([2; 16])],
        )
    }

    /// Every reason a read of an audit history is refused for.
    fn read_refusals() -> Vec<norn_wire::AuditReadRefusal> {
        use norn_wire::{AuditFault, AuditReadRefusal};
        let history = || norn_wire::HistoryId::from_bytes([1; 16]);
        vec![
            AuditReadRefusal::unknown(history()),
            AuditReadRefusal::live(history(), vec![name("notes")]),
            AuditReadRefusal::unreadable(Some(name("notes")), None, AuditFault::Io, "refused"),
            AuditReadRefusal::unreadable(None, Some(history()), AuditFault::Damaged, "torn"),
            AuditReadRefusal::expired(history()),
        ]
    }

    /// Every reason a purge is refused for.
    fn purge_refusals() -> Vec<norn_wire::AuditPurgeRefusal> {
        use norn_wire::{ArchiveFile, ArchiveToPurge, AuditArchive, AuditPurgeRefusal};
        let would_delete = || {
            let history = norn_wire::HistoryId::from_bytes([1; 16]);
            ArchiveToPurge::new(
                AuditArchive::unreadable(history, norn_wire::AuditFault::Damaged, "torn"),
                "/data/audit/x",
                vec![ArchiveFile::new("history.sqlite3", 7)],
            )
        };
        vec![
            AuditPurgeRefusal::unknown(),
            AuditPurgeRefusal::live(vec![name("notes")]),
            AuditPurgeRefusal::unapproved(would_delete(), "purge-0123456789abcdef"),
            AuditPurgeRefusal::approval_stale(would_delete(), "purge-0123456789abcdef"),
            AuditPurgeRefusal::failed(norn_wire::AuditFault::NotPermitted, "refused", true),
        ]
    }

    /// Every reason a recovery of an audit history is refused for.
    fn recovery_refusals() -> Vec<norn_wire::AuditRecoveryRefusal> {
        use norn_wire::{AuditFault, AuditLook, AuditRecoveryRefusal, AuditTrouble};
        let trouble = AuditTrouble::new(AuditFault::Lost, "gone", "restore it");
        let history = norn_wire::HistoryId::from_bytes([1; 16]);
        let looks = [
            AuditLook::nothing_wrong(),
            AuditLook::trouble(AuditFault::Busy, "held"),
        ];
        let mut refusals: Vec<_> = looks
            .map(|look| {
                let placed = Some((history.clone(), "/data/audit/01".to_owned()));
                AuditRecoveryRefusal::unusable(trouble.clone().with_look(look), placed)
            })
            .into();
        refusals.extend([
            AuditRecoveryRefusal::unusable(trouble.with_writes_accepted(), None),
            AuditRecoveryRefusal::new_history_unapproved(a_replaced_history(), "token"),
            AuditRecoveryRefusal::approval_stale(a_replaced_history(), "token"),
            AuditRecoveryRefusal::recovery_is_enough(history),
            AuditRecoveryRefusal::no_history(),
        ]);
        refusals
    }

    /// **A recovery is asked for and answered in one spelling each**, and a
    /// new history without its approval is a request that changes nothing.
    #[test]
    fn a_recovery_crosses_as_it_was_said() {
        use norn_wire::{
            RecoveryWork, RegistrationTarget, VaultRecoverAuditParams, VaultRecoverAuditReport,
        };
        let target = || RegistrationTarget::Name(name("notes"));
        for (params, recovery, changes) in [
            (
                VaultRecoverAuditParams::recover(target()),
                serde_json::json!({"mode": "recover"}),
                true,
            ),
            (
                VaultRecoverAuditParams::start_new(target(), None),
                serde_json::json!({"mode": "start_new"}),
                false,
            ),
            (
                VaultRecoverAuditParams::start_new(target(), Some("t".to_owned())),
                serde_json::json!({"mode": "start_new", "approve": "t"}),
                true,
            ),
        ] {
            let sent = serde_json::json!({"name": "notes", "recovery": recovery});
            assert_eq!(serde_json::to_value(&params).unwrap(), sent);
            assert_eq!(params.changes(), changes);
            let read: VaultRecoverAuditParams = serde_json::from_value(sent).unwrap();
            assert_eq!(read, params);
        }
        let history = norn_wire::HistoryId::from_bytes([3; 16]);
        let work = RecoveryWork {
            cause: Some(norn_wire::AuditFault::Lost),
            saved: 1,
            settled: 2,
            log_missing: true,
            missing_records: vec![norn_wire::RecordId::from_bytes([2; 16])],
        };
        for (report, outcome) in [
            (
                VaultRecoverAuditReport::recovered(name("notes"), history.clone(), work),
                "recovered",
            ),
            (
                VaultRecoverAuditReport::started_new(
                    name("notes"),
                    history,
                    true,
                    a_replaced_history(),
                ),
                "started_new",
            ),
        ] {
            let sent = serde_json::to_value(&report).unwrap();
            assert_eq!(sent["outcome"], outcome);
            assert_eq!(sent["writable"], true);
            let read: VaultRecoverAuditReport = serde_json::from_value(sent).unwrap();
            assert_eq!(read, report);
        }
    }

    /// Every reason a rebuild is refused for.
    fn rebuild_refusals() -> Vec<norn_wire::RebuildRefusal> {
        use norn_wire::RebuildRefusal;
        vec![
            RebuildRefusal::blocked(vec![
                CheckFinding::new(CheckLevel::Refusal, "config", "unreadable")
                    .at(".norn/config.toml")
                    .remedy("repair the config"),
            ]),
            RebuildRefusal::regeneration_unapproved(regeneration()),
            RebuildRefusal::approval_stale(Some(regeneration())),
            RebuildRefusal::approval_stale(None),
            RebuildRefusal::regeneration_unavailable("the model other/9 is not installed"),
        ]
    }

    /// Every reason a migration is refused for.
    fn migration_refusals() -> Vec<MigrationRefusal> {
        vec![
            MigrationRefusal::unreadable("the file is not YAML"),
            MigrationRefusal::version_ahead(3, 1),
            MigrationRefusal::no_step(0, 1),
            MigrationRefusal::comment_lost("# the owner reads this"),
            MigrationRefusal::changed(),
        ]
    }

    /// Every name the grammar accepts, spread across the punctuation it admits.
    fn vault_names() -> Vec<VaultName> {
        ["a", "notes", "notes2", "a.b", "a+b", "a-b.c+d"]
            .into_iter()
            .map(|text| VaultName::new(text).expect("a legal vault name"))
            .collect()
    }

    /// Every watch backend the vocabulary holds.
    fn poll_backends() -> Vec<PollBackend> {
        PollBackend::ALL.to_vec()
    }

    /// Every root the grammar accepts, spread across the shapes a path takes.
    fn vault_roots() -> Vec<VaultRoot> {
        [
            "/",
            "/home/person/notes",
            "/home/person/n o t e s",
            "/tmp/a.b",
        ]
        .into_iter()
        .map(|text| VaultRoot::new(text).expect("an absolute root"))
        .collect()
    }

    /// Every schema source the grammar accepts.
    fn schema_sources() -> Vec<SchemaSource> {
        ["/home/person/.config/norn/schemas/work.yaml", "/s.yaml"]
            .into_iter()
            .map(|text| SchemaSource::new(text).expect("an absolute schema source"))
            .collect()
    }

    /// Every directory the grammar accepts, spread across the shapes a path
    /// takes. A directory is not a root: the deepest of these sits well under one.
    fn directories() -> Vec<Directory> {
        [
            "/",
            "/home/person/notes",
            "/home/person/notes/journal/2026",
            "/tmp/a.b",
        ]
        .into_iter()
        .map(|text| Directory::new(text).expect("an absolute directory"))
        .collect()
    }

    /// Every way a request addresses a vault.
    fn vault_addresses() -> Vec<VaultAddress> {
        vault_names()
            .into_iter()
            .map(VaultAddress::name)
            .chain(registrations().into_iter().map(VaultAddress::resolved))
            .collect()
    }

    /// Every verb the registry holds.
    fn verbs() -> Vec<Verb> {
        Verb::ALL.to_vec()
    }

    /// Every scope a request is answered from.
    fn request_scopes() -> Vec<RequestScope> {
        RequestScope::ALL.to_vec()
    }

    /// Every way a verb carries a vault address.
    fn addressings() -> Vec<Addressing> {
        Addressing::ALL.to_vec()
    }

    /// One target a vector names a document by, parsed through the grammar the
    /// type keeps.
    fn target(text: &str) -> ResolutionTarget {
        ResolutionTarget::new(text).expect("a legal resolution target")
    }

    /// Every target shape the grammar admits: a bare suffix, a heading anchor and
    /// a block anchor.
    fn resolution_targets() -> Vec<ResolutionTarget> {
        [
            "glossary",
            "norn/glossary",
            "glossary#Design",
            "glossary#^a1",
        ]
        .into_iter()
        .map(target)
        .collect()
    }

    /// Every part the conjunction admits, one per operator.
    fn predicates() -> Vec<Predicate> {
        vec![
            Predicate::equal_to("type", "note"),
            Predicate::not_equal_to("type", "note"),
            Predicate::in_any("type", ["note".to_string(), "task".to_string()]),
            Predicate::has("due"),
            Predicate::missing("due"),
            Predicate::before("due", "2026-01-01"),
            Predicate::after("due", "2026-01-01"),
            Predicate::on("due", norn_wire::OnDay::Today),
            Predicate::starts_with("tags", "release:"),
            Predicate::ends_with("tags", ":docs"),
            Predicate::contains("tags", "%"),
            Predicate::matches("norn NEAR vault"),
            Predicate::path("docs/**"),
            Predicate::links_to(target("glossary#Design")),
            Predicate::resolves(target("norn/glossary")),
            Predicate::tag("draft"),
            Predicate::tag_exact("draft"),
            Predicate::has_finding(FindingKind::UndeclaredTag),
        ]
    }

    /// Every kind a facet row is a facet of.
    fn facet_kinds() -> Vec<FacetKind> {
        FacetKind::ALL.to_vec()
    }

    /// Every movement a continuation reports.
    fn movements() -> Vec<Moved> {
        vec![Moved::Epoch, Moved::Generation, Moved::SidecarRevision]
    }

    /// A finite score, built through the grammar the type keeps.
    fn score(value: f64) -> Score {
        Score::new(value).expect("a finite relevance score")
    }

    /// The sidecar state at `revision` within the sidecar epoch `sidecar-1`.
    fn sidecar(revision: u64) -> SidecarRevision {
        SidecarRevision::new("sidecar-1", revision)
    }

    /// A ladder above the floor: the lexical and vector rungs fused.
    fn fused_ladder() -> RungSet {
        RungSet::of([Rung::Lexical, Rung::Vector]).expect("a ladder that runs a rung")
    }

    /// Every paged row type, with one key per shape its order takes.
    fn cursor_keys() -> Vec<CursorKey> {
        let mut keys = vec![
            CursorKey::document(
                Sort::new(SortKey::field("due"), Direction::Descending),
                Some("2026-01-01".to_string()),
                "notes/a.md",
            ),
            CursorKey::document(
                Sort::new(SortKey::path(), Direction::Ascending),
                None,
                "notes/a.md",
            ),
            CursorKey::hit(RungSet::lexical(), score(0.5), "notes/a.md"),
            CursorKey::hit(fused_ladder(), score(0.5), "notes/a.md"),
            CursorKey::tally(
                [GroupKey::field("type"), GroupKey::tag()],
                [GroupEntry::value("note"), GroupEntry::missing()],
            ),
            CursorKey::finding(FindingKind::UndeclaredTag, "notes/a.md", None, 7),
            CursorKey::finding(FindingKind::Broken, "notes/a.md", Some(3), 7),
            CursorKey::document_finding("notes/a.md", None, FindingKind::UndeclaredTag, 7),
            CursorKey::document_finding("notes/a.md", Some(3), FindingKind::Broken, 7),
            CursorKey::repair_document("notes/a.md"),
            CursorKey::audit_entry("0123456789abcdef", 7),
        ];
        keys.extend(
            [
                CollectionSelector::Links,
                CollectionSelector::Headings,
                CollectionSelector::Blocks,
                CollectionSelector::Tags,
            ]
            .into_iter()
            .map(|of| CursorKey::ordinal("notes/a.md", of, 3)),
        );
        keys.extend(
            facet_kinds()
                .into_iter()
                .map(|kind| CursorKey::facet(kind, "type")),
        );
        keys
    }

    /// Every cursor shape: one per key, across the two optional parts.
    fn cursors() -> Vec<Cursor> {
        let mut cursors: Vec<Cursor> = cursor_keys()
            .into_iter()
            .map(|key| {
                Cursor::new(
                    Snapshot::new("epoch-1", 12, Some("fp-1".to_string()), Some(sidecar(4))),
                    key,
                )
            })
            .collect();
        cursors.push(Cursor::new(
            Snapshot::new("epoch-1", 0, None, None),
            CursorKey::ordinal("notes/a.md", CollectionSelector::Tags, 0),
        ));
        cursors
    }

    /// Every rung a ladder declares.
    fn rungs() -> Vec<Rung> {
        vec![Rung::Lexical, Rung::Vector, Rung::Expansion, Rung::Rerank]
    }

    /// Every selection a search asks for its rungs by: the enabled set whole, the
    /// enabled set less a rung, and an exact set.
    fn rung_selections() -> Vec<RungSelection> {
        vec![
            RungSelection::enabled(),
            RungSelection::enabled_without([Rung::Vector])
                .expect("a subtraction leaving a retrieval rung"),
            RungSelection::exactly(RungSet::of(rungs()).expect("a ladder that runs a rung")),
        ]
    }

    /// Every freshness a stateful rung reports.
    fn freshnesses() -> Vec<Freshness> {
        vec![
            Freshness::trailing(0),
            Freshness::trailing(3),
            Freshness::rescanning(),
        ]
    }

    /// Every section reading a status reports for a vault's engine: the four
    /// the host retains from a delivery, and the one it reports where no
    /// delivery stands.
    fn engine_sections() -> Vec<EngineSection> {
        vec![
            EngineSection::undelivered(),
            EngineSection::absent(),
            EngineSection::disabled(),
            EngineSection::malformed("the `engine` table holds a string"),
            EngineSection::enabled(),
        ]
    }

    /// One rung report per rung: the model-free floor, the stateful rung across
    /// every freshness it can report, and the two request-time rungs.
    fn rung_reports() -> Vec<RungReport> {
        let mut reports = vec![RungReport::lexical()];
        reports.extend(
            freshnesses()
                .into_iter()
                .map(|freshness| RungReport::vector(ModelIdentity::new("stub", "1"), freshness)),
        );
        reports.push(RungReport::expansion(ModelIdentity::new("stub", "1")));
        reports.push(RungReport::rerank(ModelIdentity::new("stub", "1")));
        reports
    }

    /// Every reading an answer is taken under.
    fn answer_readings() -> Vec<AnswerReading> {
        vec![AnswerReading::new(TrustState::Ready, "epoch-1", 12)]
    }

    /// A ladder a search declares: the floor alone, every rung at once, and a
    /// ladder of vectors without the floor.
    fn ladder_declarations() -> Vec<LadderDeclaration> {
        vec![
            LadderDeclaration::lexical(),
            LadderDeclaration::new(
                vec![
                    RungReport::lexical(),
                    RungReport::vector(ModelIdentity::new("stub", "1"), Freshness::trailing(3)),
                    RungReport::expansion(ModelIdentity::new("stub", "1")),
                    RungReport::rerank(ModelIdentity::new("stub", "1")),
                ],
                false,
            )
            .expect("a ladder in ladder order holding a retrieval rung"),
            LadderDeclaration::new(
                vec![RungReport::vector(
                    ModelIdentity::new("stub", "1"),
                    Freshness::rescanning(),
                )],
                false,
            )
            .expect("a ladder in ladder order holding a retrieval rung"),
        ]
    }

    /// Every part a request can leave unapplied.
    fn unsatisfied_parts() -> Vec<Unsatisfied> {
        vec![
            Unsatisfied::unknown_sort_key("due", vec!["date".to_string()]),
            Unsatisfied::unknown_projection_key("due", vec![]),
            Unsatisfied::unknown_predicate_key("due", vec!["date".to_string()]),
            Unsatisfied::unknown_group_key("due", vec!["date".to_string()]),
            Unsatisfied::bare_directory("docs"),
            Unsatisfied::malformed_glob("docs/[", "the character class does not close"),
            Unsatisfied::malformed_query("design AND", "fts5: syntax error near \"\""),
            Unsatisfied::impossible_path("/etc/passwd"),
            Unsatisfied::missing_section("Design"),
            Unsatisfied::ambiguous_section("Design", 2),
            Unsatisfied::missing_block("a1"),
            Unsatisfied::missing_target(target("nowhere")),
            Unsatisfied::ambiguous_target(target("glossary")),
            Unsatisfied::resolves_not_applicable(target("norn/glossary")),
            Unsatisfied::query_names_no_word("-- !!"),
            Unsatisfied::links_to_ambiguous(
                target("glossary"),
                head(
                    [candidate("notes/glossary"), candidate("archive/glossary")],
                    2,
                ),
            ),
            Unsatisfied::links_to_unknown(target("nowhere")),
        ]
    }

    /// One advisory of each kind an answer carries.
    fn answer_advisories() -> Vec<AnswerAdvisory> {
        vec![
            AnswerAdvisory::mixed_offset("due", ComparedBy::Sort),
            AnswerAdvisory::mixed_offset("due", ComparedBy::Group),
            AnswerAdvisory::mixed_offset("due", ComparedBy::Predicate),
            AnswerAdvisory::rung_skipped(
                Rung::Vector,
                RungSkipReason::unavailable("the engine slot is empty"),
            ),
            AnswerAdvisory::rung_depth_reached(Rung::Vector),
            AnswerAdvisory::rung_short_of_depth(Rung::Vector, 1000),
            AnswerAdvisory::version_transition(
                "0.1.0+abc",
                "0.2.0+def",
                TransitionDirection::Upgrade,
            ),
            AnswerAdvisory::version_transition(
                "0.2.0+def",
                "0.1.0+abc",
                TransitionDirection::Downgrade,
            ),
            AnswerAdvisory::version_transition(
                "0.1.0+abc",
                "0.1.0+def",
                TransitionDirection::SameVersion,
            ),
            AnswerAdvisory::version_transition(
                "unknown",
                "0.1.0+abc",
                TransitionDirection::Unknown,
            ),
        ]
    }

    /// One document path a vector names a document by, parsed through the grammar
    /// the type keeps.
    fn path(text: &str) -> DocumentPath {
        DocumentPath::new(text).expect("a legal document path")
    }

    /// One position, which every row that names one names the same way.
    fn span() -> Span {
        Span::new(3, 1, 42)
    }

    /// Every part of a document a read can ask to have on a row.
    fn columns() -> Vec<Column> {
        vec![
            Column::path(),
            Column::field("due"),
            Column::body(),
            Column::links(),
            Column::headings(),
            Column::blocks(),
            Column::tags(),
            Column::findings(),
            Column::fields(),
            Column::content_hash(),
        ]
    }

    /// Every reading a link's health takes.
    fn link_healths() -> Vec<LinkHealth> {
        vec![
            LinkHealth::Loading,
            LinkHealth::Healthy,
            LinkHealth::Broken,
            LinkHealth::Ambiguous,
            LinkHealth::NotJudged,
        ]
    }

    /// Every grammar a link is written in.
    fn link_families() -> Vec<LinkFamily> {
        vec![LinkFamily::Wikilink, LinkFamily::Markdown]
    }

    /// Every home a tag is read from.
    fn tag_sources() -> Vec<TagSource> {
        vec![TagSource::Body, TagSource::Frontmatter]
    }

    /// Every container a frontmatter value sits in, and the two leaves that carry
    /// no text beside them. The map holds a sequence and the sequence holds a map,
    /// so the census walks the tree rather than its root alone.
    fn field_values() -> Vec<FieldValue> {
        vec![
            FieldValue::scalar("note"),
            FieldValue::sequence([
                FieldValue::scalar("a"),
                FieldValue::map([("b".to_string(), FieldValue::scalar("c"))]),
            ]),
            nested_field_value(),
            FieldValue::null(),
            FieldValue::absent(),
        ]
    }

    /// A map holding a sequence holding a map, which is the deepest shape the
    /// vocabulary admits without admitting a second parse.
    fn nested_field_value() -> FieldValue {
        FieldValue::map([(
            "outer".to_string(),
            FieldValue::sequence([
                FieldValue::scalar("first"),
                FieldValue::map([
                    ("inner".to_string(), FieldValue::scalar("deep")),
                    ("missing".to_string(), FieldValue::absent()),
                ]),
            ]),
        )])
    }

    /// One link row per health, built through the constructor that derives it
    /// from the link's addressing and the total of the bounded head beside it.
    fn link_rows() -> Vec<LinkRow> {
        let mut rows: Vec<LinkRow> = [
            head([], 0),
            head([candidate("notes/a")], 1),
            head([candidate("notes/a"), candidate("archive/a")], 2),
        ]
        .into_iter()
        .map(link_row)
        .collect();
        rows.push(addressed_row(
            Some("https"),
            "example.com/page",
            head([], 0),
        ));
        rows
    }

    /// A frontmatter link written in a value whose bytes are not its text: it
    /// has no position, and its row says so with a null span.
    fn unplaced_link_row() -> LinkRow {
        LinkRow::new(
            LinkFamily::Wikilink,
            false,
            None,
            "a",
            None,
            None,
            None,
            head([candidate("notes/a")], 1),
        )
        .expect("a wikilink names a document, never elsewhere")
    }

    /// A link row written with `protocol` and `target`, resolving to `targets`,
    /// built through the constructor that derives its health.
    fn addressed_row(protocol: Option<&str>, target: &str, targets: CandidateHead) -> LinkRow {
        LinkRow::new(
            LinkFamily::Markdown,
            false,
            protocol.map(str::to_string),
            target,
            Some(String::new()),
            None,
            Some(span()),
            targets,
        )
        .expect("a document link, or an elsewhere link resolving to none")
    }

    /// A link row resolving to `targets`, built through the constructor that
    /// derives its health.
    fn link_row(targets: CandidateHead) -> LinkRow {
        LinkRow::new(
            LinkFamily::Wikilink,
            false,
            None,
            "a",
            Some("A".to_string()),
            Some(Anchor::heading("Design")),
            Some(span()),
            targets,
        )
        .expect("a wikilink names a document, never elsewhere")
    }

    /// The candidates a link row's head carries, as the bytes a reader is handed.
    fn candidate_values(paths: &[&str]) -> Vec<serde_json::Value> {
        paths
            .iter()
            .map(|path| serde_json::json!({"path": path, "suffix": "a"}))
            .collect()
    }

    /// A link row as bytes, with the head and the health named apart so a test can
    /// hand the reader halves that disagree.
    fn link_row_json(health: &str, candidates: &[serde_json::Value], total: u64) -> String {
        addressed_row_json(None, "a", health, candidates, total)
    }

    /// A link row as bytes, written with `protocol` and `target`.
    fn addressed_row_json(
        protocol: Option<&str>,
        target: &str,
        health: &str,
        candidates: &[serde_json::Value],
        total: u64,
    ) -> String {
        serde_json::json!({
            "family": "wikilink",
            "embed": false,
            "protocol": protocol,
            "target": target,
            "title": null,
            "anchor": null,
            "span": {"line": 1, "column": 1, "byte_offset": 0},
            "targets": {"candidates": candidates, "total": total},
            "health": health,
        })
        .to_string()
    }

    /// Every hint a bounded head points a client at.
    fn hints() -> Vec<Hint> {
        vec![Hint::resolves(target("norn/glossary"))]
    }

    /// One candidate, which the two bounded heads are built out of.
    fn candidate(text: &str) -> Candidate {
        Candidate::new(path(&format!("{text}.md")), text)
    }

    /// A candidate head, built through the constructor that bounds it.
    fn head(candidates: impl IntoIterator<Item = Candidate>, total: u64) -> CandidateHead {
        CandidateHead::new(candidates, total).expect("a head no larger than its total")
    }

    /// The head a finding that is not about resolution carries: no candidate, out
    /// of none.
    fn no_head() -> CandidateHead {
        head([], 0)
    }

    /// A finding row, carrying the head the constructor bounded.
    fn finding_row() -> FindingRow {
        FindingRow::new(
            7,
            FindingKind::UndeclaredTag,
            Severity::Warning,
            path("notes/a.md"),
            Some("draft".to_string()),
            Some(span()),
            head(
                [candidate("notes/glossary"), candidate("archive/glossary")],
                9,
            ),
            Some(Hint::resolves(target("glossary"))),
            "the tag is not declared",
            12,
        )
    }

    /// The hash a fixture's value head carries.
    fn value_hash() -> ContentHash {
        ContentHash::from_sha256([7; 32])
    }

    /// A finding judged against the schema rules: it cites a rule set and carries
    /// the head of the value it judged.
    fn rule_finding_row() -> FindingRow {
        FindingRow::new(
            8,
            FindingKind::NotOneOf,
            Severity::Error,
            path("tasks/a.md"),
            Some("status".to_string()),
            None,
            no_head(),
            None,
            "`status` holds a value outside its closed set",
            13,
        )
        .citing(3)
        .with_value(ValueHead::of("someday", value_hash()))
    }

    /// A wrong target type: the field, the note its link names, that note's
    /// type, the link as written and the types allowed.
    fn wrong_target_type_row() -> FindingRow {
        FindingRow::new(
            9,
            FindingKind::WrongTargetType,
            Severity::Warning,
            path("tasks/a.md"),
            Some("parent".to_string()),
            None,
            CandidateHead::new([Candidate::new(path("notes/roadmap.md"), "roadmap")], 1)
                .expect("a head of one"),
            None,
            "a link in a field names a note of a type its rules do not allow",
            13,
        )
        .citing(3)
        .with_value(ValueHead::of("note", value_hash()))
        .with_target_type(WrongTargetType::new(
            "roadmap#Goals",
            AllowedTypes::of(["initiative", "phase"]),
        ))
    }

    /// Every nested collection a request pages.
    fn collection_selectors() -> Vec<CollectionSelector> {
        vec![
            CollectionSelector::Links,
            CollectionSelector::Headings,
            CollectionSelector::Blocks,
            CollectionSelector::Tags,
            CollectionSelector::Findings,
        ]
    }

    /// One heading row, which two shapes carry.
    fn heading_row() -> HeadingRow {
        HeadingRow::new(2, "Design", "design", span())
    }

    /// One page of each nested collection.
    fn collection<T>(items: Vec<T>, total: u64) -> Collection<T>
    where
        T: schemars::JsonSchema + Serialize + DeserializeOwned,
    {
        Collection::new(items, total).expect("a total no smaller than its items")
    }

    /// A body cut to `byte_length`, built through the constructor that checks it.
    fn body(text: &str, byte_length: u64) -> BodyText {
        BodyText::new(text, byte_length).expect("a length no smaller than its text")
    }

    fn collection_pages() -> Vec<CollectionPage> {
        vec![
            CollectionPage::links(Page::new(link_rows(), None, vec![])),
            CollectionPage::headings(Page::new(vec![heading_row()], None, vec![])),
            CollectionPage::blocks(Page::new(
                vec![BlockRow::new("a1", Some(span()))],
                None,
                vec![],
            )),
            CollectionPage::tags(Page::new(
                vec![TagRow::new("draft", TagSource::Body, None)],
                None,
                vec![],
            )),
            CollectionPage::findings(
                Page::new(vec![finding_row(), rule_finding_row()], None, vec![]),
                [rule_set_three()],
            ),
        ]
    }

    /// A document row carrying every column a projection can ask for.
    fn whole_document_row() -> DocumentRow {
        DocumentRow::new(path("notes/a.md"))
            .with_fields(BTreeMap::from([(
                "type".to_string(),
                FieldValue::scalar("note"),
            )]))
            .with_body(body("Design\n", 4096))
            .with_links(collection(link_rows(), 9))
            .with_headings(collection(vec![heading_row()], 1))
            .with_blocks(collection(vec![BlockRow::new("a1", None)], 1))
            .with_tags(collection(
                vec![TagRow::new("draft", TagSource::Frontmatter, Some(span()))],
                1,
            ))
            .with_findings(collection(vec![finding_row()], 1))
    }

    /// The rule set [`rule_finding_row`] cites.
    fn rule_set_three() -> RuleSet {
        RuleSet::new(3, ["tasks".to_string(), "open-tasks".to_string()]).expect("a rule set")
    }

    /// Every shape a `get` answers with.
    fn get_reports() -> Vec<GetReport> {
        let mut reports = vec![
            GetReport::record(whole_document_row(), []),
            GetReport::section(
                path("notes/a.md"),
                heading_row(),
                body("the section body", 16),
            ),
            GetReport::block(
                path("notes/a.md"),
                BlockRow::new("a1", Some(span())),
                body("the block body", 14),
            ),
        ];
        reports.extend(
            collection_pages()
                .into_iter()
                .map(|page| GetReport::collection(path("notes/a.md"), page)),
        );
        reports.push(GetReport::record(whole_document_row(), []).with_sections([
            norn_wire::SectionResult::section(
                "Design",
                heading_row(),
                body("the section body", 16),
            ),
            norn_wire::SectionResult::missing("Gone"),
            norn_wire::SectionResult::ambiguous("Day", 2),
        ]));
        reports.push(GetReport::targets(
            [norn_wire::GetResult::record(
                target("a"),
                whole_document_row(),
            )],
            [],
        ));
        reports
    }

    /// Every shape a `validate` answers with.
    fn validate_reports() -> Vec<ValidateReport> {
        vec![
            ValidateReport::findings(Page::new(vec![finding_row()], None, vec![]), [], true),
            ValidateReport::findings(
                Page::new(vec![rule_finding_row()], None, vec![]),
                [
                    RuleSet::new(3, ["tasks".to_string(), "open-tasks".to_string()])
                        .expect("a rule set"),
                ],
                false,
            ),
            ValidateReport::summary(
                [KindTally::new(
                    FindingKind::UndeclaredTag,
                    Severity::Warning,
                    3,
                )],
                false,
            ),
        ]
    }

    /// Every key a `find` orders by.
    fn sort_keys() -> Vec<SortKey> {
        vec![SortKey::field("due"), SortKey::path()]
    }

    /// Every way an order runs.
    fn directions() -> Vec<Direction> {
        vec![Direction::Ascending, Direction::Descending]
    }

    /// Every group entry, the values that spell a special one among them.
    fn group_entries() -> Vec<GroupEntry> {
        vec![
            GroupEntry::missing(),
            GroupEntry::no_usable_value(),
            GroupEntry::value(""),
            GroupEntry::value("null"),
            GroupEntry::value("(missing)"),
        ]
    }

    /// Every key a `count` groups by.
    fn group_keys() -> Vec<GroupKey> {
        vec![GroupKey::field("type"), GroupKey::tag()]
    }

    /// Every type a vault's schema declares a field under.
    fn field_types() -> Vec<FieldType> {
        FieldType::ALL.to_vec()
    }

    /// Every container an observed field's values sit in.
    fn container_kinds() -> Vec<ContainerKind> {
        ContainerKind::ALL.to_vec()
    }

    /// Every rule a path rule states.
    fn path_rule_kinds() -> Vec<PathRuleKind> {
        vec![
            PathRuleKind::AmbiguityIgnore,
            PathRuleKind::Exclude,
            PathRuleKind::ValidationExempt,
        ]
    }

    /// Every facet a `describe` reports, one per shape.
    fn facets() -> Vec<Facet> {
        let mut facets: Vec<Facet> = field_types()
            .into_iter()
            .map(|field_type| Facet::declared_field("due", field_type, None))
            .collect();
        facets.extend(
            field_shapes()
                .into_iter()
                .map(|shape| Facet::declared_field("tags", FieldType::Tags, Some(shape))),
        );
        facets.extend(
            container_kinds()
                .into_iter()
                .map(|container| Facet::observed_field("due", [container])),
        );
        facets.push(Facet::observed_field("aliases", container_kinds()));
        facets.push(Facet::declared_tag("area"));
        facets.push(Facet::tag_pattern("person/**"));
        facets.extend(
            path_rule_kinds()
                .into_iter()
                .map(|rule| Facet::path_rule(rule, "archive/**")),
        );
        facets.extend(tag_stances().into_iter().map(Facet::undeclared_tags));
        facets.push(Facet::creation_rule(
            "task",
            "tasks/{{var.project}}-{{seq}}.md",
            vec!["project".to_string()],
            ValueMap::new([
                ("status".to_string(), AuthoredValue::string("todo")),
                ("rank".to_string(), AuthoredValue::Integer(2)),
            ])
            .expect("each key once"),
            Some("# {{var.project}}\n".to_string()),
        ));
        facets.push(Facet::creation_rule(
            "note",
            "notes/{{date}}.md",
            Vec::new(),
            ValueMap::default(),
            None,
        ));
        facets.push(Facet::inbox("inbox/{{date}}-{{seq}}.md"));
        facets.push(Facet::folder("projects/alpha"));
        facets.push(Facet::folder(ROOT_FOLDER));
        facets.push(Facet::rule(SchemaRule::new("bare", Severity::Warning)));
        facets.push(Facet::rule(every_part_rule()));
        facets
    }

    /// Every shape a vault's schema declares a field under.
    fn field_shapes() -> Vec<FieldShape> {
        FieldShape::ALL.to_vec()
    }

    /// A schema rule declaring every part a rule can, each fix among them.
    fn every_part_rule() -> SchemaRule {
        SchemaRule::new("tasks", Severity::Error)
            .with_description("what a task holds")
            .with_match(RuleMatch::new(
                [(
                    "type".to_string(),
                    vec!["task".to_string(), "todo".to_string()],
                )],
                Some("projects/<project>/**".to_string()),
            ))
            .with_exclude(RuleExclude::new(["projects/archive/**".to_string()]))
            .with_required("status", Some(AuthoredValue::string("todo")))
            .with_required("project", Some(AuthoredValue::string("{{path.project}}")))
            .with_required("due", None)
            .with_forbidden(
                "assignee",
                Some(RuleForbiddenFix::RenameTo("owner".to_string())),
            )
            .with_forbidden("legacy", Some(RuleForbiddenFix::Remove))
            .with_forbidden("draft", None)
            .with_one_of(
                "status",
                RuleClosedSet::new(
                    ["todo".to_string(), "done".to_string()],
                    [("complete".to_string(), "done".to_string())],
                ),
            )
            .with_one_of(
                "priority",
                RuleClosedSet::new(["1".to_string(), "2".to_string()], []),
            )
            .with_max_length("title", 80)
            .with_target_type(
                "parent",
                vec!["phase".to_string(), "initiative".to_string()],
            )
            .with_allowed_paths(RuleAllowedPaths::new(
                ["projects/**".to_string()],
                Some("projects/{{path.project}}/".to_string()),
            ))
    }

    /// Every stance a vault takes on a tag its facet does not admit.
    fn tag_stances() -> Vec<TagStance> {
        TagStance::ALL.to_vec()
    }

    fn round_trip<T>(value: &T)
    where
        T: Serialize + DeserializeOwned + Debug + PartialEq,
    {
        let json = serde_json::to_string(value).expect("serializing a wire type");
        let back: T = serde_json::from_str(&json)
            .unwrap_or_else(|error| panic!("reading {json} back: {error}"));
        assert_eq!(&back, value, "the round trip through {json} changed it");
    }

    fn wire(value: &impl Serialize) -> String {
        serde_json::to_string(value).expect("serializing a wire type")
    }

    /// One name a vector names a vault by, parsed through the grammar the type
    /// keeps.
    fn name(text: &str) -> VaultName {
        VaultName::new(text).expect("a legal vault name")
    }

    /// The members a schema advertises, as the strings they are on the wire: the
    /// constant each `oneOf` branch pins, read off the branch itself where the
    /// enum is a flat string and off its `tag` property where the enum is
    /// internally tagged.
    fn advertised<T: schemars::JsonSchema>(tag: Option<&str>) -> BTreeSet<String> {
        let schema = serde_json::to_value(schemars::schema_for!(T)).expect("a schema as JSON");
        let branches = schema["oneOf"]
            .as_array()
            .unwrap_or_else(|| panic!("the schema describes no enum: {schema}"))
            .clone();
        assert!(!branches.is_empty(), "the schema advertises no member");
        branches
            .iter()
            .map(|branch| {
                let constant = match tag {
                    Some(tag) => &branch["properties"][tag]["const"],
                    None => &branch["const"],
                };
                constant
                    .as_str()
                    .unwrap_or_else(|| panic!("a branch pins no constant: {branch}"))
                    .to_owned()
            })
            .collect()
    }

    /// The string a value is on the wire, where the enum is a flat string.
    fn flat_string(value: &impl Serialize) -> String {
        serde_json::to_value(value)
            .expect("a wire value as JSON")
            .as_str()
            .expect("a flat string on the wire")
            .to_owned()
    }

    /// The constant a value pins its `tag` to, where the enum is internally
    /// tagged.
    fn tag_string(value: &impl Serialize, tag: &str) -> String {
        serde_json::to_value(value).expect("a wire value as JSON")[tag]
            .as_str()
            .expect("a tag on the wire")
            .to_owned()
    }

    /// A `host/unknown-vault` envelope as a writer sends it, echoing `named`.
    fn unknown_vault_envelope(named: &str) -> String {
        serde_json::json!({
            "code": "host/unknown-vault",
            "message": "no vault is registered under that name",
            "detail": {"code": "host/unknown-vault", "name": named},
        })
        .to_string()
    }

    /// A `host/duplicate-root` envelope as a writer sends it, carrying `named`
    /// beside a name the grammar accepts.
    fn duplicate_root_envelope(named: &str) -> String {
        serde_json::json!({
            "code": "host/duplicate-root",
            "message": "more than one registered name resolves to one root",
            "detail": {"code": "host/duplicate-root", "aliases": ["archive", named]},
        })
        .to_string()
    }

    /// `bytes` as the opaque string a cursor is spelled as, quoted as JSON, so a
    /// test hands the read path a spelling the way a writer would.
    fn opaque(bytes: &[u8]) -> String {
        serde_json::to_string(&norn_wire_test_base64(bytes)).expect("a string as JSON")
    }

    /// The URL-safe alphabet, unpadded, spelled here so the test builds a hostile
    /// cursor the way a writer would rather than reaching into the crate.
    fn norn_wire_test_base64(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = u32::from(chunk[0]);
            let b1 = chunk.get(1).copied().map_or(0, u32::from);
            let b2 = chunk.get(2).copied().map_or(0, u32::from);
            let group = (b0 << 16) | (b1 << 8) | b2;
            for position in 0..=chunk.len() {
                out.push(char::from(
                    ALPHABET[((group >> (18 - 6 * position)) & 0x3f) as usize],
                ));
            }
        }
        out
    }

    /// The cursor every continuation rule below is read against.
    fn minted() -> Cursor {
        Cursor::new(
            Snapshot::new("epoch-1", 12, Some("fp-1".to_string()), Some(sidecar(4))),
            CursorKey::ordinal("notes/a.md", CollectionSelector::Headings, 1),
        )
    }

    /// Every registration shape: the two fields that have no default, and each of
    /// the two that do.
    fn registrations() -> Vec<Registration> {
        let base = Registration::new(name("notes"), vault_roots().remove(1));
        vec![
            base.clone(),
            base.clone().with_schema_source(schema_sources().remove(0)),
            base.clone().with_poll_backend(PollBackend::Poll),
            base.with_schema_source(schema_sources().remove(0))
                .with_poll_backend(PollBackend::Poll),
        ]
    }

    /// The refusal a parked entry publishes.
    fn park() -> ErrorEnvelope {
        ErrorEnvelope::new(
            "this vault's entry is parked",
            ErrorDetail::entry_untrusted(UntrustedReason::environmental_refusal(
                "the disk is full",
            )),
        )
    }

    /// Every published answer an entry carries: a trust state, or the park it is
    /// held under.
    fn publisheds() -> Vec<Published> {
        let mut publisheds: Vec<Published> =
            trust_states().into_iter().map(Published::state).collect();
        publisheds.push(Published::parked(park()));
        publisheds
    }

    /// Every fingerprint pair: a vault with a config file, and one without.
    fn fingerprints() -> Vec<Fingerprints> {
        vec![
            Fingerprints::new("schema-1"),
            Fingerprints::new("schema-1").with_config("config-1"),
        ]
    }

    /// Every drift reading, over every failure an unreadable one carries.
    fn drifts() -> Vec<Drift> {
        let mut drifts = vec![Drift::inactive(), Drift::current(), Drift::reload_pending()];
        drifts.extend(control_file_failures().into_iter().map(Drift::unreadable));
        drifts
    }

    /// Every engine status, over every freshness and a coverage a standing one
    /// reports.
    fn engine_statuses() -> Vec<EngineStatus> {
        let mut statuses = vec![
            EngineStatus::off(),
            EngineStatus::preparing(),
            EngineStatus::on(None, None, None),
            EngineStatus::on(Some("the drain refused".to_string()), None, None),
            EngineStatus::on(None, None, Some(EmbeddingCoverage::new(0, 0))),
            EngineStatus::on(None, None, Some(EmbeddingCoverage::new(2, 3))),
            EngineStatus::self_disabled("the slot took itself out of service"),
        ];
        statuses.extend(
            freshnesses()
                .into_iter()
                .map(|freshness| EngineStatus::on(None, Some(freshness), None)),
        );
        statuses
    }

    /// Every advisory the vocabulary holds.
    fn advisories() -> Vec<Advisory> {
        vec![
            Advisory::tmp_fallback_in_use("/home/person/notes/.norn/tmp", true),
            Advisory::tmp_fallback_in_use("/home/person/notes/.norn/tmp", false),
            Advisory::symlink_skipped("/home/person/notes/elsewhere"),
            Advisory::schema_absent(".norn/schema.yaml"),
            Advisory::version_transition(
                "0.1.0+abc",
                "0.2.0+def",
                TransitionDirection::Upgrade,
                vec![PlannedWork::RebuildIndex {
                    reason: "the schema moved".into(),
                }],
            ),
        ]
    }

    /// Every attention reason a roll-up carries.
    fn attentions() -> Vec<Attention> {
        let mut attentions: Vec<Attention> = untrusted_reasons()
            .into_iter()
            .map(|reason| Attention::untrusted(name("notes"), reason))
            .collect();
        attentions.extend(
            reason_codes()
                .into_iter()
                .map(|code| Attention::parked(name("notes"), code)),
        );
        attentions.push(Attention::reads_refusing(
            name("notes"),
            "this coverage mints no read handle",
        ));
        attentions.extend(
            control_file_failures()
                .into_iter()
                .map(|failure| Attention::reload_failed(name("notes"), failure)),
        );
        attentions.push(Attention::reload_pending(name("notes")));
        attentions.push(Attention::audit_unavailable(
            name("notes"),
            norn_wire::AuditTrouble::new(norn_wire::AuditFault::Lost, "gone", "restore it"),
        ));
        attentions.push(Attention::transition_pending(
            name("notes"),
            "0.2.0+def",
            false,
        ));
        attentions.push(Attention::transition_pending(
            name("notes"),
            "0.2.0+def",
            true,
        ));
        attentions.push(Attention::engine_self_disabled(
            name("notes"),
            "the slot took itself out of service",
        ));
        attentions.extend(
            advisories()
                .into_iter()
                .map(|advisory| Attention::advisory(name("notes"), advisory)),
        );
        attentions
    }

    /// One vault's standing, at every published answer, drift and engine status
    /// there is, with and without each optional part.
    fn vault_statuses() -> Vec<VaultStatus> {
        let mut statuses = Vec::new();
        for published in publisheds() {
            statuses.push(VaultStatus::new(
                registrations().remove(0),
                published,
                Drift::current(),
                EngineStatus::off(),
                EngineSection::absent(),
            ));
        }
        for drift in drifts() {
            statuses.push(VaultStatus::new(
                registrations().remove(0),
                Published::state(TrustState::Ready),
                drift,
                EngineStatus::off(),
                EngineSection::absent(),
            ));
        }
        for engine in engine_statuses() {
            for section in engine_sections() {
                statuses.push(VaultStatus::new(
                    registrations().remove(0),
                    Published::state(TrustState::Ready),
                    Drift::current(),
                    engine.clone(),
                    section,
                ));
            }
        }
        for pending in [None, Some(false), Some(true)] {
            statuses.push(
                VaultStatus::new(
                    registrations().remove(0),
                    Published::state(TrustState::Ready),
                    Drift::current(),
                    EngineStatus::off(),
                    EngineSection::absent(),
                )
                .with_transition(VaultTransition::new(
                    Some("0.1.0+abc".to_string()),
                    pending.map(|offline| {
                        PendingTransition::new(
                            Some("0.1.0+abc".to_string()),
                            "0.2.0+def",
                            TransitionDirection::Upgrade,
                            offline,
                            offline,
                        )
                    }),
                )),
            );
        }
        for failure in control_file_failures() {
            statuses.push(
                VaultStatus::new(
                    registrations().remove(0),
                    Published::state(TrustState::Ready),
                    Drift::current(),
                    EngineStatus::off(),
                    EngineSection::absent(),
                )
                .with_fingerprints(fingerprints().remove(1))
                .with_last_reload_failure(failure)
                .with_reads_refusing("this coverage mints no read handle")
                .with_advisories(advisories()),
            );
        }
        statuses
    }

    /// Every resolution a directory reaches.
    fn resolve_reports() -> Vec<ResolveReport> {
        let mut reports: Vec<ResolveReport> = registrations()
            .into_iter()
            .map(ResolveReport::registered)
            .collect();
        reports.push(ResolveReport::none(name("my-notes")));
        reports
    }

    /// Both shapes a status answer takes.
    fn status_reports() -> Vec<StatusReport> {
        let mut reports: Vec<StatusReport> = vault_statuses()
            .into_iter()
            .map(StatusReport::vault)
            .collect();
        reports.push(StatusReport::roll_up(RollUp::of(&[])));
        reports.push(StatusReport::roll_up(RollUp::of(&vault_statuses())));
        reports
    }

    /// Every problem the registry itself carries.
    fn registry_problems() -> Vec<RegistryProblem> {
        vec![
            RegistryProblem::duplicate_root(names([name("notes"), name("vault")])),
            RegistryProblem::shared_schema(names([name("notes"), name("vault")])),
            RegistryProblem::root_unreadable(name("notes"), "the directory cannot be read"),
            RegistryProblem::root_missing(name("notes")),
        ]
    }

    /// Both readings of the registry's own sanity.
    fn registry_sanities() -> Vec<RegistrySanity> {
        vec![
            RegistrySanity::sound(),
            RegistrySanity::problems(registry_problems()).expect("problems that name one"),
        ]
    }

    /// Every part of the control files a reload applies.
    fn reload_outcomes() -> Vec<ReloadOutcome> {
        vec![ReloadOutcome::ConfigOnly, ReloadOutcome::SchemaChanged]
    }

    /// Every change an edit does to a field with a default.
    fn changes() -> Vec<VaultChange<SchemaSource>> {
        vec![
            VaultChange::keep(),
            VaultChange::set(schema_sources().remove(0)),
            VaultChange::clear(),
        ]
    }

    /// Every change an edit does to a field with no default.
    fn replacements() -> Vec<VaultReplace<VaultRoot>> {
        vec![
            VaultReplace::keep(),
            VaultReplace::set(vault_roots().remove(1)),
        ]
    }

    /// A hash of some bytes, spelled from a digest this coverage chose.
    fn content_hash(fill: u8) -> ContentHash {
        ContentHash::from_sha256([fill; 32])
    }

    /// The hash of the empty file, as SHA-256 spells it.
    const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    /// The digest of the empty file, as the 32 bytes SHA-256 produces.
    fn empty_sha256_digest() -> [u8; 32] {
        let mut digest = [0u8; 32];
        for (index, byte) in digest.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&EMPTY_SHA256[index * 2..index * 2 + 2], 16)
                .expect("a hex byte");
        }
        digest
    }

    /// The wire spelling of the hash `content_hash(fill)` builds.
    fn hash_text(fill: u8) -> String {
        format!("sha256:{}", format!("{fill:02x}").repeat(32))
    }

    fn operation_id(text: &str) -> OperationId {
        OperationId::new(text).expect("a legal operation id")
    }

    /// The identity of the root every plan here is made against.
    fn a_root() -> RootIdentity {
        RootIdentity::from_device_and_inode(66_306, 2)
    }

    /// The predicate list a `where` target here matches by.
    fn drafts() -> Vec<Predicate> {
        vec![Predicate::equal_to("status", "draft")]
    }

    /// Every kind an operation is authored in, one each; the frontmatter kinds
    /// name their documents by path and by predicate list between them.
    fn operation_kinds() -> Vec<OperationKind> {
        vec![
            OperationKind::create_document(path("notes/new.md"), "# New\n"),
            OperationKind::create_by_rule(
                Some("meeting".to_string()),
                variables(&[("project", "norn")]),
                a_value_map(),
                Some("Agenda.\n".to_string()),
            ),
            OperationKind::str_replace(path("notes/a.md"), "draft", "final"),
            OperationKind::move_document(path("notes/a.md"), path("archive/a.md")),
            OperationKind::delete_document(path("notes/b.md")),
            OperationKind::move_folder(folder("notes"), folder("archive/notes")),
            OperationKind::rewrite_link(path("notes/c.md"), LinkFamily::Wikilink, "a", "archive/a"),
            OperationKind::rewrite_anchor(
                path("notes/c.md"),
                LinkFamily::Wikilink,
                "a",
                "Old",
                "New",
            ),
            OperationKind::rewrite_tag(path("notes/c.md"), "work", "Place"),
            OperationKind::rewrite_wikilink(target("a"), target("archive/a")),
            OperationKind::set_frontmatter(
                WriteTarget::path(path("notes/a.md")),
                "status",
                AuthoredValue::string("done"),
            ),
            OperationKind::remove_frontmatter(WriteTarget::matching(drafts()), "due"),
            OperationKind::rename_frontmatter(
                WriteTarget::path(path("notes/a.md")),
                "due_date",
                "due",
            ),
            OperationKind::push_frontmatter(
                WriteTarget::path(path("notes/a.md")),
                "tags",
                AuthoredValue::string("project"),
            ),
            OperationKind::pop_frontmatter(
                WriteTarget::matching(drafts()),
                "tags",
                AuthoredValue::string("stale"),
            ),
            OperationKind::replace_body(path("notes/a.md"), "Body.\n"),
            OperationKind::replace_section(path("notes/a.md"), "Notes", "New notes.\n"),
            OperationKind::append_to_section(path("notes/a.md"), "Log", "- done\n"),
            OperationKind::delete_section(path("notes/a.md"), "Scratch"),
            OperationKind::insert_before_heading(path("notes/a.md"), "Notes", "Intro.\n"),
            OperationKind::insert_after_heading(path("notes/a.md"), "Notes", "First.\n"),
            OperationKind::write_control_file(ControlFile::Schema, "version: 1\n"),
        ]
    }

    /// The variables `entries` names, in the order given.
    fn variables(entries: &[(&str, &str)]) -> Variables {
        Variables::new(
            entries
                .iter()
                .map(|(name, value)| ((*name).to_string(), (*value).to_string())),
        )
        .expect("variables each named once")
    }

    /// Frontmatter field values with a nested map and list, in a written order.
    fn a_value_map() -> ValueMap {
        ValueMap::new([
            ("status".to_string(), AuthoredValue::string("draft")),
            (
                "owner".to_string(),
                AuthoredValue::map([
                    ("name".to_string(), AuthoredValue::string("drew")),
                    (
                        "tags".to_string(),
                        AuthoredValue::list([
                            AuthoredValue::string("a"),
                            AuthoredValue::string("b"),
                        ]),
                    ),
                ])
                .expect("a map of distinct keys"),
            ),
        ])
        .expect("a map of distinct keys")
    }

    /// Every condition an author writes on an operation, the expected value
    /// both present and absent.
    fn author_conditions() -> Vec<AuthorCondition> {
        vec![
            AuthorCondition::content_hash(path("notes/a.md"), content_hash(0xab)),
            AuthorCondition::expected_value(
                path("notes/a.md"),
                "status",
                ExpectedField::present(AuthoredValue::string("draft")),
            ),
            AuthorCondition::expected_value(path("notes/a.md"), "owner", ExpectedField::absent()),
            AuthorCondition::match_set(
                AuthorMatch::fields(vec![FieldEquals::new("id", "T-41")]),
                vec![path("notes/a.md")],
            ),
            AuthorCondition::match_set(AuthorMatch::stem("T-41"), Vec::new()),
            AuthorCondition::match_set(
                AuthorMatch::created_stem(Some(operation_id("new-task"))),
                Vec::new(),
            ),
            AuthorCondition::match_set(AuthorMatch::created_stem(None), Vec::new()),
        ]
    }

    /// The link `[[a]]` in `notes/c.md`.
    fn a_link_key() -> LinkKey {
        LinkKey::new(path("notes/c.md"), LinkFamily::Wikilink, "a")
    }

    /// Every condition a resolved plan carries: a file's content, and an entry of
    /// the resolution change set over every resolution on each side.
    fn plan_conditions() -> Vec<PlanCondition> {
        vec![
            PlanCondition::content_hash(path("notes/c.md"), content_hash(0xcd)),
            PlanCondition::link_resolution(
                a_link_key(),
                Resolves::one(path("notes/a.md")),
                Resolves::none(),
            ),
            PlanCondition::link_resolution(
                LinkKey::new(path("notes/d.md"), LinkFamily::Markdown, "vault://notes/a"),
                Resolves::several(),
                Resolves::one(path("archive/a.md")),
            ),
            PlanCondition::address_resolution(a_link_key(), Resolves::one(path("archive/a.md"))),
            PlanCondition::address_resolution(
                LinkKey::new(path("notes/d.md"), LinkFamily::Markdown, "missing.md"),
                Resolves::none(),
            ),
            PlanCondition::match_set(
                PlanMatch::fields(vec![FieldEquals::new("id", "T-41")]),
                vec![path("notes/a.md")],
            ),
            PlanCondition::match_set(PlanMatch::stem("T-41"), Vec::new()),
        ]
    }

    /// Every state a side of a transition holds.
    fn file_states() -> Vec<FileState> {
        vec![
            FileState::absent(),
            FileState::present(content_hash(0x01)),
            FileState::quarantined(content_hash(0x02)),
        ]
    }

    /// The link cascade a move of `notes/a.md` to `archive/a.md` carries: one
    /// rewrite per document holding a link to it.
    fn a_cascade() -> Vec<LinkRewrite> {
        vec![
            LinkRewrite::new(path("notes/c.md"), LinkFamily::Wikilink, "a", "archive/a"),
            LinkRewrite::new(
                path("notes/d.md"),
                LinkFamily::Markdown,
                "a.md",
                "../archive/a.md",
            ),
        ]
    }

    /// Every kind bare, a move carrying its cascade, and one operation carrying
    /// every part an author writes.
    fn operations() -> Vec<Operation> {
        let mut operations: Vec<Operation> =
            operation_kinds().into_iter().map(Operation::new).collect();
        operations.push(
            Operation::new(OperationKind::move_document(
                path("notes/a.md"),
                path("archive/a.md"),
            ))
            .with_cascade(a_cascade()),
        );
        operations.push(
            Operation::new(OperationKind::str_replace(
                path("notes/a.md"),
                "draft",
                "final",
            ))
            .with_id(operation_id("edit-a"))
            .with_requires(vec![operation_id("make-b")])
            .with_footnote("marks it final")
            .with_conditions(author_conditions()),
        );
        operations
    }

    fn a_transition() -> Transition {
        Transition::new(
            path("notes/a.md"),
            FileState::present(content_hash(0xab)),
            FileState::present(content_hash(0x01)),
        )
    }

    /// The cursor a repair batch continues by.
    fn a_repair_cursor() -> Cursor {
        Cursor::new(
            Snapshot::new("epoch-1", 7, None, None),
            CursorKey::repair_document("notes/z.md"),
        )
    }

    /// A value head of `text`, as a fixture's finding holds it.
    fn a_value(text: &str) -> ValueHead {
        ValueHead::of(text, value_hash())
    }

    /// A repair's provenance carrying one of everything it can carry: a citation
    /// of two findings, one skip for each detail a skip can hold, and the facts of
    /// a first batch that leaves more.
    fn a_provenance() -> Provenance {
        let two_documents = head([candidate("notes/a"), candidate("notes/b")], 2);
        let two_values = ValueCandidateHead::new(
            [
                ValueCandidate::new(a_value("done")).by_rule("closed-status"),
                ValueCandidate::new(a_value("closed")),
            ],
            2,
        )
        .expect("a head no larger than its total");
        let two_fields = RequiredFieldHead::new(
            [
                RequiredField::new("owner").with_default(a_value("unassigned")),
                RequiredField::new("due"),
            ],
            3,
        )
        .expect("a head no larger than its total");
        Provenance::new(
            7,
            vec![
                SkippedFinding::new(42, SkipReason::AmbiguousLink)
                    .at(path("notes/e.md"), FindingKind::Ambiguous)
                    .with_link("a#Goals")
                    .with_candidates(SkippedCandidates::documents(two_documents))
                    .with_note("the target names two documents"),
                SkippedFinding::new(43, SkipReason::Tie)
                    .at(path("notes/a.md"), FindingKind::NotOneOf)
                    .with_field("status")
                    .with_value(a_value("someday"))
                    .with_candidates(SkippedCandidates::values(two_values)),
                SkippedFinding::new(44, SkipReason::BelowThreshold)
                    .with_proposed(Operation::new(OperationKind::str_replace(
                        path("notes/a.md"),
                        "draft",
                        "final",
                    )))
                    .with_note("a guess"),
                SkippedFinding::new(45, SkipReason::BringsInRequiredFields)
                    .with_required_fields(two_fields),
                SkippedFinding::new(46, SkipReason::NoDeclaredFix)
                    .at(path("notes/a.md"), FindingKind::WrongTargetType)
                    .with_field("project")
                    .with_link("projects/x"),
                SkippedFinding::new(47, SkipReason::NoDeclaredFix)
                    .at(path("notes/a.md"), FindingKind::UndeclaredTag)
                    .with_tag("draft"),
                // As a plan saved before a skip said what it is about.
                SkippedFinding::new(48, SkipReason::NoDeclaredFix),
            ],
        )
        .with_citations(vec![
            Citation::new(
                operation_id("repair-1"),
                vec![
                    CitedFinding::new(40, Confidence::Declared),
                    CitedFinding::new(41, Confidence::Suggested)
                        .with_value(a_value("someday"))
                        .with_notes(vec!["closest closed-set member".to_string()]),
                ],
            ),
            Citation::new(
                operation_id("repair-2"),
                vec![CitedFinding::new(39, Confidence::Derived)],
            ),
        ])
        .with_remaining(12)
        .continued_by(a_repair_cursor())
    }

    /// A resolved plan carrying one of everything it can carry.
    fn a_resolved_plan() -> ResolvedPlan {
        ResolvedPlan::new(
            VaultAddress::name(name("notes")),
            a_root(),
            vec![Operation::new(OperationKind::str_replace(
                path("notes/a.md"),
                "draft",
                "final",
            ))],
            vec![a_transition()],
            plan_conditions(),
        )
        .with_provenance(a_provenance())
        .with_footnote("finish the draft")
    }

    /// The fewest parts a resolved plan is written with.
    pub(crate) fn a_bare_resolved_plan() -> ResolvedPlan {
        ResolvedPlan::new(
            VaultAddress::name(name("notes")),
            a_root(),
            vec![Operation::new(OperationKind::delete_document(path(
                "notes/b.md",
            )))],
            vec![Transition::new(
                path("notes/b.md"),
                FileState::present(content_hash(0x02)),
                FileState::absent(),
            )],
            Vec::new(),
        )
    }

    fn an_authored_plan() -> AuthoredPlan {
        AuthoredPlan::new(VaultAddress::name(name("notes")), operations())
    }

    /// Both documents a caller holds, each bare and each carrying every part.
    fn plan_documents() -> Vec<PlanDocument> {
        vec![
            PlanDocument::operations(an_authored_plan()),
            PlanDocument::operations(an_authored_plan().with_footnote("tidy the notes")),
            PlanDocument::resolved(a_bare_resolved_plan()),
            PlanDocument::resolved(a_resolved_plan()),
        ]
    }

    /// The pinned bytes of `a_resolved_plan`, without the document's tag.
    fn resolved_plan_json() -> String {
        format!(
            concat!(
                r#"{{"plan":"resolved","vault":{{"by":"name","name":"notes"}},"root":"00000000000103020000000000000002","#,
                r#""operations":[{{"kind":"str_replace","fields":{{"path":"notes/a.md","old_str":"draft","new_str":"final"}}}}],"#,
                r#""transitions":[{{"path":"notes/a.md","before":{{"state":"present","hash":"{ab}"}},"#,
                r#""after":{{"state":"present","hash":"{one}"}}}}],"#,
                r#""conditions":[{{"condition":"content_hash","path":"notes/c.md","hash":"{cd}"}},"#,
                r#"{{"condition":"link_resolution","link":{{"holder":"notes/c.md","syntax":"wikilink","address":"a"}},"#,
                r#""before":{{"resolves":"one","path":"notes/a.md"}},"after":{{"resolves":"none"}}}},"#,
                r#"{{"condition":"link_resolution","link":{{"holder":"notes/d.md","syntax":"markdown","address":"vault://notes/a"}},"#,
                r#""before":{{"resolves":"several"}},"after":{{"resolves":"one","path":"archive/a.md"}}}},"#,
                r#"{{"condition":"address_resolution","link":{{"holder":"notes/c.md","syntax":"wikilink","address":"a"}},"#,
                r#""after":{{"resolves":"one","path":"archive/a.md"}}}},"#,
                r#"{{"condition":"address_resolution","link":{{"holder":"notes/d.md","syntax":"markdown","address":"missing.md"}},"#,
                r#""after":{{"resolves":"none"}}}}],"#,
                r#""provenance":{{"finding_generation":7,"citations":["#,
                r#"{{"operation":"repair-1","findings":[{{"finding":40,"confidence":"declared"}},"#,
                r#"{{"finding":41,"value":{{"text":"someday","byte_length":7,"hash":"{seven}"}},"confidence":"suggested","notes":["closest closed-set member"]}}]}},"#,
                r#"{{"operation":"repair-2","findings":[{{"finding":39,"confidence":"derived"}}]}}],"#,
                r#""skipped":[{{"finding":42,"reason":"ambiguous_link","path":"notes/e.md","kind":"link/ambiguous","link":"a#Goals","candidates":{{"of":"documents","head":{{"candidates":[{{"path":"notes/a.md","suffix":"notes/a"}},{{"path":"notes/b.md","suffix":"notes/b"}}],"total":2}}}},"note":"the target names two documents"}},"#,
                r#"{{"finding":43,"reason":"tie","path":"notes/a.md","kind":"field/not-one-of","field":"status","value":{{"text":"someday","byte_length":7,"hash":"{seven}"}},"candidates":{{"of":"values","head":{{"candidates":[{{"value":{{"text":"done","byte_length":4,"hash":"{seven}"}},"rule":"closed-status"}},{{"value":{{"text":"closed","byte_length":6,"hash":"{seven}"}}}}],"total":2}}}}}},"#,
                r#"{{"finding":44,"reason":"below_threshold","proposed":{{"kind":"str_replace","fields":{{"path":"notes/a.md","old_str":"draft","new_str":"final"}}}},"note":"a guess"}},"#,
                r#"{{"finding":45,"reason":"brings_in_required_fields","required_fields":{{"fields":[{{"field":"owner","default":{{"text":"unassigned","byte_length":10,"hash":"{seven}"}}}},{{"field":"due"}}],"total":3}}}},"#,
                r#"{{"finding":46,"reason":"no_declared_fix","path":"notes/a.md","kind":"field/wrong-target-type","field":"project","link":"projects/x"}},"#,
                r#"{{"finding":47,"reason":"no_declared_fix","path":"notes/a.md","kind":"document/undeclared-tag","tag":"draft"}},"#,
                r#"{{"finding":48,"reason":"no_declared_fix"}}],"#,
                r#""remaining":12,"cursor":"{cursor}"}},"#,
                r#""footnote":"finish the draft"}}"#
            ),
            ab = hash_text(0xab),
            one = hash_text(0x01),
            cd = hash_text(0xcd),
            seven = hash_text(0x07),
            cursor = serde_json::from_str::<String>(&wire(&a_repair_cursor()))
                .expect("a cursor is a string"),
        )
    }

    /// Insert an unknown key into the object `pointer` names inside `document`.
    fn with_surprise(document: &serde_json::Value, pointer: &str) -> String {
        let mut edited = document.clone();
        edited
            .pointer_mut(pointer)
            .and_then(serde_json::Value::as_object_mut)
            .unwrap_or_else(|| panic!("{pointer} names no object in {document}"))
            .insert("surprise".to_string(), serde_json::Value::Bool(true));
        edited.to_string()
    }

    /// `json` with its one occurrence of `find` replaced by `with`.
    pub(crate) fn spliced(json: &str, find: &str, with: &str) -> String {
        assert_eq!(
            json.matches(find).count(),
            1,
            "`{find}` does not occur exactly once in {json}"
        );
        json.replacen(find, with, 1)
    }

    /// Every place a resolved plan is read: alone, as a document, as a request's
    /// plan, inside a report and inside a refusal's detail. Each reading's
    /// refusal, or `None` where it read.
    fn every_reading_of_a_resolved_plan(plan: &str) -> Vec<(&'static str, Option<String>)> {
        fn refusal<T: DeserializeOwned>(json: &str) -> Option<String> {
            serde_json::from_str::<T>(json)
                .err()
                .map(|error| error.to_string())
        }
        vec![
            ("the plan alone", refusal::<ResolvedPlan>(plan)),
            ("a document", refusal::<PlanDocument>(plan)),
            (
                "a request",
                refusal::<ApplyParams>(&format!(r#"{{"mode":"apply","plan":{plan}}}"#)),
            ),
            (
                "a report",
                refusal::<ApplyReport>(&format!(
                    r#"{{"outcome":"previewed","plan":{plan},"forecast":{}}}"#,
                    wire(&a_forecast())
                )),
            ),
            (
                "a detail",
                refusal::<ErrorDetail>(&format!(
                    r#"{{"code":"host/apply-outcome-unknown","plan":{plan}}}"#
                )),
            ),
        ]
    }

    fn folder(text: &str) -> FolderPath {
        FolderPath::new(text).expect("a legal folder path")
    }

    /// A forecast naming a drifted target, a folder the plan makes and one it
    /// removes.
    fn a_forecast() -> Forecast {
        Forecast::new(
            vec![path("notes/a.md")],
            vec![folder("archive")],
            vec![folder("notes/old")],
        )
    }

    /// A violation of a schema rule: it names its value's head and cites the
    /// rule set [`rule_set_three`].
    fn a_rule_violation() -> SchemaViolation {
        SchemaViolation::new(
            path("notes/a.md"),
            FindingKind::NotOneOf,
            Some("status".to_string()),
            "a field holds a value outside the values its rules allow",
        )
        .with_value(ValueHead::of("someday", value_hash()))
        .citing(3)
    }

    /// Every check a refused apply names.
    fn refused_checks() -> Vec<RefusedCheck> {
        vec![
            RefusedCheck::drifted(path("notes/a.md"), FileState::present(content_hash(0x0f))),
            RefusedCheck::drifted(path("notes/b.md"), FileState::absent()),
            RefusedCheck::condition_failed(PlanCondition::content_hash(
                path("notes/c.md"),
                content_hash(0xcd),
            )),
            RefusedCheck::condition_unrecorded(PlanCondition::link_resolution(
                a_link_key(),
                Resolves::one(path("notes/a.md")),
                Resolves::several(),
            )),
            RefusedCheck::violation(SchemaViolation::new(
                path("notes/a.md"),
                FindingKind::UndeclaredTag,
                Some("draft".to_string()),
                "the tag `draft` is not declared",
            )),
            RefusedCheck::violation(SchemaViolation::new(
                path("notes/a.md"),
                FindingKind::FrontmatterUnreadable,
                None,
                "the frontmatter does not parse",
            )),
            RefusedCheck::violation(a_rule_violation()),
            RefusedCheck::name_taken(path("notes/new.md")),
            RefusedCheck::match_set_differs(
                PlanMatch::stem("T-41"),
                &BTreeSet::from([path("notes/a.md")]),
                &BTreeSet::from([path("notes/b.md")]),
            ),
            RefusedCheck::match_set_unknown(
                PlanMatch::fields(vec![FieldEquals::new("idd", "T-41")]),
                &BTreeSet::new(),
                "the vault knows no such field",
            ),
        ]
    }

    /// Every reason an operation is left unresolved.
    fn unresolved_reasons() -> Vec<UnresolvedReason> {
        vec![
            UnresolvedReason::part_landed(),
            UnresolvedReason::no_longer_resolves("the text `draft` no longer occurs"),
            UnresolvedReason::requires_unresolved(operation_id("make-b")),
            UnresolvedReason::has_backlinks(vec![path("notes/c.md"), path("notes/d.md")], 3),
            UnresolvedReason::ambiguous_target(
                AmbiguousEnd::Old,
                CandidateHead::new(
                    [
                        Candidate::new(path("notes/a.md"), "notes/a"),
                        Candidate::new(path("archive/a.md"), "archive/a"),
                    ],
                    2,
                )
                .expect("a head"),
            ),
            UnresolvedReason::ambiguous_target(
                AmbiguousEnd::Target,
                CandidateHead::new([Candidate::new(path("notes/b.md"), "notes/b")], 3)
                    .expect("a head"),
            ),
            UnresolvedReason::defaults_conflict(vec![ConflictingDefault::new(
                "status",
                vec![
                    DefaultCandidate::new(AuthoredValue::string("todo"), ["tasks".to_string()]),
                    DefaultCandidate::new(
                        AuthoredValue::string("done"),
                        ["done-tasks".to_string(), "closed".to_string()],
                    ),
                ],
            )]),
            UnresolvedReason::ambiguous_capture(
                "projects",
                "project",
                [
                    BTreeMap::from([("p".to_string(), "a".to_string())]),
                    BTreeMap::from([("p".to_string(), "b".to_string())]),
                ],
            ),
        ]
    }

    /// Every advice a forecast gives about one link.
    fn link_advisories() -> Vec<LinkAdvisory> {
        vec![
            LinkAdvisory::skipped_ambiguous(a_link_key()),
            LinkAdvisory::skipped_unrepresentable(a_link_key()),
            LinkAdvisory::skipped_target_has_twin(a_link_key()),
            LinkAdvisory::skipped_would_corrupt_frontmatter(a_link_key()),
            LinkAdvisory::skipped_not_rewritable(a_link_key()),
            LinkAdvisory::skipped_unplaced(a_link_key()),
            LinkAdvisory::left_broken(a_link_key()),
            LinkAdvisory::made_ambiguous(a_link_key()),
            LinkAdvisory::retargeted(a_link_key()),
        ]
    }

    /// Every cause that stops a publication part-way.
    fn interruption_causes() -> Vec<InterruptionCause> {
        vec![
            InterruptionCause::io_failure("the disk is full"),
            InterruptionCause::name_taken(path("notes/new.md")),
            InterruptionCause::foreign_edit(path("notes/a.md")),
        ]
    }

    /// Every fault a plan's own shape has.
    fn plan_faults() -> Vec<PlanFault> {
        vec![
            PlanFault::ApprovalOnPreview {},
            PlanFault::duplicate_id(operation_id("edit-a"), vec![0, 3]),
            PlanFault::unknown_requirement(2, operation_id("make-z")),
            PlanFault::requires_cycle(vec![1, 2]),
            PlanFault::content_cycle(vec![0, 1]),
            PlanFault::transitions_disagree(vec![path("notes/a.md"), path("notes/b.md")]),
            PlanFault::unexpanded_target(vec![1]),
            PlanFault::unexpanded_rule(vec![3]),
            PlanFault::expanded_target_ordered(vec![2]),
            PlanFault::misplaced_cascade(vec![0]),
            PlanFault::control_file_beside_documents(vec![1]),
            PlanFault::uncreated_stem(1, Some(operation_id("new-task"))),
            PlanFault::uncreated_stem(0, None),
        ]
    }

    fn apply_modes() -> Vec<ApplyMode> {
        vec![ApplyMode::Preview, ApplyMode::Apply]
    }

    fn changeset_outcomes() -> Vec<ChangesetOutcome> {
        vec![ChangesetOutcome::Committed, ChangesetOutcome::Healing]
    }

    fn target_results() -> Vec<TargetResult> {
        vec![TargetResult::Wrote, TargetResult::Found]
    }

    /// Both outcomes an apply answers with.
    fn apply_reports() -> Vec<ApplyReport> {
        let mut reports = vec![
            ApplyReport::previewed(a_resolved_plan(), a_forecast()),
            ApplyReport::applied(
                a_resolved_plan(),
                ChangesetOutcome::Committed,
                vec![
                    AppliedTarget::new(path("notes/a.md"), TargetResult::Wrote),
                    AppliedTarget::new(path("archive/new.md"), TargetResult::Found),
                ],
                vec![folder("archive")],
                vec![folder("notes/old")],
            ),
            ApplyReport::applied(
                a_bare_resolved_plan(),
                ChangesetOutcome::Healing,
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ),
            ApplyReport::previewed(a_resolved_plan(), a_forecast())
                .with_approval(Some(an_approval())),
        ];
        let short = |report: &ApplyReport| {
            report
                .clone()
                .shortened(&review_sources(), vec![file("notes/diagram.png")])
        };
        let shortened: Vec<ApplyReport> = reports.iter().map(short).collect();
        reports.extend(shortened);
        reports.push(ApplyReport::already_applied(an_attempt()));
        reports
    }

    /// An earlier call a stopped host left, with a moved file and one outside
    /// the vault.
    fn an_attempt() -> norn_wire::RecordedAttempt {
        let id = norn_wire::RecordId::from_bytes([1; 16]);
        let root = RootIdentity::from_device_and_inode(7, 42);
        let mut record = norn_wire::AuditRecord::new(
            id,
            (3, norn_wire::UtcTime::from_unix_ms(5)),
            "move",
            "unknown",
            (root, "0.0.0".to_owned(), norn_wire::AuditDetail::Metadata),
        );
        record.settled = Some(norn_wire::UtcTime::from_unix_ms(9));
        record.cause = Some(a_value_map());
        record.folders_made = vec!["archive".to_owned()];
        let mut target = norn_wire::AuditTarget::new(path("archive/new.md"), "move");
        target.earlier_path = Some(path("notes/new.md"));
        target.outside_path = Some("/shared/schema.yaml".to_owned());
        target.before_hash = Some(ContentHash::from_sha256([1; 32]));
        target.result = Some("unknown".to_owned());
        target.observed = Some("planned".to_owned());
        record.targets = vec![target];
        record.into()
    }

    /// **A repeated call is told every file of the first and none of its
    /// hashes**, and what could not be checked names its record where there is
    /// one.
    #[test]
    fn an_earlier_call_is_told_by_its_files() {
        let attempt = serde_json::to_value(an_attempt()).unwrap();
        assert_eq!(
            attempt["files"],
            serde_json::json!([{"path": "archive/new.md", "outside_path": "/shared/schema.yaml",
                "earlier_path": "notes/new.md", "change": "move", "result": "unknown",
                "observed": "planned"}])
        );
        assert_eq!(attempt["record"], "01".repeat(16));
        assert!(attempt.get("ended").is_none(), "{attempt}");
        let id = norn_wire::RecordId::from_bytes([1; 16]);
        for (earlier, written) in [
            (
                norn_wire::EarlierAttempt::recorded(an_attempt()),
                serde_json::json!({"known": "recorded", "attempt": attempt}),
            ),
            (
                norn_wire::EarlierAttempt::unchecked(
                    Some(id),
                    Some(norn_wire::AuditFault::NoSpace),
                    "disk full",
                ),
                serde_json::json!({"known": "unchecked", "record": "01".repeat(16),
                    "cause": "no_space", "detail": "disk full"}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&earlier).unwrap(), written);
            round_trip(&ErrorEnvelope::new(
                "not the plan approved",
                ErrorDetail::approval_refused(FreshPlanning::nothing_to_change(), Some(earlier)),
            ));
        }
    }

    fn an_approval() -> Approval {
        let time = ApprovedTime::new(63_934_567_890_123, -330).expect("a time");
        Approval::of([3; 8], [3; 8], [5; 32], Some(time))
    }

    /// Sources that fill every part of a review a plan here can fill.
    fn review_sources() -> ReviewSources<'static> {
        static FILLED: std::sync::LazyLock<FilledDocuments> = std::sync::LazyLock::new(|| {
            let filled = FilledDocument {
                fields: a_value_map(),
                body: Some("# New\n".to_string()),
            };
            let mut all = FilledDocuments::default();
            all.add(path("notes/new.md"), "# New\n".to_string(), filled);
            all
        });
        ReviewSources {
            worked_out: true,
            filled: &FILLED,
            schema_file: "/shared/schema.yaml",
            config_file: ".norn/config.toml",
        }
    }

    /// A review of every kind of operation and every warning.
    fn a_review() -> Review {
        let mut plan = a_resolved_plan();
        plan.operations = operation_kinds().into_iter().map(Operation::new).collect();
        plan.operations[3].cascade = a_cascade();
        plan.operations[0].id = Some(operation_id("repair-1"));
        let mut forecast =
            a_forecast_of_links().with_forced(vec![a_rule_violation()], vec![rule_set_three()]);
        forecast.landed = vec![path("notes/a.md")];
        forecast.incomplete_link_holders = Some(vec![path("notes/a.md")].into());
        Review::of(&plan, &forecast, &review_sources()).with_approval(Some(an_approval()))
    }

    /// Every answer a fresh planning of an approved request gives.
    fn fresh_plannings() -> Vec<FreshPlanning> {
        let previewed = ApplyReport::previewed(a_resolved_plan(), a_forecast())
            .with_approval(Some(an_approval()));
        let refusal = ErrorEnvelope::new(
            "refused",
            ErrorDetail::plan_invalid(PlanFault::unexpanded_rule(vec![1])),
        );
        vec![
            FreshPlanning::previewed(previewed.clone()),
            FreshPlanning::previewed(previewed.shortened(&review_sources(), Vec::new())),
            FreshPlanning::refused(refusal),
            FreshPlanning::nothing_to_change(),
        ]
    }

    /// **A review and every refusal that carries one read back whole**, and a
    /// short refusal holds a review in place of its plan and forecast.
    #[test]
    fn reviews_and_the_refusals_that_carry_them_round_trip() {
        round_trip(&a_review());
        for fresh in fresh_plannings() {
            round_trip(&ErrorEnvelope::new(
                "not the plan approved",
                ErrorDetail::approval_refused(fresh, None),
            ));
        }
        let full = apply_details().remove(0);
        let short = full.clone().shortened(&review_sources());
        round_trip(&ErrorEnvelope::new("refused", short.clone()));
        let (full, short) = (
            serde_json::to_value(full).unwrap(),
            serde_json::to_value(short).unwrap(),
        );
        assert!(short.get("plan").is_none() && short.get("forecast").is_none());
        assert!(short["review"].get("approval").is_none(), "{short}");
        for kept in ["code", "checks", "rule_sets", "unresolved", "landed"] {
            assert_eq!(short[kept], full[kept], "{kept}");
        }
    }

    /// **Every write request takes `answer` and `approve`, writes neither
    /// where it was not given, and refuses null and any text that is no
    /// approval** — a confirmation whose approval was lost must not read as a
    /// direct write.
    #[test]
    fn every_write_request_takes_an_answer_form_and_an_approval() {
        let plan = serde_json::to_value(a_bare_resolved_plan()).unwrap();
        let requests = [
            (Verb::Apply, serde_json::json!({"plan": plan})),
            (
                Verb::Set,
                serde_json::json!({"path":"a.md","changes":[{"change":"remove","field":"due"}]}),
            ),
            (
                Verb::Edit,
                serde_json::json!({"path":"a.md","edits":[{"edit":"delete_section","heading":"Log"}]}),
            ),
            (Verb::New, serde_json::json!({"path":"a.md","content":"x"})),
            (Verb::Move, serde_json::json!({"from":"a.md","to":"b.md"})),
            (Verb::Delete, serde_json::json!({"path":"a.md"})),
            (
                Verb::RewriteWikilink,
                serde_json::json!({"old":"a","new":"b"}),
            ),
            (Verb::Repair, serde_json::json!({})),
            (Verb::Init, serde_json::json!({})),
            (Verb::VaultMigrate, serde_json::json!({})),
        ];
        fn reread<P: DeserializeOwned + Serialize>(
            request: &serde_json::Value,
        ) -> Option<serde_json::Value> {
            let params: P = serde_json::from_str(&request.to_string()).ok()?;
            Some(serde_json::to_value(params).unwrap())
        }
        for (verb, mut request) in requests {
            let read = match verb {
                Verb::Apply => reread::<ApplyParams>,
                Verb::Set => reread::<SetParams>,
                Verb::Edit => reread::<EditParams>,
                Verb::New => reread::<NewParams>,
                Verb::Move => reread::<MoveParams>,
                Verb::Delete => reread::<DeleteParams>,
                Verb::RewriteWikilink => reread::<RewriteWikilinkParams>,
                Verb::Repair => reread::<RepairParams>,
                Verb::Init => reread::<InitParams>,
                _ => reread::<MigrateParams>,
            };
            request["mode"] = "apply".into();
            if verb != Verb::Apply {
                request["vault"] = serde_json::json!({"by":"name","name":"notes"});
            }
            assert_eq!(read(&request).as_ref(), Some(&request), "{verb}");
            let mut approved = request.clone();
            approved["answer"] = "short".into();
            approved["approve"] = an_approval().as_str().into();
            assert_eq!(read(&approved).as_ref(), Some(&approved), "{verb}");
            // Read under another name, an approval would be lost, and the
            // request would write as one with none.
            for misnamed in ["approval", "Approve", "dry_run"] {
                let mut request = request.clone();
                request[misnamed] = an_approval().as_str().into();
                assert_eq!(read(&request), None, "{verb} dropped `{misnamed}`");
            }
            for (key, wrong) in [
                ("answer", serde_json::Value::Null),
                ("answer", "brief".into()),
                ("approve", serde_json::Value::Null),
                ("approve", "yes".into()),
            ] {
                let mut refused = request.clone();
                refused[key] = wrong;
                assert_eq!(read(&refused), None, "{verb} read {refused}");
            }
        }
    }

    /// **An answer to a write names its record, and one without a record is
    /// the answer an earlier build gave**, so either side can be the older.
    #[test]
    fn a_record_is_added_to_an_answer_and_changes_nothing_else() {
        let id = norn_wire::RecordId::new("00112233445566778899aabbccddeeff").unwrap();
        let why = norn_wire::UnsavedOutcome::new(norn_wire::AuditFault::NoSpace, "disk full");
        for record in [
            norn_wire::ChangeRecord::saved(id.clone()),
            norn_wire::ChangeRecord::unsaved(Some(id), why.clone()),
            norn_wire::ChangeRecord::unsaved(None, why),
        ] {
            let bare = serde_json::to_value(a_park()).unwrap();
            assert!(bare.get("record").is_none(), "{bare}");
            let refused = a_park().with_record(record.clone());
            round_trip(&refused);
            assert_eq!(refused.record(), Some(&record));
            let mut value = serde_json::to_value(&refused).unwrap();
            value.as_object_mut().unwrap().remove("record").unwrap();
            assert_eq!(value, bare);

            let [previewed, applied, ..] = &apply_reports()[..] else {
                panic!("a preview and a write")
            };
            let (previewed, applied) = (previewed.clone(), applied.clone());
            assert_eq!(previewed.clone().with_record(record.clone()), previewed);
            let bare = serde_json::to_value(&applied).unwrap();
            let named = applied.with_record(record);
            round_trip(&named);
            let mut value = serde_json::to_value(&named).unwrap();
            value.as_object_mut().unwrap().remove("record").unwrap();
            assert_eq!(value, bare);
        }
    }

    /// A lifecycle refusal an apply that did not run carries as its cause.
    fn a_park() -> ErrorEnvelope {
        ErrorEnvelope::new(
            "another process maintains this vault",
            ErrorDetail::maintainer_contended(MaintainerIdentity::unknown()),
        )
    }

    /// Every detail an apply's outcome carries, over every payload it can carry.
    fn apply_details() -> Vec<ErrorDetail> {
        let mut details = vec![
            ErrorDetail::plan_refused(
                a_bare_resolved_plan(),
                a_forecast().with_forced(vec![a_rule_violation()], vec![rule_set_three()]),
                refused_checks(),
                vec![rule_set_three()],
                unresolved_reasons()
                    .into_iter()
                    .map(|reason| {
                        UnresolvedOperation::new(
                            Operation::new(OperationKind::str_replace(
                                path("notes/a.md"),
                                "draft",
                                "final",
                            )),
                            reason,
                        )
                    })
                    .collect(),
                vec![path("notes/completed.md")],
            ),
            ErrorDetail::root_changed(a_root(), RootIdentity::from_device_and_inode(66_307, 2)),
            ErrorDetail::write_failed(a_resolved_plan(), "the disk is full", Vec::new()),
            ErrorDetail::apply_not_run(a_park(), None),
            ErrorDetail::apply_not_run(a_park(), Some(a_resolved_plan())),
            ErrorDetail::apply_outcome_unknown(a_resolved_plan()),
        ];
        details.extend(interruption_causes().into_iter().map(|cause| {
            ErrorDetail::plan_interrupted(
                a_resolved_plan(),
                vec![path("notes/a.md")],
                cause,
                vec![a_rule_violation()],
                vec![rule_set_three()],
            )
        }));
        details.extend(plan_faults().into_iter().map(ErrorDetail::plan_invalid));
        details.extend(
            fresh_plannings()
                .into_iter()
                .map(|fresh| ErrorDetail::approval_refused(fresh, None)),
        );
        details
    }

    /// A forecast advising on every link it can and naming a file a folder move
    /// leaves behind.
    fn a_forecast_of_links() -> Forecast {
        a_forecast()
            .with_links(link_advisories())
            .with_left_behind(vec![file("notes/diagram.png")])
    }

    fn file(text: &str) -> FilePath {
        FilePath::new(text).expect("a legal file path")
    }

    /// A value that reads from `json`, or the refusal it reads as.
    fn authored_value(json: &str) -> Result<AuthoredValue, String> {
        serde_json::from_str::<AuthoredValue>(json).map_err(|error| error.to_string())
    }

    fn notes() -> VaultAddress {
        VaultAddress::name(name("notes"))
    }

    /// A `new` request body for `notes`, in preview, carrying `rest` after
    /// `mode`.
    fn new_request(rest: &str) -> String {
        format!(r#"{{"vault":{{"by":"name","name":"notes"}},"mode":"preview",{rest}}}"#)
    }

    /// A sample of `count` documents out of `total`, as the advisories carry one.
    fn a_sample(count: usize, total: u64) -> DocumentPathHead {
        DocumentPathHead::new(
            (0..count).map(|index| path(&format!("notes/n{index}.md"))),
            total,
        )
        .expect("a sample no larger than its total")
    }

    /// One advisory of every kind and every hygiene case, each with the bytes it
    /// is contracted to write.
    fn every_repair_advisory() -> Vec<(RepairAdvisory, &'static str)> {
        vec![
            (
                RepairAdvisory::mixed_types(
                    "priority",
                    vec![
                        TypeUse::new(AdvisoryValueType::String, 7),
                        TypeUse::new(AdvisoryValueType::Integer, 3),
                    ],
                    a_sample(2, 10),
                ),
                r#"{"kind":"mixed_types","key":"priority","types":[{"type":"string","documents":7},{"type":"integer","documents":3}],"sample":{"paths":["notes/n0.md","notes/n1.md"],"total":10}}"#,
            ),
            (
                RepairAdvisory::mixed_shapes(
                    "tags",
                    vec![
                        ShapeUse::new(ContainerKind::Scalar, 4),
                        ShapeUse::new(ContainerKind::Sequence, 9),
                        ShapeUse::new(ContainerKind::Map, 1),
                    ],
                    a_sample(1, 1),
                ),
                r#"{"kind":"mixed_shapes","key":"tags","shapes":[{"shape":"scalar","documents":4},{"shape":"sequence","documents":9},{"shape":"map","documents":1}],"sample":{"paths":["notes/n0.md"],"total":1}}"#,
            ),
            (
                RepairAdvisory::undeclared_uniform(
                    "owner",
                    AdvisoryValueType::Boolean,
                    12,
                    a_sample(5, 12),
                    "owner:\n  type: boolean\n",
                ),
                r#"{"kind":"undeclared_uniform","key":"owner","type":"boolean","documents":12,"sample":{"paths":["notes/n0.md","notes/n1.md","notes/n2.md","notes/n3.md","notes/n4.md"],"total":12},"yaml":"owner:\n  type: boolean\n"}"#,
            ),
            (
                RepairAdvisory::near_duplicate_fields(
                    vec![SpellingUse::new("Due", 2), SpellingUse::new("due", 30)],
                    a_sample(0, 0),
                    "rename: {Due: due}\n",
                ),
                r#"{"kind":"near_duplicate_fields","spellings":[{"key":"Due","documents":2},{"key":"due","documents":30}],"sample":{"paths":[],"total":0},"yaml":"rename: {Due: due}\n"}"#,
            ),
            (
                RepairAdvisory::schema_hygiene(SchemaHygiene::rule_matches_nothing("stale-rule")),
                r#"{"kind":"schema_hygiene","hygiene":{"case":"rule_matches_nothing","rule":"stale-rule"}}"#,
            ),
            (
                RepairAdvisory::schema_hygiene(SchemaHygiene::unused_one_of_value(
                    "status", "status", "someday",
                )),
                r#"{"kind":"schema_hygiene","hygiene":{"case":"unused_one_of_value","rule":"status","field":"status","value":"someday"}}"#,
            ),
            (
                // Given out of order, the rules are written in name order.
                RepairAdvisory::schema_hygiene(SchemaHygiene::empty_combination(
                    ["beta".to_string(), "alpha".to_string()],
                    HygieneConflict::disjoint_placement(),
                )),
                r#"{"kind":"schema_hygiene","hygiene":{"case":"empty_combination","rules":["alpha","beta"],"conflict":{"of":"disjoint_placement"}}}"#,
            ),
            (
                RepairAdvisory::schema_hygiene(SchemaHygiene::empty_combination(
                    ["alpha".to_string(), "beta".to_string()],
                    HygieneConflict::required_and_forbidden("owner"),
                )),
                r#"{"kind":"schema_hygiene","hygiene":{"case":"empty_combination","rules":["alpha","beta"],"conflict":{"of":"required_and_forbidden","field":"owner"}}}"#,
            ),
            (
                RepairAdvisory::schema_hygiene(SchemaHygiene::empty_combination(
                    ["alpha".to_string(), "beta".to_string()],
                    HygieneConflict::empty_one_of("status"),
                )),
                r#"{"kind":"schema_hygiene","hygiene":{"case":"empty_combination","rules":["alpha","beta"],"conflict":{"of":"empty_one_of","field":"status"}}}"#,
            ),
        ]
    }

    /// Every test vector holds the exact variant set advertised by its JSON Schema.
    #[test]
    fn every_vocabulary_vector_matches_schema_advertised_variants() {
        // every_vector_here_holds_the_members_the_schema_advertises
        {
            assert_eq!(
                untrusted_reasons()
                    .iter()
                    .map(|reason| tag_string(reason, "kind"))
                    .collect::<BTreeSet<_>>(),
                advertised::<UntrustedReason>(Some("kind")),
                "the reasons built here are not the reasons the vocabulary holds"
            );
            assert_eq!(
                reason_codes()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<ReasonCode>(None),
                "the codes built here are not the codes the vocabulary holds"
            );
            assert_eq!(
                watcher_loss_causes()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<WatcherLossCause>(None),
                "the causes built here are not the causes the vocabulary holds"
            );
            assert_eq!(
                warming_phases()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<WarmingPhase>(None),
                "the phases built here are not the phases the vocabulary holds"
            );
            assert_eq!(
                trust_states()
                    .iter()
                    .map(|state| tag_string(state, "state"))
                    .collect::<BTreeSet<_>>(),
                advertised::<TrustState>(Some("state")),
                "the states built here are not the states the vocabulary holds"
            );
            assert_eq!(
                error_details()
                    .iter()
                    .map(|detail| tag_string(detail, "code"))
                    .collect::<BTreeSet<_>>(),
                advertised::<ErrorDetail>(Some("code")),
                "the details built here are not the details the vocabulary holds"
            );
            assert_eq!(
                not_ready_states()
                    .iter()
                    .map(|state| tag_string(state, "state"))
                    .collect::<BTreeSet<_>>(),
                advertised::<NotReady>(Some("state")),
                "the not-ready states built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                reload_failures()
                    .iter()
                    .map(|failure| tag_string(failure, "kind"))
                    .collect::<BTreeSet<_>>(),
                advertised::<ReloadFailure>(Some("kind")),
                "the reload failures built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                rungs().iter().map(flat_string).collect::<BTreeSet<_>>(),
                advertised::<Rung>(None),
                "the rungs built here are not the rungs the vocabulary holds"
            );
            assert_eq!(
                freshnesses()
                    .iter()
                    .map(|freshness| tag_string(freshness, "state"))
                    .collect::<BTreeSet<_>>(),
                advertised::<Freshness>(Some("state")),
                "the freshnesses built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                engine_sections()
                    .iter()
                    .map(|section| tag_string(section, "state"))
                    .collect::<BTreeSet<_>>(),
                advertised::<EngineSection>(Some("state")),
                "the sections built here are not the sections the vocabulary holds"
            );
            assert_eq!(
                unsatisfied_parts()
                    .iter()
                    .map(|part| tag_string(part, "part"))
                    .collect::<BTreeSet<_>>(),
                advertised::<Unsatisfied>(Some("part")),
                "the parts built here are not the parts the vocabulary holds"
            );
            assert_eq!(
                rung_selections()
                    .iter()
                    .map(|selection| tag_string(selection, "select"))
                    .collect::<BTreeSet<_>>(),
                advertised::<RungSelection>(Some("select")),
                "the selections built here are not the selections the vocabulary holds"
            );
            assert_eq!(
                answer_advisories()
                    .iter()
                    .map(|advisory| tag_string(advisory, "advisory"))
                    .collect::<BTreeSet<_>>(),
                advertised::<AnswerAdvisory>(Some("advisory")),
                "the advisories built here are not the advisories the vocabulary holds"
            );
            assert_eq!(
                cursor_keys()
                    .iter()
                    .map(|key| tag_string(key, "row"))
                    .collect::<BTreeSet<_>>(),
                advertised::<CursorKey>(Some("row")),
                "the keys built here are not the keys the vocabulary holds"
            );
            assert_eq!(
                facet_kinds()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<FacetKind>(None),
                "the facet kinds built here are not the kinds the vocabulary holds"
            );
            assert_eq!(
                movements().iter().map(flat_string).collect::<BTreeSet<_>>(),
                advertised::<Moved>(None),
                "the movements built here are not the movements the vocabulary holds"
            );
            assert_eq!(
                predicates()
                    .iter()
                    .map(|predicate| tag_string(predicate, "op"))
                    .collect::<BTreeSet<_>>(),
                advertised::<Predicate>(Some("op")),
                "the parts built here are not the parts the vocabulary holds"
            );
            assert_eq!(
                verbs().iter().map(flat_string).collect::<BTreeSet<_>>(),
                advertised::<Verb>(None),
                "the verbs built here are not the verbs the registry holds"
            );
            assert_eq!(
                request_scopes()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<RequestScope>(None),
                "the scopes built here are not the scopes the vocabulary holds"
            );
            assert_eq!(
                addressings()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<Addressing>(None),
                "the addressings built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                rung_reports()
                    .iter()
                    .map(|report| tag_string(report, "rung"))
                    .collect::<BTreeSet<_>>(),
                advertised::<RungReport>(Some("rung")),
                "the rung reports built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                poll_backends()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<PollBackend>(None),
                "the backends built here are not the backends the vocabulary holds"
            );
            assert_eq!(
                vault_addresses()
                    .iter()
                    .map(|address| tag_string(address, "by"))
                    .collect::<BTreeSet<_>>(),
                advertised::<VaultAddress>(Some("by")),
                "the addresses built here are not the addresses the vocabulary holds"
            );
            assert_eq!(
                columns()
                    .iter()
                    .map(|column| tag_string(column, "col"))
                    .collect::<BTreeSet<_>>(),
                advertised::<Column>(Some("col")),
                "the columns built here are not the columns the vocabulary holds"
            );
            assert_eq!(
                publisheds()
                    .iter()
                    .map(|published| tag_string(published, "answer"))
                    .collect::<BTreeSet<_>>(),
                advertised::<Published>(Some("answer")),
                "the published answers built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                drifts()
                    .iter()
                    .map(|drift| tag_string(drift, "state"))
                    .collect::<BTreeSet<_>>(),
                advertised::<Drift>(Some("state")),
                "the drifts built here are not the drifts the vocabulary holds"
            );
            assert_eq!(
                engine_statuses()
                    .iter()
                    .map(|engine| tag_string(engine, "state"))
                    .collect::<BTreeSet<_>>(),
                advertised::<EngineStatus>(Some("state")),
                "the engine statuses built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                advisories()
                    .iter()
                    .map(|advisory| tag_string(advisory, "kind"))
                    .collect::<BTreeSet<_>>(),
                advertised::<Advisory>(Some("kind")),
                "the advisories built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                attentions()
                    .iter()
                    .map(|attention| tag_string(attention, "attention"))
                    .collect::<BTreeSet<_>>(),
                advertised::<Attention>(Some("attention")),
                "the attention reasons built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                resolve_reports()
                    .iter()
                    .map(|report| tag_string(report, "outcome"))
                    .collect::<BTreeSet<_>>(),
                advertised::<ResolveReport>(Some("outcome")),
                "the resolutions built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                status_reports()
                    .iter()
                    .map(|report| tag_string(report, "shape"))
                    .collect::<BTreeSet<_>>(),
                advertised::<StatusReport>(Some("shape")),
                "the status reports built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                registry_problems()
                    .iter()
                    .map(|problem| tag_string(problem, "problem"))
                    .collect::<BTreeSet<_>>(),
                advertised::<RegistryProblem>(Some("problem")),
                "the registry problems built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                registry_sanities()
                    .iter()
                    .map(|sanity| tag_string(sanity, "state"))
                    .collect::<BTreeSet<_>>(),
                advertised::<RegistrySanity>(Some("state")),
                "the sanity readings built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                reload_outcomes()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<ReloadOutcome>(None),
                "the reload outcomes built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                changes()
                    .iter()
                    .map(|change| tag_string(change, "change"))
                    .collect::<BTreeSet<_>>(),
                advertised::<VaultChange<SchemaSource>>(Some("change")),
                "the changes built here are not the changes the vocabulary holds"
            );
            assert_eq!(
                replacements()
                    .iter()
                    .map(|replacement| tag_string(replacement, "change"))
                    .collect::<BTreeSet<_>>(),
                advertised::<VaultReplace<VaultRoot>>(Some("change")),
                "the replacements built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                link_healths()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<LinkHealth>(None),
                "the healths built here are not the healths the vocabulary holds"
            );
            assert_eq!(
                link_families()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<LinkFamily>(None),
                "the families built here are not the families the vocabulary holds"
            );
            assert_eq!(
                tag_sources()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<TagSource>(None),
                "the tag sources built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                field_values()
                    .iter()
                    .map(|value| tag_string(value, "kind"))
                    .collect::<BTreeSet<_>>(),
                advertised::<FieldValue>(Some("kind")),
                "the field values built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                hints()
                    .iter()
                    .map(|hint| tag_string(hint, "hint"))
                    .collect::<BTreeSet<_>>(),
                advertised::<Hint>(Some("hint")),
                "the hints built here are not the hints the vocabulary holds"
            );
            assert_eq!(
                collection_selectors()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<CollectionSelector>(None),
                "the selectors built here are not the selectors the vocabulary holds"
            );
            assert_eq!(
                collection_pages()
                    .iter()
                    .map(|page| tag_string(page, "of"))
                    .collect::<BTreeSet<_>>(),
                advertised::<CollectionPage>(Some("of")),
                "the collection pages built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                get_reports()
                    .iter()
                    .map(|report| tag_string(report, "shape"))
                    .collect::<BTreeSet<_>>(),
                advertised::<GetReport>(Some("shape")),
                "the get reports built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                validate_reports()
                    .iter()
                    .map(|report| tag_string(report, "shape"))
                    .collect::<BTreeSet<_>>(),
                advertised::<ValidateReport>(Some("shape")),
                "the validate reports built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                sort_keys()
                    .iter()
                    .map(|key| tag_string(key, "by"))
                    .collect::<BTreeSet<_>>(),
                advertised::<SortKey>(Some("by")),
                "the sort keys built here are not the keys the vocabulary holds"
            );
            assert_eq!(
                directions()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<Direction>(None),
                "the directions built here are not the directions the vocabulary holds"
            );
            assert_eq!(
                group_keys()
                    .iter()
                    .map(|key| tag_string(key, "by"))
                    .collect::<BTreeSet<_>>(),
                advertised::<GroupKey>(Some("by")),
                "the group keys built here are not the keys the vocabulary holds"
            );
            assert_eq!(
                group_entries()
                    .iter()
                    .map(|entry| tag_string(entry, "kind"))
                    .collect::<BTreeSet<_>>(),
                advertised::<GroupEntry>(Some("kind")),
                "the group entries built here are not the ones the vocabulary holds"
            );
            assert_eq!(
                field_types()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<FieldType>(None),
                "the field types built here are not the types the vocabulary holds"
            );
            assert_eq!(
                container_kinds()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<ContainerKind>(None),
                "the containers built here are not the containers the vocabulary holds"
            );
            for container in container_kinds() {
                assert_eq!(
                    container.as_str(),
                    flat_string(&container),
                    "a container names itself otherwise than the wire writes it"
                );
            }
            assert_eq!(
                path_rule_kinds()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<PathRuleKind>(None),
                "the path rules built here are not the rules the vocabulary holds"
            );
            assert_eq!(
                facets()
                    .iter()
                    .map(|facet| tag_string(facet, "facet"))
                    .collect::<BTreeSet<_>>(),
                advertised::<Facet>(Some("facet")),
                "the facets built here are not the facets the vocabulary holds"
            );
            assert_eq!(
                tag_stances()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<TagStance>(None),
                "the stances built here are not the stances the vocabulary holds"
            );
        }
        // every_plan_vector_here_holds_the_members_the_schema_advertises
        {
            fn tags<T: Serialize>(values: &[T], tag: &str) -> BTreeSet<String> {
                values.iter().map(|value| tag_string(value, tag)).collect()
            }
            assert_eq!(
                tags(&operation_kinds(), "kind"),
                advertised::<OperationKind>(Some("kind"))
            );
            assert_eq!(
                tags(&author_conditions(), "condition"),
                advertised::<AuthorCondition>(Some("condition"))
            );
            assert_eq!(
                tags(&plan_conditions(), "condition"),
                advertised::<PlanCondition>(Some("condition"))
            );
            assert_eq!(
                tags(&file_states(), "state"),
                advertised::<FileState>(Some("state"))
            );
            let own_tag = |schema: serde_json::Value| -> String {
                schema["properties"]["plan"]["const"]
                    .as_str()
                    .unwrap_or_else(|| panic!("a plan advertises no `plan` tag: {schema}"))
                    .to_owned()
            };
            assert_eq!(
                tags(&plan_documents(), "plan"),
                [
                    own_tag(
                        serde_json::to_value(schemars::schema_for!(AuthoredPlan))
                            .expect("a schema")
                    ),
                    own_tag(
                        serde_json::to_value(schemars::schema_for!(ResolvedPlan))
                            .expect("a schema")
                    ),
                ]
                .into_iter()
                .collect()
            );
            assert_eq!(
                tags(&refused_checks(), "check"),
                advertised::<RefusedCheck>(Some("check"))
            );
            assert_eq!(
                tags(&unresolved_reasons(), "kind"),
                advertised::<UnresolvedReason>(Some("kind"))
            );
            assert_eq!(
                tags(&link_advisories(), "advisory"),
                advertised::<LinkAdvisory>(Some("advisory"))
            );
            assert_eq!(
                tags(&interruption_causes(), "kind"),
                advertised::<InterruptionCause>(Some("kind"))
            );
            assert_eq!(
                tags(&plan_faults(), "kind"),
                advertised::<PlanFault>(Some("kind"))
            );
            assert_eq!(
                tags(&apply_reports(), "outcome"),
                advertised::<ApplyReport>(Some("outcome"))
            );
            assert_eq!(
                apply_modes()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<ApplyMode>(None)
            );
            assert_eq!(
                changeset_outcomes()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<ChangesetOutcome>(None)
            );
            assert_eq!(
                target_results()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>(),
                advertised::<TargetResult>(None)
            );
        }
    }

    /// Core trust, error, envelope, address, verb, and reload types survive JSON round-trip and preserve envelope/state/scope invariants.
    #[test]
    fn core_trust_error_and_address_types_round_trip() {
        // every_trust_state_survives_the_round_trip
        {
            for state in trust_states() {
                round_trip(&state);
            }
        }
        // every_untrusted_reason_survives_the_round_trip
        {
            for reason in untrusted_reasons() {
                round_trip(&reason);
            }
        }
        // every_reason_code_survives_the_round_trip
        {
            for code in reason_codes() {
                round_trip(&code);
            }
        }
        // every_vault_name_survives_the_round_trip
        {
            for name in vault_names() {
                round_trip(&name);
            }
        }
        // every_finding_kind_survives_the_round_trip
        {
            for kind in finding_kinds() {
                round_trip(&kind);
            }
        }
        // every_finding_scope_survives_the_round_trip
        {
            for scope in finding_scopes() {
                round_trip(&scope);
            }
        }
        // every_severity_survives_the_round_trip
        {
            for severity in severities() {
                round_trip(&severity);
            }
        }
        // every_error_detail_survives_the_round_trip
        {
            for detail in error_details() {
                round_trip(&detail);
            }
        }
        // every_envelope_survives_the_round_trip
        {
            for detail in error_details() {
                round_trip(&ErrorEnvelope::new("the entry is untrusted", detail));
            }
        }
        // every_poll_backend_survives_the_round_trip
        {
            for backend in poll_backends() {
                round_trip(&backend);
            }
        }
        // every_vault_root_survives_the_round_trip
        {
            for root in vault_roots() {
                round_trip(&root);
            }
        }
        // every_schema_source_survives_the_round_trip
        {
            for source in schema_sources() {
                round_trip(&source);
            }
        }
        // every_vault_address_survives_the_round_trip
        {
            for address in vault_addresses() {
                round_trip(&address);
            }
        }
        // an_envelope_takes_its_code_from_its_detail
        {
            for detail in error_details() {
                let envelope = ErrorEnvelope::new("refused", detail.clone());
                assert_eq!(envelope.code(), &detail.code());
                assert_eq!(envelope.detail(), &detail);
                assert_eq!(envelope.message(), "refused");
            }
        }
        // a_refusal_carries_the_same_reason_the_state_does
        {
            for reason in untrusted_reasons() {
                let state = TrustState::untrusted(reason.clone());
                let detail = ErrorDetail::entry_untrusted(reason.clone());
                let alone = serde_json::to_value(&reason).expect("a reason as JSON");
                let state = serde_json::to_value(&state).expect("a state as JSON");
                let detail = serde_json::to_value(&detail).expect("a detail as JSON");
                assert_eq!(state["reason"], alone);
                assert_eq!(detail["reason"], alone);
            }
        }
        // a_scope_follows_from_the_addressing_and_whether_an_address_was_carried
        {
            assert_eq!(
                Addressing::Optional.scope_with(true),
                RequestScope::Vault,
                "an optional addressing carrying a vault is not a vault request"
            );
            assert_eq!(
                Addressing::Optional.scope_with(false),
                RequestScope::Registry,
                "an optional addressing carrying no vault is not a registry request"
            );
            for carried in [true, false] {
                assert_eq!(
                    Addressing::Required.scope_with(carried),
                    RequestScope::Vault
                );
                assert_eq!(Addressing::None.scope_with(carried), RequestScope::Registry);
                assert_eq!(
                    Addressing::Installation.scope_with(carried),
                    RequestScope::Installation
                );
            }
        }
        // the_not_ready_reading_is_the_two_states_a_poll_walks_out_of
        {
            assert_eq!(
                TrustState::Unattached.not_ready(),
                Some(NotReady::unattached())
            );
            for phase in warming_phases() {
                assert_eq!(
                    TrustState::warming(phase, 4, Some(BuildStep::Names), 12, Some(400))
                        .not_ready(),
                    Some(NotReady::warming(
                        phase,
                        4,
                        Some(BuildStep::Names),
                        12,
                        Some(400)
                    )),
                    "a warming entry lost its counters on the way"
                );
            }
            assert_eq!(TrustState::Ready.not_ready(), None);
            for reason in untrusted_reasons() {
                assert_eq!(TrustState::untrusted(reason).not_ready(), None);
            }
        }
        // a_not_ready_reading_is_the_bytes_the_trust_state_carries
        {
            for state in trust_states() {
                let Some(not_ready) = state.not_ready() else {
                    continue;
                };
                assert_eq!(
                    serde_json::to_value(&not_ready).expect("a reading as JSON"),
                    serde_json::to_value(&state).expect("a state as JSON"),
                    "the reading and the state it came from are not one shape"
                );
            }
        }
    }

    /// Read requests, reports, documents, findings, cursors, readings, and retained count cursors survive JSON round-trip.
    #[test]
    fn read_query_document_and_finding_types_round_trip() {
        // a_retained_tally_cursor_carries_its_result_beside_its_grouping_and_position
        {
            let by = [
                GroupKey::field("status"),
                GroupKey::field("due"),
                GroupKey::tag(),
            ];
            let key = CursorKey::tally(
                by.clone(),
                [
                    GroupEntry::value("open"),
                    GroupEntry::no_usable_value(),
                    GroupEntry::missing(),
                ],
            );
            assert_eq!(
                serde_json::to_value(&key).expect("a tally key"),
                serde_json::json!({
                    "row": "tally",
                    "by": [
                        {"by": "field", "key": "status"},
                        {"by": "field", "key": "due"},
                        {"by": "tag"},
                    ],
                    "group": [
                        {"kind": "value", "value": "open"},
                        {"kind": "no_usable_value"},
                        {"kind": "missing"},
                    ],
                })
            );
            // The row and the key spell the tuple one way.
            let CursorKey::Tally { group, .. } = &key else {
                panic!("a tally key: {key:?}");
            };
            let row = Tally::new(group.iter().cloned(), 3);
            assert_eq!(row.cursor_key(&by), key);
            assert_eq!(
                serde_json::to_value(&row).expect("a row")["group"],
                serde_json::to_value(&key).expect("a key")["group"]
            );
            let cursor = Cursor::retained_count(
                Snapshot::new("epoch", 1, None, None),
                by,
                [
                    GroupEntry::value("open"),
                    GroupEntry::no_usable_value(),
                    GroupEntry::missing(),
                ],
                "result-1",
                "selection-1",
            );
            assert_eq!(cursor.key(), &key);
            assert_eq!(cursor.retained_count_id(), Some("result-1"));
            let rendered = serde_json::to_string(&cursor).expect("an opaque cursor");
            assert_eq!(
                serde_json::from_str::<Cursor>(&rendered).expect("a retained continuation"),
                cursor
            );
        }
        // every_resolution_target_survives_the_round_trip
        {
            for target in resolution_targets() {
                round_trip(&target);
            }
        }
        // every_predicate_survives_the_round_trip
        {
            for predicate in predicates() {
                round_trip(&predicate);
            }
        }
        // every_cursor_survives_the_round_trip
        {
            for cursor in cursors() {
                round_trip(&cursor);
            }
        }
        // every_facet_kind_and_movement_survives_the_round_trip
        {
            for kind in facet_kinds() {
                round_trip(&kind);
            }
            for movement in movements() {
                round_trip(&movement);
            }
        }
        // every_answer_reading_survives_the_round_trip
        {
            for reading in answer_readings() {
                round_trip(&reading);
            }
            for section in engine_sections() {
                round_trip(&section);
            }
            for part in unsatisfied_parts() {
                round_trip(&part);
            }
            for advisory in answer_advisories() {
                round_trip(&advisory);
            }
        }
        // every_document_shape_survives_the_round_trip
        {
            for column in columns() {
                round_trip(&column);
            }
            for value in field_values() {
                round_trip(&value);
            }
            for row in link_rows() {
                round_trip(&row);
            }
            round_trip(&unplaced_link_row());
            for health in link_healths() {
                round_trip(&health);
            }
            for family in link_families() {
                round_trip(&family);
            }
            for source in tag_sources() {
                round_trip(&source);
            }
            round_trip(&span());
            round_trip(&heading_row());
            round_trip(&BlockRow::new("a1", Some(span())));
            round_trip(&TagRow::new("draft", TagSource::Body, None));
            round_trip(&whole_document_row());
            round_trip(&DocumentRow::new(path("notes/a.md")));
        }
        // every_finding_row_shape_survives_the_round_trip
        {
            round_trip(&finding_row());
            for hint in hints() {
                round_trip(&hint);
            }
            round_trip(&candidate("notes/glossary"));
            round_trip(&no_head());
            round_trip(&head([candidate("notes/glossary")], 9));
        }
        // every_read_report_shape_survives_the_round_trip
        {
            for report in get_reports() {
                round_trip(&report);
            }
            for report in validate_reports() {
                round_trip(&report);
            }
            for page in collection_pages() {
                round_trip(&page);
            }
            for facet in facets() {
                round_trip(&facet);
            }
            for key in sort_keys() {
                round_trip(&key);
            }
            for key in group_keys() {
                round_trip(&key);
            }
            for entry in group_entries() {
                round_trip(&entry);
            }
            round_trip(&Tally::new(group_entries(), 7));
            round_trip(&KindTally::new(
                FindingKind::UndeclaredTag,
                Severity::Warning,
                3,
            ));
            round_trip(&Hit::new(path("notes/a.md"), score(0.5)));
            round_trip(
                &Hit::new(path("notes/a.md"), score(0.5)).with_document(whole_document_row()),
            );
        }
        // every_read_params_shape_survives_the_round_trip
        {
            let vault = VaultAddress::name(name("notes"));
            round_trip(&FindParams::new(vault.clone()));
            round_trip(
                &FindParams::new(vault.clone())
                    .with_predicates(predicates())
                    .with_sort(Sort::new(SortKey::field("due"), Direction::Descending))
                    .with_columns(columns())
                    .with_limit(20)
                    .with_after(cursors().remove(0)),
            );
            round_trip(&SearchParams::new(vault.clone(), "norn"));
            for selection in rung_selections() {
                round_trip(&SearchParams::new(vault.clone(), "norn").with_rungs(selection));
            }
            round_trip(
                &SearchParams::new(vault.clone(), "norn")
                    .with_predicates(predicates())
                    .with_rungs(RungSelection::exactly(
                        RungSet::of(rungs()).expect("a ladder that runs a rung"),
                    ))
                    .with_min_score(score(0.25))
                    .with_columns(columns())
                    .with_limit(20)
                    .with_after(cursors().remove(0)),
            );
            round_trip(&GetParams::new(vault.clone(), target("glossary")));
            round_trip(&norn_wire::CatParams::new(
                vault.clone(),
                target("glossary"),
            ));
            round_trip(&norn_wire::CatReport::new(
                path("notes/a.md"),
                norn_wire::ContentHash::new(format!("sha256:{}", "0a".repeat(32))).unwrap(),
                "\u{feff}---\r\n# c\r\n---\r\n\0caf\u{e9} \u{2028}no final newline",
            ));
            round_trip(
                &GetParams::new(vault.clone(), target("glossary#Design"))
                    .with_columns(columns())
                    .with_collection(CollectionSelector::Links)
                    .with_limit(20)
                    .with_after(cursors().remove(0)),
            );
            round_trip(&CountParams::new(vault.clone()));
            round_trip(
                &CountParams::new(vault.clone())
                    .with_predicates(predicates())
                    .with_by(group_keys())
                    .with_limit(20)
                    .with_after(cursors().remove(0)),
            );
            round_trip(
                &CountParams::new(vault.clone())
                    .with_by(group_keys())
                    .summarized(),
            );
            round_trip(&ValidateParams::new(vault.clone()));
            round_trip(
                &ValidateParams::new(vault.clone())
                    .with_predicates(predicates())
                    .with_kinds(finding_kinds())
                    .with_severity(Severity::Error)
                    .summarized()
                    .with_limit(20)
                    .with_after(cursors().remove(0)),
            );
            round_trip(&DescribeParams::new(vault.clone()));
            round_trip(
                &DescribeParams::new(vault)
                    .with_facets(facet_kinds())
                    .with_limit(20)
                    .with_after(cursors().remove(0)),
            );
        }
        // every_response_carrying_finding_rows_carries_the_rule_sets_they_cite
        {
            let row = DocumentRow::new(path("tasks/a.md"))
                .with_findings(collection(vec![rule_finding_row()], 1));
            let sets = serde_json::json!([{"id": 3, "rules": ["open-tasks", "tasks"]}]);

            let find = serde_json::to_value(FindReport::new(
                Page::new(vec![row.clone()], None, vec![]),
                [rule_set_three()],
            ))
            .expect("a find report as JSON");
            assert_eq!(find["rule_sets"], sets);
            assert_eq!(
                find["page"]["rows"][0]["findings"]["value"]["items"][0]["rule_set"],
                3
            );

            let search = serde_json::to_value(SearchReport::new(
                LadderDeclaration::lexical(),
                Page::new(
                    vec![Hit::new(path("tasks/a.md"), score(0.5)).with_document(row.clone())],
                    None,
                    vec![],
                ),
                [rule_set_three()],
            ))
            .expect("a search report as JSON");
            assert_eq!(search["rule_sets"], sets);

            let record = serde_json::to_value(GetReport::record(row.clone(), [rule_set_three()]))
                .expect("a get record as JSON");
            assert_eq!(record["shape"], "record");
            assert_eq!(record["rule_sets"], sets);

            let page = serde_json::to_value(GetReport::collection(
                path("tasks/a.md"),
                CollectionPage::findings(
                    Page::new(vec![rule_finding_row()], None, vec![]),
                    [rule_set_three()],
                ),
            ))
            .expect("a get page as JSON");
            assert_eq!(page["page"]["of"], "findings");
            assert_eq!(page["page"]["rule_sets"], sets);

            let none = serde_json::to_value(FindReport::new(
                Page::new(vec![DocumentRow::new(path("tasks/a.md"))], None, vec![]),
                [],
            ))
            .expect("a find report as JSON");
            assert_eq!(none["rule_sets"], serde_json::json!([]));
            round_trip(&FindReport::new(
                Page::new(vec![row], None, vec![]),
                [rule_set_three()],
            ));
        }
    }

    /// Vault namespace and doctor registry shapes, params, reports, and rolling heal status survive JSON round-trip.
    #[test]
    fn vault_and_doctor_types_round_trip() {
        // every_vault_namespace_shape_survives_the_round_trip
        {
            for registration in registrations() {
                round_trip(&registration);
            }
            for published in publisheds() {
                round_trip(&published);
            }
            for pair in fingerprints() {
                round_trip(&pair);
            }
            for drift in drifts() {
                round_trip(&drift);
            }
            for engine in engine_statuses() {
                round_trip(&engine);
            }
            for advisory in advisories() {
                round_trip(&advisory);
            }
            for attention in attentions() {
                round_trip(&attention);
            }
            for failure in control_file_failures() {
                round_trip(&failure);
            }
            for directory in directories() {
                round_trip(&directory);
            }
            for status in vault_statuses() {
                round_trip(&status);
            }
            round_trip(&RollUp::of(&vault_statuses()));
            for report in resolve_reports() {
                round_trip(&report);
            }
            for report in status_reports() {
                round_trip(&report);
            }
            for problem in registry_problems() {
                round_trip(&problem);
            }
            for sanity in registry_sanities() {
                round_trip(&sanity);
            }
            for outcome in reload_outcomes() {
                round_trip(&outcome);
            }
            for change in changes() {
                round_trip(&change);
            }
            for replacement in replacements() {
                round_trip(&replacement);
            }
            round_trip(&EngineHealth::new(
                name("notes"),
                EngineSection::enabled(),
                EngineStatus::on(None, None, None),
            ));
        }
        // every_vault_namespace_params_and_report_shape_survives_the_round_trip
        {
            round_trip(&RegisterParams::new(registrations().remove(3)));
            round_trip(&RegisterReport::new(
                registrations().remove(3),
                Published::state(TrustState::Ready),
            ));
            for registration in registrations() {
                let target = norn_wire::RegistrationTarget::resolved(registration);
                round_trip(&VaultSetParams::selected(target.clone()));
                round_trip(&UnregisterParams::selected(target));
            }
            round_trip(&UnregisterParams::new(name("notes")));
            round_trip(&UnregisterParams::new(name("notes")).keeping_state());
            round_trip(&UnregisterReport::new(name("notes"), true));
            round_trip(&ListParams::new());
            round_trip(&ListReport::new([]));
            round_trip(&ListReport::new(registrations()));
            round_trip(&VaultSetParams::new(name("notes")));
            round_trip(
                &VaultSetParams::new(name("notes"))
                    .with_root(replacements().remove(1))
                    .with_schema_source(changes().remove(2))
                    .with_poll_backend(VaultChange::set(PollBackend::Poll)),
            );
            round_trip(&VaultSetReport::new(
                registrations().remove(0),
                Published::parked(park()),
            ));
            for directory in directories() {
                round_trip(&ResolveParams::new(directory));
            }
            round_trip(&StatusParams::new());
            for address in vault_addresses() {
                round_trip(&StatusParams::new().with_vault(address.clone()));
                round_trip(&ReloadParams::new(address.clone()));
                round_trip(&ReloadParams::new(address.clone()).dry_run());
                round_trip(&norn_wire::RebuildParams::new(address.clone()));
                round_trip(&norn_wire::RebuildParams::new(address.clone()).dry_run());
                round_trip(&norn_wire::RebuildParams::new(address).approving("regenerate-0a1b"));
            }
            for (vectors, regeneration) in [
                (norn_wire::VectorImpact::None, None),
                (norn_wire::VectorImpact::Kept, None),
                (norn_wire::VectorImpact::Computed, None),
                (norn_wire::VectorImpact::Regenerated, Some(regeneration())),
            ] {
                for reason in [
                    norn_wire::RebuildReason::Requested,
                    norn_wire::RebuildReason::VersionTransition,
                ] {
                    let report = norn_wire::RebuildReport::new(
                        registration_check(),
                        reason,
                        vec![
                            PlannedWork::RebuildIndex {
                                reason: "requested".into(),
                            },
                            PlannedWork::DiscardEmbeddings {
                                reason: "another model".into(),
                            },
                        ],
                        vectors,
                        regeneration.clone(),
                    );
                    round_trip(&report);
                    round_trip(&report.started());
                }
            }
            for outcome in reload_outcomes() {
                round_trip(&ReloadReport::new(outcome, fingerprints().remove(1)));
                round_trip(&ReloadReport::new(outcome, fingerprints().remove(0)).validated());
            }
            round_trip(&DoctorRegistryParams::new());
            round_trip(
                &DoctorRegistryReport::new(
                    RollUp::of(&vault_statuses()),
                    RegistrySanity::sound(),
                    [],
                )
                .with_machine_findings(vec![
                    CheckFinding::new(CheckLevel::Refusal, "transitions", "unreadable")
                        .at("/config/transitions.toml")
                        .remedy("remove the file"),
                ]),
            );
            for sanity in registry_sanities() {
                round_trip(&DoctorRegistryReport::new(
                    RollUp::of(&vault_statuses()),
                    sanity,
                    [EngineHealth::new(
                        name("notes"),
                        EngineSection::enabled(),
                        EngineStatus::on(None, None, None),
                    )],
                ));
            }
        }
        // rolling_heal_status_pins_each_stage_and_empty_history
        {
            use norn_wire::{
                RollingHealPhase, RollingHealProgress, RollingHealStatus, WatcherMisses,
            };
            let idle = RollingHealStatus {
                pass: None,
                last_completed_unix_seconds: None,
                next_due_unix_seconds: 3600,
                watcher_misses: WatcherMisses::default(),
            };
            round_trip(&idle);
            assert_eq!(
                wire(&idle),
                r#"{"pass":null,"last_completed_unix_seconds":null,"next_due_unix_seconds":3600,"watcher_misses":{"changed":0,"created":0,"deleted":0}}"#
            );
            for (phase, spelling) in [
                (RollingHealPhase::Preparing, "preparing"),
                (RollingHealPhase::Healing, "healing"),
                (RollingHealPhase::Finishing, "finishing"),
            ] {
                let reading = RollingHealStatus {
                    pass: Some(RollingHealProgress {
                        phase,
                        entries_enumerated: 80,
                        entries_checked: 64,
                    }),
                    last_completed_unix_seconds: Some(100),
                    next_due_unix_seconds: 3700,
                    watcher_misses: WatcherMisses {
                        changed: 1,
                        created: 2,
                        deleted: 3,
                    },
                };
                round_trip(&reading);
                assert_eq!(wire(&reading), r#"{"pass":{"phase":"PHASE","entries_enumerated":80,"entries_checked":64},"last_completed_unix_seconds":100,"next_due_unix_seconds":3700,"watcher_misses":{"changed":1,"created":2,"deleted":3}}"#.replace("PHASE", spelling));
            }
        }
        // a_fully_set_vault_status_pins_every_setter
        {
            let status = VaultStatus::new(
                Registration::new(name("notes"), vault_roots().remove(1)),
                Published::state(TrustState::Ready),
                Drift::reload_pending(),
                EngineStatus::off(),
                EngineSection::enabled(),
            )
            .with_rolling_heal(norn_wire::RollingHealStatus {
                pass: Some(norn_wire::RollingHealProgress {
                    phase: norn_wire::RollingHealPhase::Healing,
                    entries_enumerated: 80,
                    entries_checked: 64,
                }),
                last_completed_unix_seconds: Some(100),
                next_due_unix_seconds: 3700,
                watcher_misses: norn_wire::WatcherMisses {
                    changed: 1,
                    created: 2,
                    deleted: 3,
                },
            })
            .with_fingerprints(Fingerprints::new("schema-1").with_config("config-1"))
            .with_last_reload_failure(ControlFileFailure::new(
                ControlFile::Config,
                ReloadStage::Apply,
                "the vault config cannot be applied",
            ))
            .with_reads_refusing("this coverage mints no read handle")
            .with_advisories([Advisory::symlink_skipped("/home/person/notes/elsewhere")]);
            assert_eq!(
                wire(&status),
                concat!(
                    r#"{"registration":{"name":"notes","root":"/home/person/notes","#,
                    r#""schema_source":null,"poll_backend":null},"#,
                    r#""published":{"answer":"state","state":{"state":"ready"}},"#,
                    r#""fingerprints":{"schema":"schema-1","config":"config-1"},"#,
                    r#""drift":{"state":"reload_pending"},"#,
                    r#""last_reload_failure":{"file":"config","stage":"apply","#,
                    r#""detail":"the vault config cannot be applied"},"#,
                    r#""reads_refusing":"this coverage mints no read handle","#,
                    r#""engine":{"state":"off"},"#,
                    r#""section":{"state":"enabled"},"#,
                    r#""advisories":[{"kind":"symlink_skipped","#,
                    r#""path":"/home/person/notes/elsewhere"}],"#,
                    r#""rolling_heal":{"pass":{"phase":"healing","entries_enumerated":80,"entries_checked":64},"#,
                    r#""last_completed_unix_seconds":100,"next_due_unix_seconds":3700,"#,
                    r#""watcher_misses":{"changed":1,"created":2,"deleted":3}},"#,
                    r#""transition":null}"#
                )
            );
        }
    }

    /// Plan, apply, init, migrate, repair advisory, anchor/tag rewrite, and apply detail shapes survive JSON round-trip.
    #[test]
    fn plan_apply_write_and_repair_types_round_trip() {
        // every_plan_shape_survives_the_round_trip
        {
            for kind in operation_kinds() {
                round_trip(&kind);
            }
            for operation in operations() {
                round_trip(&operation);
            }
            for condition in author_conditions() {
                round_trip(&condition);
            }
            for condition in plan_conditions() {
                round_trip(&condition);
            }
            for state in file_states() {
                round_trip(&state);
            }
            round_trip(&a_transition());
            round_trip(&a_resolved_plan());
            round_trip(&a_bare_resolved_plan());
            round_trip(&an_authored_plan());
            for document in plan_documents() {
                round_trip(&document);
            }
        }
        // every_apply_shape_survives_the_round_trip
        {
            round_trip(&a_forecast());
            round_trip(&a_forecast_of_links());
            for advisory in link_advisories() {
                round_trip(&advisory);
            }
            for check in refused_checks() {
                round_trip(&check);
            }
            for reason in unresolved_reasons() {
                round_trip(&reason);
            }
            for cause in interruption_causes() {
                round_trip(&cause);
            }
            for fault in plan_faults() {
                round_trip(&fault);
            }
            for mode in apply_modes() {
                round_trip(&mode);
            }
            for report in apply_reports() {
                round_trip(&report);
            }
            for document in plan_documents() {
                for mode in apply_modes() {
                    let params = ApplyParams::new(mode, document.clone());
                    round_trip(&params.clone().previewed_by(Verb::Set));
                    round_trip(&params);
                }
            }
            round_trip(&VaultAnswer::new(
                AnswerReading::new(TrustState::Ready, "epoch-1", 2),
                Vec::new(),
                ApplyReport::previewed(a_resolved_plan(), a_forecast()),
            ));
        }
        // every_apply_detail_survives_the_round_trip
        {
            for detail in apply_details() {
                round_trip(&detail);
                round_trip(&ErrorEnvelope::new("the apply did not finish", detail));
            }
        }
        // an_init_request_names_its_vault_and_states_its_mode
        {
            let request: InitParams =
                serde_json::from_str(r#"{"vault":{"by":"name","name":"notes"},"mode":"preview"}"#)
                    .expect("an init request");
            assert_eq!(
                request,
                InitParams::new(VaultAddress::name(name("notes")), ApplyMode::Preview)
            );
            round_trip(&request);
            for refused in [
                r#"{"vault":{"by":"name","name":"notes"}}"#,
                r#"{"vault":{"by":"name","name":"notes"},"mode":"apply","force":true}"#,
                r#"{"mode":"apply"}"#,
            ] {
                assert!(
                    serde_json::from_str::<InitParams>(refused).is_err(),
                    "{refused} read as an init request"
                );
            }
        }
        // an_init_report_is_one_of_three_outcomes
        {
            let schema = path(".norn/schema.yaml");
            let source =
                SchemaSource::new("/home/person/shared/schema.yaml").expect("a schema source");
            let reports = [
                InitReport::scaffolded(ApplyReport::previewed(
                    a_bare_resolved_plan(),
                    a_forecast(),
                )),
                InitReport::already_set_up(schema.clone()),
                InitReport::schema_elsewhere(source.clone()),
                InitReport::scaffolded_reload_refused(
                    ApplyReport::previewed(a_bare_resolved_plan(), a_forecast()),
                    ErrorEnvelope::new(
                        "the vault config cannot be read",
                        ErrorDetail::reload_failed(ReloadFailure::unsupported()),
                    ),
                ),
            ];
            for report in &reports {
                round_trip(report);
            }
            assert!(
                wire(&reports[0])
                    .starts_with(r#"{"outcome":"scaffolded","report":{"outcome":"previewed","#)
            );
            assert!(
                wire(&reports[0]).ends_with(r#","reload_refused":null}"#),
                "{}",
                wire(&reports[0])
            );
            assert!(
                wire(&reports[3]).contains(r#","reload_refused":{"code":"vault/reload-failed","#),
                "{}",
                wire(&reports[3])
            );
            assert_eq!(
                wire(&reports[1]),
                r#"{"outcome":"already_set_up","schema":".norn/schema.yaml"}"#
            );
            assert_eq!(
                wire(&reports[2]),
                r#"{"outcome":"schema_elsewhere","source":"/home/person/shared/schema.yaml"}"#
            );
        }
        // a_migrate_request_names_its_vault_and_states_its_mode
        {
            let request: MigrateParams =
                serde_json::from_str(r#"{"vault":{"by":"name","name":"notes"},"mode":"apply"}"#)
                    .expect("a migrate request");
            assert_eq!(
                request,
                MigrateParams::new(VaultAddress::name(name("notes")), ApplyMode::Apply)
            );
            round_trip(&request);
            for refused in [
                r#"{"vault":{"by":"name","name":"notes"}}"#,
                r#"{"vault":{"by":"name","name":"notes"},"mode":"preview","to":2}"#,
                r#"{"mode":"preview"}"#,
            ] {
                assert!(
                    serde_json::from_str::<MigrateParams>(refused).is_err(),
                    "{refused} read as a migrate request"
                );
            }
        }
        // a_migrate_report_is_migrated_or_already_current
        {
            let reports = [
                MigrateReport::migrated(ApplyReport::previewed(
                    a_bare_resolved_plan(),
                    a_forecast(),
                )),
                MigrateReport::migrated_reload_refused(
                    ApplyReport::previewed(a_bare_resolved_plan(), a_forecast()),
                    ErrorEnvelope::new(
                        "the vault config cannot be read",
                        ErrorDetail::reload_failed(ReloadFailure::unsupported()),
                    ),
                ),
                MigrateReport::already_current(),
            ];
            for report in &reports {
                round_trip(report);
            }
            assert!(
                wire(&reports[0])
                    .starts_with(r#"{"outcome":"migrated","report":{"outcome":"previewed","#)
            );
            assert!(
                wire(&reports[0]).ends_with(r#","reload_refused":null}"#),
                "{}",
                wire(&reports[0])
            );
            assert!(
                wire(&reports[1]).contains(r#""reload_refused":{"code":"vault/reload-failed","#),
                "{}",
                wire(&reports[1])
            );
            assert_eq!(wire(&reports[2]), r#"{"outcome":"already_current"}"#);
        }
        // a_migration_refused_names_the_file_and_why
        {
            let cases = [
                (
                    MigrationRefusal::unreadable("the file is not YAML"),
                    r#"{"reason":"unreadable","detail":"the file is not YAML"}"#,
                ),
                (
                    MigrationRefusal::version_ahead(3, 1),
                    r#"{"reason":"version_ahead","found":3,"current":1}"#,
                ),
                (
                    MigrationRefusal::no_step(0, 1),
                    r#"{"reason":"no_step","found":0,"current":1}"#,
                ),
                (
                    MigrationRefusal::comment_lost("# keep me"),
                    r##"{"reason":"comment_lost","comment":"# keep me"}"##,
                ),
                (MigrationRefusal::changed(), r#"{"reason":"changed"}"#),
            ];
            for (reason, json) in cases {
                assert_eq!(wire(&reason), json);
                round_trip(&reason);
            }
            let envelope = ErrorEnvelope::new(
                "the schema's rewrite loses a comment",
                ErrorDetail::migration_refused(
                    ControlFile::Schema,
                    MigrationRefusal::comment_lost("# keep me"),
                ),
            );
            assert_eq!(envelope.code(), &ReasonCode::VaultMigrationRefused);
            assert_eq!(
                wire(&envelope),
                r##"{"code":"vault/migration-refused","message":"the schema's rewrite loses a comment","detail":{"code":"vault/migration-refused","file":"schema","reason":{"reason":"comment_lost","comment":"# keep me"}}}"##
            );
            round_trip(&envelope);
        }
        // every_repair_advisory_round_trips_with_its_contracted_bytes
        {
            for (advisory, bytes) in every_repair_advisory() {
                assert_eq!(wire(&advisory), bytes);
                round_trip(&advisory);
            }
            for (value_type, text) in [
                (AdvisoryValueType::String, "string"),
                (AdvisoryValueType::Integer, "integer"),
                (AdvisoryValueType::Real, "real"),
                (AdvisoryValueType::Boolean, "boolean"),
                (AdvisoryValueType::Null, "null"),
                (AdvisoryValueType::Map, "map"),
                (AdvisoryValueType::Sequence, "sequence"),
            ] {
                assert_eq!(wire(&value_type), format!("\"{text}\""));
                round_trip(&value_type);
            }
            for conflict in [
                HygieneConflict::required_and_forbidden("status"),
                HygieneConflict::empty_one_of("status"),
                HygieneConflict::disjoint_placement(),
            ] {
                round_trip(&conflict);
            }
            assert_eq!(
                wire(&HygieneConflict::required_and_forbidden("status")),
                r#"{"of":"required_and_forbidden","field":"status"}"#
            );
            assert_eq!(
                wire(&HygieneConflict::empty_one_of("status")),
                r#"{"of":"empty_one_of","field":"status"}"#
            );
            assert_eq!(
                wire(&HygieneConflict::disjoint_placement()),
                r#"{"of":"disjoint_placement"}"#
            );
            for refused in [
                r#"{"of":"disjoint_placement","field":"status"}"#,
                r#"{"of":"empty_one_of"}"#,
                r#"{"of":"required_and_forbidden","field":"status","surprise":true}"#,
                r#"{"of":"unfair"}"#,
                r#""empty_one_of""#,
            ] {
                assert!(
                    serde_json::from_str::<HygieneConflict>(refused).is_err(),
                    "{refused} read as a conflict"
                );
            }
            for foreign in ["date", "Null", ""] {
                assert!(
                    serde_json::from_str::<AdvisoryValueType>(&format!("\"{foreign}\"")).is_err(),
                    "`{foreign}` read as a value type"
                );
            }
            for foreign in ["string", "Map", "date", ""] {
                assert!(
                    serde_json::from_str::<ShapeUse>(&format!(
                        r#"{{"shape":"{foreign}","documents":1}}"#
                    ))
                    .is_err(),
                    "`{foreign}` read as a shape"
                );
            }
        }
        // a_rewrite_anchor_round_trips_with_its_fields
        {
            let operation = Operation::new(OperationKind::rewrite_anchor(
                path("h.md"),
                LinkFamily::Wikilink,
                "vault://a",
                "Old",
                "New",
            ));
            let json = serde_json::to_value(&operation).expect("JSON");
            assert_eq!(json["kind"], "rewrite_anchor");
            assert_eq!(
                json["fields"],
                serde_json::json!({"path":"h.md", "syntax":"wikilink", "address":"vault://a", "from":"Old", "to":"New"})
            );
            assert_eq!(
                serde_json::from_value::<Operation>(json).expect("an operation"),
                operation
            );
        }
        // a_rewrite_tag_round_trips_with_its_fields
        {
            let operation = Operation::new(OperationKind::rewrite_tag(
                path("h.md"),
                "Work",
                "workplace",
            ));
            let json = serde_json::to_value(&operation).expect("JSON");
            assert_eq!(json["kind"], "rewrite_tag");
            assert_eq!(
                json["fields"],
                serde_json::json!({"path":"h.md", "from":"Work", "to":"workplace"})
            );
            assert_eq!(
                serde_json::from_value::<Operation>(json).expect("an operation"),
                operation
            );
        }
    }

    /// Open answer structs drop unknown fields while enums, missing warming phase, and embedded plans refuse unknown variants or fields.
    #[test]
    fn open_answer_tolerance_vs_closed_enum_and_tag_strictness() {
        // a_struct_drops_a_field_it_does_not_know
        {
            let json = concat!(
                r#"{"code":"host/entry-untrusted","message":"refused","retryable":true,"#,
                r#""detail":{"code":"host/entry-untrusted","reason":{"kind":"watcher_overflow"}}}"#
            );
            let envelope: ErrorEnvelope = serde_json::from_str(json)
                .expect("an envelope carrying a field this version has no name for");
            assert_eq!(
                envelope,
                ErrorEnvelope::new(
                    "refused",
                    ErrorDetail::entry_untrusted(UntrustedReason::WatcherOverflow)
                )
            );
            assert!(!wire(&envelope).contains("retryable"));
        }
        // an_enum_refuses_a_variant_it_does_not_know
        {
            for json in [
                r#"{"state":"quarantined"}"#,
                r#"{"state":"untrusted","reason":{"kind":"cosmic_ray"}}"#,
            ] {
                assert!(
                    serde_json::from_str::<TrustState>(json).is_err(),
                    "reading {json} produced a state"
                );
            }
            assert!(
                serde_json::from_str::<ReasonCode>(r#""host/entry-vanished""#).is_err(),
                "a code nobody minted read back as one"
            );
            assert!(
                serde_json::from_str::<ErrorDetail>(
                    r#"{"code":"host/entry-vanished","reason":{"kind":"watcher_overflow"}}"#
                )
                .is_err(),
                "a detail under a code nobody minted read back as one"
            );
            assert!(
                serde_json::from_str::<UntrustedReason>(
                    r#"{"kind":"watcher_lost","cause":"solar_flare","detail":"none"}"#
                )
                .is_err(),
                "a watcher-loss cause nobody minted read back as one"
            );
            assert!(
                serde_json::from_str::<TrustState>(
                    r#"{"state":"warming","phase":"daydreaming","run":1,"healed":0}"#
                )
                .is_err(),
                "a warming phase nobody minted read back as one"
            );
            assert!(
                serde_json::from_str::<TrustState>(
                    r#"{"state":"warming","phase":null,"run":1,"healed":0}"#
                )
                .is_err(),
                "a null phase read back as a phase"
            );
            for unminted in ["directory/unknown", "link/missing-anchor"] {
                assert!(
                    serde_json::from_value::<FindingKind>(unminted.into()).is_err(),
                    "`{unminted}` read back as a finding kind"
                );
            }
            assert!(
                serde_json::from_str::<Severity>(r#""urgent""#).is_err(),
                "a severity nobody minted read back as one"
            );
        }
        // a_warming_state_without_a_phase_is_refused_rather_than_defaulted
        {
            for json in [
                r#"{"state":"warming","run":1,"healed":0,"total_estimate":null}"#,
                r#"{"state":"warming","run":1,"healed":12,"total_estimate":400}"#,
                r#"{"state":"warming","run":1,"healed":0}"#,
                r#"{"state":"warming","phase":null,"run":1,"healed":0,"total_estimate":null}"#,
            ] {
                assert!(
                    serde_json::from_str::<TrustState>(json).is_err(),
                    "reading {json} produced a warming state with a phase nobody wrote"
                );
            }
        }
        // a_forecast_drops_a_field_it_does_not_know
        {
            let json = serde_json::to_value(a_forecast()).expect("a forecast as JSON");
            let read: Forecast =
                serde_json::from_str(&with_surprise(&json, "")).unwrap_or_else(|error| {
                    panic!("a forecast with a field it does not know: {error}")
                });
            assert_eq!(read, a_forecast());
        }
        // an_apply_report_drops_a_field_it_does_not_know_and_its_plan_does_not
        {
            let previewed = apply_reports().remove(0);
            let json = serde_json::to_value(&previewed).expect("a report as JSON");
            let read: ApplyReport = serde_json::from_str(&with_surprise(&json, ""))
                .expect("a report with a field it drops");
            assert_eq!(read, previewed);
            assert!(
                serde_json::from_str::<ApplyReport>(&with_surprise(&json, "/plan")).is_err(),
                "the plan inside a report dropped a field it does not know"
            );
        }
        // an_apply_envelope_is_read_as_every_envelope_is
        {
            let envelope = ErrorEnvelope::new(
                "the root changed",
                ErrorDetail::root_changed(a_root(), RootIdentity::from_device_and_inode(66_307, 2)),
            );
            let json = serde_json::to_value(&envelope).expect("an envelope as JSON");
            let read: ErrorEnvelope = serde_json::from_str(&with_surprise(&json, "/detail"))
                .expect("a detail with a field it drops");
            assert_eq!(read, envelope);

            let mut mismatched = json.clone();
            mismatched["code"] = serde_json::Value::String("vault/plan-refused".to_string());
            assert!(
                serde_json::from_str::<ErrorEnvelope>(&mismatched.to_string()).is_err(),
                "an envelope whose code is not its detail's read back"
            );
        }
        // an_address_read_alone_still_drops_an_unknown_key
        {
            let address = VaultAddress::name(VaultName::new("notes").expect("a name"));
            let json = serde_json::to_value(&address).expect("JSON");
            assert_eq!(
                serde_json::from_str::<VaultAddress>(&with_surprise(&json, ""))
                    .expect("an address"),
                address
            );
        }
        // the_heads_a_provenance_embeds_still_drop_an_unknown_key_in_an_answer
        {
            let row = finding_row().with_value(a_value("someday"));
            let json = serde_json::to_value(&row).expect("a finding row as JSON");
            for pointer in ["", "/head", "/head/candidates/0", "/value"] {
                let read = serde_json::from_str::<FindingRow>(&with_surprise(&json, pointer))
                    .unwrap_or_else(|error| {
                        panic!("an answer refused a key at `{pointer}`: {error}")
                    });
                assert_eq!(read, row, "the row read with a key at `{pointer}` changed");
            }
            let value = serde_json::to_value(a_value("someday")).expect("a value head as JSON");
            assert_eq!(
                serde_json::from_str::<ValueHead>(&with_surprise(&value, ""))
                    .expect("a value head"),
                a_value("someday")
            );
            let documents = serde_json::to_value(row.head.clone()).expect("a head as JSON");
            for pointer in ["", "/candidates/0"] {
                assert_eq!(
                    serde_json::from_str::<CandidateHead>(&with_surprise(&documents, pointer))
                        .expect("a candidate head"),
                    row.head
                );
            }
        }
    }

    /// VaultName grammar and NameSet minimum-two-distinct invariants are enforced at constructors and deserialization.
    #[test]
    fn vault_name_and_name_set_collision_boundaries() {
        // a_vault_name_is_the_string_it_renders_as_and_is_read_through_its_grammar
        {
            assert_eq!(
                wire(&VaultName::new("notes").expect("a legal name")),
                r#""notes""#
            );
            for text in ["", "Notes", "1notes", "notes_1", "notes/deep", ".."] {
                let json = format!("\"{text}\"");
                assert!(
                    serde_json::from_str::<VaultName>(&json).is_err(),
                    "`{text}` was read as a vault name"
                );
            }
            let too_long = format!("\"a{}\"", "x".repeat(VaultName::MAXIMUM_BYTES));
            assert!(
                serde_json::from_str::<VaultName>(&too_long).is_err(),
                "a name past the bound was read as one"
            );
        }
        // an_unknown_vault_refuses_a_name_outside_the_grammar
        {
            for legal in ["notes", "a-b.c+d"] {
                assert!(
                    serde_json::from_str::<ErrorEnvelope>(&unknown_vault_envelope(legal)).is_ok(),
                    "`{legal}` was refused as the name an envelope echoes"
                );
                assert!(
                    serde_json::from_str::<ErrorEnvelope>(&duplicate_root_envelope(legal)).is_ok(),
                    "`{legal}` was refused as one of an envelope's colliding names"
                );
            }
            for hostile in ["../../etc/passwd\n", "", "Notes"] {
                let unknown = unknown_vault_envelope(hostile);
                assert!(
                    serde_json::from_str::<ErrorEnvelope>(&unknown).is_err(),
                    "reading {unknown} produced an envelope"
                );
                let colliding = duplicate_root_envelope(hostile);
                assert!(
                    serde_json::from_str::<ErrorEnvelope>(&colliding).is_err(),
                    "reading {colliding} produced an envelope"
                );
            }
        }
        // duplicate_root_aliases_ascend_whatever_order_they_arrive_in
        {
            assert_eq!(
                wire(&ErrorDetail::duplicate_root(names([
                    name("vault"),
                    name("archive"),
                    name("notes"),
                ]))),
                r#"{"code":"host/duplicate-root","aliases":["archive","notes","vault"]}"#
            );
        }
        // ambiguous_root_candidates_ascend_whatever_order_they_arrive_in
        {
            assert_eq!(
                wire(&ErrorDetail::ambiguous_root(names([
                    name("vault"),
                    name("archive"),
                    name("notes"),
                ]))),
                r#"{"code":"vault/ambiguous-root","candidates":["archive","notes","vault"]}"#
            );
        }
        // root_unavailable_names_the_registration_and_its_recorded_root
        {
            let detail = ErrorDetail::root_unavailable(
                name("notes"),
                VaultRoot::new("/vaults/notes").expect("a legal root"),
            );
            assert_eq!(
                wire(&detail),
                r#"{"code":"vault/root-unavailable","name":"notes","root":"/vaults/notes"}"#
            );
            assert_eq!(detail.fault_class(), norn_wire::FaultClass::Operator);
        }
        // a_source_refusal_names_the_document_and_why_its_text_is_withheld
        {
            use norn_wire::{FaultClass, SourceRefusal};
            for (reason, spelled, class) in [
                (
                    SourceRefusal::excluded(),
                    r#"{"kind":"excluded"}"#,
                    FaultClass::Missing,
                ),
                (
                    SourceRefusal::missing(),
                    r#"{"kind":"missing"}"#,
                    FaultClass::Missing,
                ),
                (
                    SourceRefusal::not_a_file(),
                    r#"{"kind":"not_a_file"}"#,
                    FaultClass::Missing,
                ),
                (
                    SourceRefusal::permission_denied(),
                    r#"{"kind":"permission_denied"}"#,
                    FaultClass::Operator,
                ),
                (
                    SourceRefusal::unreadable("an input/output error"),
                    r#"{"kind":"unreadable","detail":"an input/output error"}"#,
                    FaultClass::Operator,
                ),
                (
                    SourceRefusal::not_utf8(7),
                    r#"{"kind":"not_utf8","valid_up_to":7}"#,
                    FaultClass::Operator,
                ),
                (
                    SourceRefusal::too_large(8_388_609, 8_388_608),
                    r#"{"kind":"too_large","bytes":8388609,"limit":8388608}"#,
                    FaultClass::TooLarge,
                ),
                (
                    SourceRefusal::changed(),
                    r#"{"kind":"changed"}"#,
                    FaultClass::Unavailable,
                ),
            ] {
                let detail = ErrorDetail::source_refused(path("notes/a.md"), reason);
                assert_eq!(
                    wire(&detail),
                    format!(
                        r#"{{"code":"vault/source-refused","path":"notes/a.md","reason":{spelled}}}"#
                    )
                );
                assert_eq!(detail.fault_class(), class, "{spelled}");
            }
        }
        // a_collision_refuses_a_list_that_names_fewer_than_two_vaults
        {
            for named in [
                Vec::new(),
                vec![name("notes")],
                vec![name("notes"), name("notes")],
            ] {
                assert!(
                    NameSet::new(named.clone()).is_err(),
                    "{named:?} was carried as a collision"
                );
            }
            let set = NameSet::new([name("vault"), name("notes")]).expect("two distinct names");
            assert_eq!(set.names(), [name("notes"), name("vault")]);
            let _: ErrorDetail = ErrorDetail::duplicate_root(set.clone());
            let _: ErrorDetail = ErrorDetail::ambiguous_root(set.clone());
            let _: RegistryProblem = RegistryProblem::duplicate_root(set);
        }
        // a_collision_refuses_bytes_that_name_fewer_than_two_vaults
        {
            for names in [r#"[]"#, r#"["notes"]"#, r#"["notes","notes"]"#] {
                let detail = format!(r#"{{"code":"host/duplicate-root","aliases":{names}}}"#);
                assert!(
                    serde_json::from_str::<ErrorDetail>(&detail).is_err(),
                    "reading {detail} produced a detail"
                );
                let candidates =
                    format!(r#"{{"code":"vault/ambiguous-root","candidates":{names}}}"#);
                assert!(
                    serde_json::from_str::<ErrorDetail>(&candidates).is_err(),
                    "reading {candidates} produced a detail"
                );
                let problem = format!(r#"{{"problem":"duplicate_root","aliases":{names}}}"#);
                assert!(
                    serde_json::from_str::<RegistryProblem>(&problem).is_err(),
                    "reading {problem} produced a problem"
                );
            }
            assert_eq!(
                serde_json::from_str::<ErrorDetail>(
                    r#"{"code":"host/duplicate-root","aliases":["notes","vault"]}"#
                )
                .expect("two distinct colliding names"),
                ErrorDetail::duplicate_root(names([name("notes"), name("vault")]))
            );
            assert_eq!(
                serde_json::from_str::<ErrorDetail>(
                    r#"{"code":"vault/ambiguous-root","candidates":["notes","vault"]}"#
                )
                .expect("two distinct candidate names"),
                ErrorDetail::ambiguous_root(names([name("notes"), name("vault")]))
            );
            assert_eq!(
                serde_json::from_str::<RegistryProblem>(
                    r#"{"problem":"duplicate_root","aliases":["notes","vault"]}"#
                )
                .expect("two distinct colliding names"),
                RegistryProblem::duplicate_root(names([name("notes"), name("vault")]))
            );
        }
    }

    /// VaultRoot, SchemaSource, PollBackend, VaultAddress, and VaultReplace enforce their grammars and reject illegal spellings.
    #[test]
    fn recorded_paths_and_vault_address_boundaries() {
        // a_poll_backend_is_the_bare_string_it_renders_as
        {
            let strings = ["poll"];
            assert_eq!(poll_backends().len(), strings.len());
            for (backend, string) in poll_backends().into_iter().zip(strings) {
                assert_eq!(backend.as_str(), string);
                assert_eq!(backend.to_string(), string);
                assert_eq!(wire(&backend), format!("\"{string}\""));
                assert_eq!(PollBackend::try_from(string), Ok(backend));
            }
            assert_eq!(PollBackend::try_from("inotify"), Err(UnknownPollBackend));
            assert!(
                serde_json::from_str::<PollBackend>(r#""inotify""#).is_err(),
                "a backend nobody minted read back as one"
            );
        }
        // a_recorded_path_is_the_string_it_renders_as_and_is_read_through_its_grammar
        {
            assert_eq!(
                wire(&VaultRoot::new("/home/person/notes").expect("an absolute root")),
                r#""/home/person/notes""#
            );
            assert_eq!(
                wire(&SchemaSource::new("/s.yaml").expect("an absolute schema source")),
                r#""/s.yaml""#
            );
            for text in ["", "notes", "./notes", "../notes"] {
                let json = format!("\"{text}\"");
                assert!(
                    serde_json::from_str::<VaultRoot>(&json).is_err(),
                    "`{text}` was read as a vault root"
                );
                assert!(
                    serde_json::from_str::<SchemaSource>(&json).is_err(),
                    "`{text}` was read as a schema source"
                );
            }
        }
        // a_refused_path_names_what_it_was_meant_to_be
        {
            let refusal = VaultRoot::new("notes").expect_err("a relative root");
            assert_eq!(refusal.path(), "notes");
            assert_eq!(refusal.what(), "vault root");
            assert!(refusal.problem().contains("absolute"), "{refusal}");

            let refusal = SchemaSource::new("s.yaml").expect_err("a relative schema source");
            assert_eq!(refusal.what(), "schema source");
            assert_eq!(
                refusal.to_string(),
                format!("`s.yaml` is not a schema source: {}", refusal.problem())
            );
        }
        // a_vault_address_is_an_object_tagged_by
        {
            assert_eq!(
                wire(&VaultAddress::name(name("notes"))),
                r#"{"by":"name","name":"notes"}"#
            );
            assert!(
                serde_json::from_str::<VaultAddress>(r#"{"by":"url","url":"norn://notes"}"#)
                    .is_err(),
                "an address nobody minted read back as one"
            );
            assert!(
                serde_json::from_str::<VaultAddress>(
                    r#"{"by":"root","root":"/home/person/notes"}"#
                )
                .is_err(),
                "an address by root read back as one"
            );
        }
        // a_root_cannot_be_cleared
        {
            assert_eq!(
                serde_json::from_str::<VaultReplace<VaultRoot>>(r#"{"change":"keep"}"#)
                    .expect("keeping the root"),
                VaultReplace::keep()
            );
            assert!(
                serde_json::from_str::<VaultReplace<VaultRoot>>(r#"{"change":"clear"}"#).is_err(),
                "a cleared root read back as a replacement"
            );
            assert!(
                serde_json::from_str::<VaultChange<SchemaSource>>(r#"{"change":"clear"}"#).is_ok(),
                "a cleared schema source is what returns a vault to the in-vault default"
            );
        }
    }

    /// DocumentPath, FolderPath, FilePath, PathProblem, and leaf_stem enforce vault path safety and reject NUL/control/traversal/dot-stem spellings.
    #[test]
    fn document_folder_and_file_path_validation_boundaries() {
        // a_document_path_is_the_string_it_renders_as
        {
            assert_eq!(wire(&path("notes/a.md")), r#""notes/a.md""#);
            assert_eq!(path("notes/a.md").as_str(), "notes/a.md");
            assert_eq!(path("notes/a.md").to_string(), "notes/a.md");
            for text in [
                "a b.md",
                "été.md",
                ".gitignore",
                "notes/.hidden.md",
                "v1.2.md",
                "a/..b/c.md",
            ] {
                assert_eq!(path(text).as_str(), text);
                round_trip(&path(text));
            }
        }
        // a_document_path_refuses_what_no_vault_holds_a_document_at
        {
            for (text, problem) in [
                ("", PathProblem::Empty),
                ("/notes/a.md", PathProblem::Absolute),
                ("/", PathProblem::Absolute),
                ("notes\\a.md", PathProblem::Backslash),
                ("a\u{1}.md", PathProblem::ControlCharacter),
                ("a\0.md", PathProblem::ControlCharacter),
                ("a\u{7f}.md", PathProblem::ControlCharacter),
                ("a//b.md", PathProblem::EmptySegment),
                ("a/", PathProblem::EmptySegment),
                ("./a.md", PathProblem::DotSegment),
                ("a/../b.md", PathProblem::DotSegment),
                ("..", PathProblem::DotSegment),
                ("..md", PathProblem::DotStem),
                ("notes/...md", PathProblem::DotStem),
            ] {
                assert_eq!(PathProblem::of_document(text), Some(problem), "{text:?}");
                let refusal = DocumentPath::new(text).expect_err(text);
                assert_eq!(refusal.what(), "document path");
                assert_eq!(refusal.problem(), problem.message(), "{text:?}");
                assert!(
                    serde_json::from_str::<DocumentPath>(&wire(&text)).is_err(),
                    "{text:?} was read back as a document path"
                );
            }
            // A request and a resolved plan read their paths through the same
            // grammar, so neither carries one the store would refuse.
            let request = wire(&DeleteParams::new(
                notes(),
                ApplyMode::Apply,
                path("notes/b.md"),
            ));
            let plan = wire(&a_bare_resolved_plan());
            for text in ["./notes/b.md", "notes//b.md", "notes\\b.md", "notes/..md"] {
                let refused = request.replace(r#""notes/b.md""#, &wire(&text));
                assert!(
                    serde_json::from_str::<DeleteParams>(&refused).is_err(),
                    "{refused} read as a delete request"
                );
                let refused = plan.replace(r#""notes/b.md""#, &wire(&text));
                assert_ne!(refused, plan, "the plan names `notes/b.md`");
                assert!(
                    serde_json::from_str::<ResolvedPlan>(&refused).is_err(),
                    "{refused} read as a resolved plan"
                );
            }
        }
        // a_folder_name_is_judged_by_its_segments_alone
        {
            for text in ["..b", "notes/...md", "a/..md"] {
                assert_eq!(PathProblem::of_segments(text), None, "{text:?}");
                assert_eq!(
                    PathProblem::of_document(text),
                    Some(PathProblem::DotStem),
                    "{text:?}"
                );
            }
            for (text, problem) in [
                ("", PathProblem::Empty),
                ("/a", PathProblem::Absolute),
                ("a\\b", PathProblem::Backslash),
                ("a//b", PathProblem::EmptySegment),
                ("a/./b", PathProblem::DotSegment),
            ] {
                assert_eq!(PathProblem::of_segments(text), Some(problem), "{text:?}");
            }
        }
        // a_leaf_stem_drops_the_extension_a_leading_dot_does_not_open
        {
            for (leaf, stem) in [
                ("a.md", "a"),
                ("a.tar.gz", "a.tar"),
                ("a", "a"),
                (".gitignore", ".gitignore"),
                ("..md", "."),
                ("...md", ".."),
                ("a.", "a"),
            ] {
                assert_eq!(leaf_stem(leaf), stem, "{leaf:?}");
            }
        }
        // a_refused_character_and_segment_are_the_grammars_own
        {
            for character in ['\\', '\0', '\u{1}', '\n', '\u{7f}', '\u{85}'] {
                assert!(is_refused_character(character), "{character:?}");
            }
            for character in ['a', '/', '.', ' ', 'é', '\u{fffd}'] {
                assert!(!is_refused_character(character), "{character:?}");
            }
            for segment in ["", ".", ".."] {
                assert!(is_refused_segment(segment), "{segment:?}");
            }
            for segment in ["...", ".a", "a"] {
                assert!(!is_refused_segment(segment), "{segment:?}");
            }
        }
        // a_folder_path_is_the_string_it_renders_as_and_is_relative
        {
            assert_eq!(wire(&folder("notes/old")), r#""notes/old""#);
            round_trip(&folder("archive"));
            for text in ["", "/", "/notes"] {
                assert!(
                    FolderPath::new(text).is_err(),
                    "`{text}` was built as a folder path"
                );
                assert!(
                    serde_json::from_str::<FolderPath>(&format!("\"{text}\"")).is_err(),
                    "`{text}` was read back as a folder path"
                );
            }
            assert_eq!(
                FolderPath::new("/notes")
                    .expect_err("a rooted folder path")
                    .what(),
                "folder path"
            );
            // A folder path names a place on disk, which the document grammar does
            // not govern: a trailing slash, or a name a document could not take.
            for text in ["notes/", "a\\b", "..b"] {
                assert_eq!(folder(text).as_str(), text);
            }
        }
        // folder_and_file_paths_refuse_nul_before_they_reach_the_filesystem
        {
            for text in ["\0", "notes/nu\0l", "é🦀\n\0"] {
                let encoded = serde_json::to_string(text).expect("a JSON string");
                assert!(FolderPath::new(text).is_err(), "a folder admitted {text:?}");
                assert!(FilePath::new(text).is_err(), "a file admitted {text:?}");
                assert!(serde_json::from_str::<FolderPath>(&encoded).is_err());
                assert!(serde_json::from_str::<FilePath>(&encoded).is_err());
            }
            for text in ["notes/tab\t", "notes/line\n", "notes/control\u{1}"] {
                let encoded = serde_json::to_string(text).expect("a JSON string");
                assert_eq!(FolderPath::new(text).unwrap().as_str(), text);
                assert_eq!(FilePath::new(text).unwrap().as_str(), text);
                assert_eq!(
                    serde_json::from_str::<FolderPath>(&encoded)
                        .unwrap()
                        .as_str(),
                    text
                );
                assert_eq!(
                    serde_json::from_str::<FilePath>(&encoded).unwrap().as_str(),
                    text
                );
            }
        }
        // a_forecast_advises_on_links_by_their_key_and_names_files_left_behind
        {
            assert_eq!(
                wire(&LinkAdvisory::left_broken(a_link_key())),
                r#"{"advisory":"left_broken","link":{"holder":"notes/c.md","syntax":"wikilink","address":"a"}}"#
            );
            let json = wire(&a_forecast_of_links());
            assert!(!json.contains("resolves"), "{json}");
            assert!(
                json.ends_with(r#""left_behind":["notes/diagram.png"]}"#),
                "{json}"
            );
            assert_eq!(
                wire(&UnresolvedReason::has_backlinks(
                    vec![path("notes/c.md")],
                    2
                )),
                r#"{"kind":"has_backlinks","holders":["notes/c.md"],"total":2}"#
            );
            assert_eq!(
                wire(&UnresolvedReason::ambiguous_target(
                    AmbiguousEnd::Old,
                    CandidateHead::new([Candidate::new(path("a.md"), "a")], 2).expect("a head")
                )),
                r#"{"kind":"ambiguous_target","end":"old","candidates":{"candidates":[{"path":"a.md","suffix":"a"}],"total":2}}"#
            );
            assert_eq!(
                wire(&UnresolvedReason::ambiguous_target(
                    AmbiguousEnd::Target,
                    CandidateHead::new([Candidate::new(path("a.md"), "a")], 2).expect("a head")
                )),
                r#"{"kind":"ambiguous_target","end":"target","candidates":{"candidates":[{"path":"a.md","suffix":"a"}],"total":2}}"#
            );
            for text in ["", "/", "/notes/a.png"] {
                assert!(FilePath::new(text).is_err(), "`{text}` was built");
                assert!(
                    serde_json::from_str::<FilePath>(&format!("\"{text}\"")).is_err(),
                    "`{text}` was read back as a file path"
                );
            }
            assert_eq!(FilePath::new("/a").expect_err("rooted").what(), "file path");
            // A file path names a file the vault does not read as a document, at the
            // spelling the tree lists it, which the document grammar does not govern.
            for text in ["a\\b.png", "a\u{1}.png", "..md"] {
                assert_eq!(file(text).as_str(), text);
            }
        }
    }

    /// ResolutionTarget and Predicate enforce address presence, no percent-decoding, non-empty `in`, and known ops/kinds.
    #[test]
    fn resolution_target_and_predicate_validation_boundaries() {
        // a_target_is_the_string_it_is_written_as_and_the_parse_of_it
        {
            for (text, address, anchor) in [
                ("glossary", "glossary", None),
                ("norn/glossary", "norn/glossary", None),
                (
                    "glossary#Design",
                    "glossary",
                    Some(Anchor::heading("Design")),
                ),
                ("glossary#^a1", "glossary", Some(Anchor::block("a1"))),
                ("glossary#a#b", "glossary", Some(Anchor::heading("a#b"))),
                ("glossary#", "glossary", Some(Anchor::heading(""))),
                ("glossary#^", "glossary", Some(Anchor::block(""))),
            ] {
                let parsed = target(text);
                assert_eq!(parsed.address(), address, "`{text}` addresses another");
                assert_eq!(parsed.anchor(), anchor.as_ref(), "`{text}` anchors another");
                assert_eq!(
                    wire(&parsed),
                    format!("\"{text}\""),
                    "`{text}` is rewritten"
                );
                assert_eq!(parsed.to_string(), text);
            }
        }
        // a_target_with_no_address_is_refused
        {
            for text in ["", "#Design", "#^a1", "#"] {
                let refusal =
                    ResolutionTarget::new(text).expect_err(&format!("`{text}` is not a target"));
                assert_eq!(refusal.target(), text);
                assert!(refusal.problem().contains("path suffix"), "{refusal}");
                assert!(
                    serde_json::from_str::<ResolutionTarget>(&format!("\"{text}\"")).is_err(),
                    "`{text}` was read as a target"
                );
            }
        }
        // a_target_is_not_percent_decoded
        {
            let parsed = target("a%2Fb");
            assert_eq!(parsed.address(), "a%2Fb");
            assert_ne!(parsed, target("a/b"));
        }
        // a_predicate_is_an_object_tagged_op
        {
            assert_eq!(
                wire(&Predicate::equal_to("type", "note")),
                r#"{"op":"eq","key":"type","value":"note"}"#
            );
            assert_eq!(
                wire(&Predicate::not_equal_to("type", "note")),
                r#"{"op":"not_eq","key":"type","value":"note"}"#
            );
            assert_eq!(
                wire(&Predicate::in_any(
                    "type",
                    ["note".to_string(), "task".to_string()]
                )),
                r#"{"op":"in","key":"type","values":["note","task"]}"#
            );
            assert_eq!(wire(&Predicate::has("due")), r#"{"op":"has","key":"due"}"#);
            for text in ["today", "2026-12-21"] {
                let day: norn_wire::OnDay = text.parse().expect("a day a request asks for");
                let spelled = format!(r#"{{"op":"on","key":"due","day":"{text}"}}"#);
                assert_eq!(wire(&Predicate::on("due", day)), spelled);
                assert_eq!(
                    serde_json::from_str::<Predicate>(&spelled).expect("a day part"),
                    Predicate::on("due", day)
                );
            }
            assert_eq!(
                wire(&Predicate::matches("norn NEAR vault")),
                r#"{"op":"matches","query":"norn NEAR vault"}"#
            );
            assert_eq!(
                wire(&Predicate::links_to(target("glossary#^a1"))),
                r#"{"op":"links_to","target":"glossary#^a1"}"#
            );
            assert_eq!(
                wire(&Predicate::has_finding(FindingKind::UndeclaredTag)),
                r#"{"op":"has_finding","kind":"document/undeclared-tag"}"#
            );
            assert_eq!(
                wire(&Predicate::has_finding(FindingSelector::MissingAnchor)),
                r#"{"op":"has_finding","kind":"link/missing-anchor"}"#
            );
            assert_eq!(
                wire(&Predicate::tag("draft")),
                r#"{"op":"tag","name":"draft"}"#
            );
            assert_eq!(
                wire(&Predicate::tag_exact("draft")),
                r#"{"op":"tag_exact","name":"draft"}"#
            );
        }
        // a_predicate_refuses_a_target_outside_the_grammar
        {
            assert!(
                serde_json::from_str::<Predicate>(r##"{"op":"links_to","target":"#Design"}"##)
                    .is_err(),
                "a part carrying an addressless target read back as one"
            );
            assert!(
                serde_json::from_str::<Predicate>(
                    r#"{"op":"has_finding","kind":"directory/unknown"}"#
                )
                .is_err(),
                "a part carrying a finding kind nobody minted read back as one"
            );
            assert!(
                serde_json::from_str::<Predicate>(r#"{"op":"near","query":"x"}"#).is_err(),
                "a part nobody minted read back as one"
            );
        }
        // a_day_part_refuses_a_malformed_day_and_says_what_to_write
        {
            for day in [
                r#""2026-02-30""#,
                r#""2026-12-21T00:00:00Z""#,
                r#""Today""#,
                r#""today ""#,
            ] {
                let refused = serde_json::from_str::<Predicate>(&format!(
                    r#"{{"op":"on","key":"due","day":{day}}}"#
                ))
                .expect_err(day)
                .to_string();
                assert!(
                    refused.contains(day) && refused.contains("write a real date as YYYY-MM-DD"),
                    "{refused}"
                );
            }
        }
        // a_partial_match_part_carries_its_text_and_refuses_an_empty_one
        {
            for (op, part) in [
                ("starts_with", Predicate::starts_with("tags", "50%_:é")),
                ("ends_with", Predicate::ends_with("tags", "50%_:é")),
                ("contains", Predicate::contains("tags", "50%_:é")),
            ] {
                let spelled = format!(r#"{{"op":"{op}","key":"tags","value":"50%_:é"}}"#);
                assert_eq!(wire(&part), spelled);
                assert_eq!(
                    serde_json::from_str::<Predicate>(&spelled).expect("a partial match"),
                    part
                );
                let refused = serde_json::from_str::<Predicate>(&format!(
                    r#"{{"op":"{op}","key":"tags","value":""}}"#
                ))
                .expect_err("an empty text")
                .to_string();
                assert!(refused.contains("at least one character"), "{refused}");
            }
        }
        // a_membership_part_refuses_bytes_that_name_no_value
        {
            assert!(
                serde_json::from_str::<Predicate>(r#"{"op":"in","key":"type","values":[]}"#)
                    .is_err(),
                "a membership in no value read back as one"
            );
            assert_eq!(
                serde_json::from_str::<Predicate>(r#"{"op":"in","key":"type","values":["note"]}"#)
                    .expect("a membership in one value"),
                Predicate::in_any("type", ["note".to_string()])
            );
        }
    }

    /// Cursors encode canonically in URL-safe base64, reject non-canonical/forged/unknown spellings, and map keys to paged rows.
    #[test]
    fn cursor_opaque_canonical_encoding_and_forged_rejection() {
        // a_cursor_is_one_opaque_string_a_client_passes_back_unchanged
        {
            for cursor in cursors() {
                let json = wire(&cursor);
                let text = serde_json::from_str::<String>(&json).expect("a cursor is a string");
                assert!(
                    text.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                    "a cursor is spelled outside the URL-safe alphabet: {text}"
                );
                assert!(!text.is_empty(), "a cursor is spelled as nothing");
                let back: Cursor = serde_json::from_str(&json).expect("reading a cursor back");
                assert_eq!(back, cursor);
                assert_eq!(back.key(), cursor.key());
                assert_eq!(back.snapshot(), cursor.snapshot());
            }
        }
        // a_cursor_spelled_any_other_way_names_no_position
        {
            let canonical = concat!(
                r#"{"snapshot":{"epoch":"e","generation":1,"schema_fingerprint":null,"#,
                r#""sidecar_revision":null},"key":{"row":"ordinal","path":"notes/a.md","of":"headings","index":3}}"#
            );
            let minted = Cursor::new(
                Snapshot::new("e", 1, None, None),
                CursorKey::ordinal("notes/a.md", CollectionSelector::Headings, 3),
            );
            assert_eq!(
                serde_json::from_str::<Cursor>(&opaque(canonical.as_bytes()))
                    .expect("the canonical spelling reads"),
                minted,
                "the canonical spelling is not the one the type mints"
            );
            assert_eq!(opaque(canonical.as_bytes()), wire(&minted));

            let lax = [
                // An extra field the fields do not hold.
                concat!(
                    r#"{"snapshot":{"epoch":"e","generation":1,"schema_fingerprint":null,"#,
                    r#""sidecar_revision":null},"key":{"row":"ordinal","path":"notes/a.md","of":"headings","index":3},"page":2}"#
                ),
                // The same fields in another order.
                concat!(
                    r#"{"key":{"row":"ordinal","path":"notes/a.md","of":"headings","index":3},"snapshot":{"epoch":"e","#,
                    r#""generation":1,"schema_fingerprint":null,"sidecar_revision":null}}"#
                ),
                // The optional parts left out rather than written null.
                r#"{"snapshot":{"epoch":"e","generation":1},"key":{"row":"ordinal","path":"notes/a.md","of":"headings","index":3}}"#,
            ];
            for spelling in lax {
                let read = serde_json::from_str::<Cursor>(&opaque(spelling.as_bytes()));
                let error = read.expect_err(&format!("`{spelling}` was read as a cursor"));
                assert!(
                    error.to_string().contains("names no position"),
                    "`{spelling}` refused with another account: {error}"
                );
            }
        }
        // a_cursor_records_today_after_its_other_fields_and_only_where_it_was_read
        {
            let day: norn_wire::CalendarDay = "2026-12-21".parse().expect("a calendar day");
            let order = Sort::new(SortKey::path(), Direction::Ascending);
            let plain = Cursor::new(
                Snapshot::new("e", 1, None, None),
                CursorKey::document(order, None, "notes/a.md"),
            );
            assert_eq!(plain.today(), None);
            let fields = concat!(
                r#"{"snapshot":{"epoch":"e","generation":1,"schema_fingerprint":null,"#,
                r#""sidecar_revision":null},"key":{"row":"document","order":{"key":{"by":"path"},"#,
                r#""direction":"ascending"},"sort":null,"path":"notes/a.md"}"#
            );
            assert_eq!(wire(&plain), opaque(format!("{fields}}}").as_bytes()));
            let dated = plain.clone().with_today(day);
            assert_eq!(
                wire(&dated),
                opaque(format!(r#"{fields},"today":"2026-12-21"}}"#).as_bytes())
            );
            let read: Cursor = serde_json::from_str(&wire(&dated)).expect("reading a cursor back");
            assert_eq!((read.today(), &read), (Some(day), &dated));
            let asked = dated.clone().with_query("q");
            assert_eq!(
                wire(&asked),
                opaque(format!(r#"{fields},"today":"2026-12-21","query":"q"}}"#).as_bytes())
            );
            let read: Cursor = serde_json::from_str(&wire(&asked)).expect("reading a cursor back");
            assert_eq!((read.query(), &read), (Some("q"), &asked));

            let retained = Cursor::retained_count(
                Snapshot::new("e", 1, None, None),
                [GroupKey::field("status")],
                [GroupEntry::value("open")],
                "result-1",
                "selection-1",
            )
            .with_today(day);
            round_trip(&retained);
            assert_eq!(retained.without_retained_count().today(), Some(day));

            // A null day, a day in another spelling, and a day on rows no
            // filter selects are cursors nobody minted.
            for forged in [
                format!(r#"{fields},"today":null}}"#),
                format!(r#"{fields},"today":"today"}}"#),
                concat!(
                    r#"{"snapshot":{"epoch":"e","generation":1,"schema_fingerprint":null,"#,
                    r#""sidecar_revision":null},"key":{"row":"facet","kind":"path_rule","#,
                    r#""key":"a"},"today":"2026-12-21"}"#
                )
                .to_string(),
            ] {
                let refused = serde_json::from_str::<Cursor>(&opaque(forged.as_bytes()))
                    .expect_err(&forged)
                    .to_string();
                assert!(refused.contains("names no position"), "{refused}");
            }
        }
        // a_tally_cursor_spelling_its_members_as_bare_texts_names_no_position
        {
            for group in [r#""open""#, "null", r#""missing""#] {
                for retained in ["", r#","retained_count":{"id":"r","binding":"b"}"#] {
                    let bare = [
                        r#"{"snapshot":{"epoch":"e","generation":1,"schema_fingerprint":null,"#,
                        r#""sidecar_revision":null},"key":{"row":"tally","by":[{"by":"field","#,
                        r#""key":"status"}],"group":["#,
                        group,
                        "]}",
                        retained,
                        "}",
                    ]
                    .concat();
                    let error = serde_json::from_str::<Cursor>(&opaque(bare.as_bytes()))
                        .expect_err("a member with no tag was read as an entry");
                    assert!(
                        error.to_string().contains("names no position"),
                        "`{bare}` refused with another account: {error}"
                    );
                }
            }
        }
        // a_cursor_nobody_minted_refuses_the_read
        {
            for text in ["", "not base64!", "Zg==", "Zh", "Zm9vYmFy"] {
                let json = serde_json::to_string(text).expect("a string as JSON");
                assert!(
                    serde_json::from_str::<Cursor>(&json).is_err(),
                    "`{text}` was read as a cursor"
                );
            }
            let unknown = concat!(
                r#"{"snapshot":{"epoch":"e","generation":1,"schema_fingerprint":null,"#,
                r#""sidecar_revision":null},"key":{"row":"shard","at":1}}"#
            );
            assert!(
                serde_json::from_str::<Cursor>(&opaque(unknown.as_bytes())).is_err(),
                "a cursor naming a row type nobody minted was read as one"
            );
        }
        // a_cursor_key_names_the_rows_it_is_a_position_among
        {
            let order = Sort::new(SortKey::path(), Direction::Ascending);
            let cases = [
                (
                    CursorKey::document(order, None, "notes/a.md"),
                    PagedRows::Document,
                ),
                (
                    CursorKey::hit(
                        RungSet::lexical(),
                        Score::new(0.5).expect("a finite score"),
                        "notes/a.md",
                    ),
                    PagedRows::Hit,
                ),
                (
                    CursorKey::tally([GroupKey::field("status")], [GroupEntry::value("open")]),
                    PagedRows::Tally,
                ),
                (
                    CursorKey::finding(FindingKind::UndeclaredTag, "notes/a.md", None, 1),
                    PagedRows::Finding,
                ),
                (
                    CursorKey::document_finding("notes/a.md", None, FindingKind::UndeclaredTag, 1),
                    PagedRows::DocumentFinding,
                ),
                (
                    CursorKey::facet(FacetKind::PathRule, "notes/**"),
                    PagedRows::Facet,
                ),
                (
                    CursorKey::repair_document("notes/a.md"),
                    PagedRows::RepairDocument,
                ),
                (
                    CursorKey::ordinal("notes/a.md", CollectionSelector::Links, 3),
                    PagedRows::Collection {
                        of: CollectionSelector::Links,
                    },
                ),
            ];
            for (key, rows) in cases {
                assert_eq!(key.rows(), rows, "{key:?}");
            }
        }
    }

    /// Score rejects NaN/infinity/overflowing floats and hit cursors round-trip finite scores bit-for-bit.
    #[test]
    fn hit_cursor_score_finiteness_and_bit_exact_round_trip() {
        // a_score_that_is_not_finite_is_no_score
        {
            for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                assert_eq!(Score::new(value), Err(NonFiniteScore), "{value} built");
            }
            assert_eq!(score(0.5).get(), 0.5);
            round_trip(&score(0.5));
            assert_eq!(wire(&score(0.5)), "0.5");

            // The read path is the constructor, so it refuses every non-finite value
            // a format can hand it. JSON spells none of the three, so the value is
            // handed to the read path directly, the way a format that does spell them
            // would hand it over.
            for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let number: F64Deserializer<ValueError> = value.into_deserializer();
                assert!(
                    Score::deserialize(number).is_err(),
                    "{value} was read back as a score"
                );
            }
            // A JSON literal out of the range a double holds is the nearest thing
            // JSON itself spells, and it is no score either.
            for spelling in ["1e400", "-1e400"] {
                assert!(
                    serde_json::from_str::<Score>(spelling).is_err(),
                    "`{spelling}` was read as a score"
                );
            }
            let overflowing = concat!(
                r#"{"snapshot":{"epoch":"e","generation":1,"schema_fingerprint":null,"#,
                r#""sidecar_revision":null},"key":{"row":"hit","ladder":["lexical"],"score":1e400,"path":"a.md"}}"#
            );
            assert!(
                serde_json::from_str::<Cursor>(&opaque(overflowing.as_bytes())).is_err(),
                "a cursor scored beyond a double was read as one"
            );
        }
        // a_hit_cursor_carries_its_score_bit_for_bit
        {
            let mut bits: u64 = 0x9E37_79B9_7F4A_7C15;
            let mut spread = Vec::new();
            for _ in 0..20_000 {
                // A 64-bit linear congruential step, so the doubles are the same on
                // every run and reach every exponent.
                bits = bits
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                spread.push(f64::from_bits(bits));
                spread.push(f64::from_bits(bits) * 1e-300_f64.max(f64::MIN_POSITIVE));
                spread.push((bits >> 11) as f64 / (1u64 << 53) as f64 * 1e-5);
            }
            for value in spread.into_iter().filter(|value| value.is_finite()) {
                let cursor = Cursor::new(
                    Snapshot::new("epoch-1", 3, None, None),
                    CursorKey::hit(RungSet::lexical(), score(value), "notes/a.md"),
                );
                let json = wire(&cursor);
                let back: Cursor = serde_json::from_str(&json).unwrap_or_else(|error| {
                    panic!("the cursor scored {value:e} did not read back: {error}")
                });
                let CursorKey::Hit { score: read, .. } = back.key() else {
                    panic!("a hit cursor read back as {:?}", back.key());
                };
                assert_eq!(
                    read.get().to_bits(),
                    value.to_bits(),
                    "the cursor scored {value:e} read back as {:e}",
                    read.get()
                );
            }
        }
    }

    /// Continuation movement detection and order/ladder change refusals follow every snapshot rule.
    #[test]
    fn cursor_continuation_movement_and_order_change_refusals() {
        // an_unmoved_establishment_reports_nothing
        {
            let exact = Snapshot::new("epoch-1", 12, Some("fp-1".to_string()), Some(sidecar(4)));
            assert_eq!(minted().continuation(&exact), Ok(vec![]));
        }
        // a_rebuilt_database_reports_the_epoch_and_not_the_generation
        {
            let rebuilt = Snapshot::new("epoch-2", 3, Some("fp-1".to_string()), Some(sidecar(4)));
            assert_eq!(minted().continuation(&rebuilt), Ok(vec![Moved::Epoch]));
        }
        // a_generation_that_differs_in_either_direction_reports_the_generation
        {
            for generation in [13, 11] {
                let written = Snapshot::new(
                    "epoch-1",
                    generation,
                    Some("fp-1".to_string()),
                    Some(sidecar(4)),
                );
                assert_eq!(
                    minted().continuation(&written),
                    Ok(vec![Moved::Generation]),
                    "generation {generation} was not reported as moved"
                );
            }
        }
        // a_sidecar_moves_with_its_revision_and_with_its_epoch
        {
            let drained = Snapshot::new("epoch-1", 12, Some("fp-1".to_string()), Some(sidecar(5)));
            assert_eq!(
                minted().continuation(&drained),
                Ok(vec![Moved::SidecarRevision])
            );
            let rebuilt = Snapshot::new(
                "epoch-1",
                12,
                Some("fp-1".to_string()),
                Some(SidecarRevision::new("sidecar-2", 4)),
            );
            assert_eq!(
                minted().continuation(&rebuilt),
                Ok(vec![Moved::SidecarRevision]),
                "an equal revision under another sidecar epoch was read as the same state"
            );
            let gone = Snapshot::new("epoch-1", 12, Some("fp-1".to_string()), None);
            assert_eq!(
                minted().continuation(&gone),
                Ok(vec![Moved::SidecarRevision])
            );
        }
        // a_cursor_that_read_no_sidecar_reports_nothing_about_one
        {
            let without = Cursor::new(
                Snapshot::new("epoch-1", 12, Some("fp-1".to_string()), None),
                CursorKey::ordinal("notes/a.md", CollectionSelector::Headings, 1),
            );
            for revision in [None, Some(sidecar(4))] {
                assert_eq!(
                    without.continuation(&Snapshot::new(
                        "epoch-1",
                        12,
                        Some("fp-1".to_string()),
                        revision.clone()
                    )),
                    Ok(vec![]),
                    "a cursor that read no sidecar reported one at {revision:?}"
                );
            }
        }
        // a_continuation_reports_every_part_in_one_fixed_order
        {
            let inside = Snapshot::new("epoch-1", 99, Some("fp-1".to_string()), Some(sidecar(5)));
            assert_eq!(
                minted().continuation(&inside),
                Ok(vec![Moved::Generation, Moved::SidecarRevision])
            );
            let rebuilt = Snapshot::new(
                "epoch-2",
                99,
                Some("fp-1".to_string()),
                Some(SidecarRevision::new("sidecar-2", 4)),
            );
            assert_eq!(
                minted().continuation(&rebuilt),
                Ok(vec![Moved::Epoch, Moved::SidecarRevision])
            );
        }
        // a_changed_orders_pair_is_one_pair_of_one_row_kind
        {
            let documents = CursorOrderChanged::minted_raw(None).in_orders(
                Sort::new(SortKey::field("due"), Direction::Ascending),
                Sort::new(SortKey::field("due"), Direction::Descending),
            );
            assert_eq!(
                wire(&documents),
                concat!(
                    r#"{"minted_under":null,"current":null,"orders":{"row":"document","#,
                    r#""cursor":{"key":{"by":"field","key":"due"},"direction":"ascending"},"#,
                    r#""request":{"key":{"by":"field","key":"due"},"direction":"descending"}}}"#
                )
            );
            let hits =
                CursorOrderChanged::minted_raw(None).in_ladders(RungSet::lexical(), fused_ladder());
            assert_eq!(
                wire(&hits),
                concat!(
                    r#"{"minted_under":null,"current":null,"orders":{"row":"hit","#,
                    r#""cursor":["lexical"],"request":["lexical","vector"]}}"#
                )
            );
            for changed in [&documents, &hits] {
                round_trip(changed);
            }
            assert_eq!(
                documents
                    .clone()
                    .in_ladders(RungSet::lexical(), fused_ladder()),
                hits,
                "a change named a second pair beside the first"
            );
            for half in [
                r#"{"minted_under":null,"current":null,"orders":{"row":"document","cursor":{"key":{"by":"path"},"direction":"ascending"}}}"#,
                r#"{"minted_under":null,"current":null,"orders":{"row":"hit","cursor":["lexical"]}}"#,
                r#"{"minted_under":null,"current":null,"orders":{"row":"hit","cursor":{"key":{"by":"path"},"direction":"ascending"},"request":{"key":{"by":"path"},"direction":"ascending"}}}"#,
            ] {
                assert!(
                    serde_json::from_str::<CursorOrderChanged>(half).is_err(),
                    "`{half}` parsed as a pair"
                );
            }
        }
        // a_hit_cursor_continued_under_another_ladder_is_refused_naming_both
        {
            let snapshot = || Snapshot::new("epoch-1", 12, None, Some(sidecar(4)));
            let lexical = Cursor::new(
                snapshot(),
                CursorKey::hit(RungSet::lexical(), score(0.5), "notes/a.md"),
            );
            assert_eq!(
                lexical.ranked_continuation(&snapshot(), &fused_ladder()),
                Some(Err(CursorOrderChanged::minted_raw(None)
                    .in_ladders(RungSet::lexical(), fused_ladder())))
            );
            let resumed = |now: &Snapshot| {
                let resume = lexical
                    .ranked_continuation(now, &RungSet::lexical())
                    .expect("a hit cursor continues a ranking")
                    .expect("a hit cursor continued under its own ladder");
                (resume.score, resume.path.to_string(), resume.moved)
            };
            assert_eq!(
                resumed(&snapshot()),
                (score(0.5), "notes/a.md".to_string(), vec![])
            );
            let drained = Snapshot::new("epoch-1", 13, None, Some(sidecar(5)));
            assert_eq!(
                resumed(&drained),
                (
                    score(0.5),
                    "notes/a.md".to_string(),
                    vec![Moved::Generation, Moved::SidecarRevision]
                )
            );

            let typed = Cursor::new(
                Snapshot::new("epoch-1", 12, Some("fp-1".to_string()), None),
                CursorKey::hit(fused_ladder(), score(0.5), "notes/a.md"),
            );
            let unfingerprinted = Snapshot::new("epoch-1", 12, None, None);
            assert_eq!(
                typed.ranked_continuation(&unfingerprinted, &fused_ladder()),
                Some(Err(CursorOrderChanged::new("fp-1", None)
                    .in_ladders(fused_ladder(), fused_ladder())))
            );
            assert_eq!(
                typed.ranked_continuation(&unfingerprinted, &RungSet::lexical()),
                Some(Err(CursorOrderChanged::new("fp-1", None)
                    .in_ladders(fused_ladder(), RungSet::lexical())))
            );
        }
        // a_cursor_that_is_no_hits_is_no_ranked_continuation
        {
            let now = Snapshot::new("epoch-1", 12, Some("fp-1".to_string()), Some(sidecar(4)));
            for key in cursor_keys()
                .into_iter()
                .filter(|key| !matches!(key, CursorKey::Hit { .. }))
            {
                assert_eq!(
                    Cursor::new(now.clone(), key.clone())
                        .ranked_continuation(&now, &RungSet::lexical()),
                    None,
                    "the cursor keyed {key:?} continued a ranking"
                );
            }
        }
        // a_changed_order_refuses_the_continuation
        {
            let typed = Cursor::new(
                Snapshot::new("epoch-1", 12, Some("fp-1".to_string()), None),
                CursorKey::ordinal("notes/a.md", CollectionSelector::Headings, 1),
            );
            assert_eq!(
                typed.continuation(&Snapshot::new(
                    "epoch-1",
                    12,
                    Some("fp-2".to_string()),
                    None
                )),
                Err(CursorOrderChanged::new("fp-1", Some("fp-2".to_string())))
            );
            assert_eq!(
                typed.continuation(&Snapshot::new("epoch-1", 12, None, None)),
                Err(CursorOrderChanged::new("fp-1", None)),
                "a typed cursor continued where no fingerprint stands was answered"
            );
        }
        // a_raw_order_never_changes
        {
            let raw = Cursor::new(
                Snapshot::new("epoch-1", 12, None, None),
                CursorKey::ordinal("notes/a.md", CollectionSelector::Headings, 1),
            );
            for fingerprint in [None, Some("fp-1".to_string()), Some("fp-2".to_string())] {
                assert_eq!(
                    raw.continuation(&Snapshot::new("epoch-1", 12, fingerprint, None)),
                    Ok(vec![]),
                    "a raw order was reported as changed"
                );
            }
        }
    }

    /// RungSet, RungSelection, and LadderDeclaration enforce retrieval-rung floors, deduplication, and ladder ordering.
    #[test]
    fn rung_set_and_rung_selection_validation_boundaries() {
        // a_rung_set_holding_no_retrieval_rung_is_no_ladder
        {
            for enhancers in [
                vec![],
                vec![Rung::Rerank],
                vec![Rung::Expansion],
                vec![Rung::Expansion, Rung::Rerank],
            ] {
                assert_eq!(
                    RungSet::of(enhancers.clone()),
                    Err(NoRetrievalRung),
                    "{enhancers:?} built as a ladder"
                );
            }
            assert_eq!(
                NoRetrievalRung::to_string(&NoRetrievalRung),
                "a search runs at least one retrieval rung: lexical or vector"
            );
            for unladdered in ["[]", r#"["rerank"]"#, r#"["expansion","rerank"]"#] {
                assert!(
                    serde_json::from_str::<RungSet>(unladdered).is_err(),
                    "`{unladdered}` read back as a ladder"
                );
            }
            assert_eq!(wire(&RungSet::lexical()), r#"["lexical"]"#);
            for (spelled, rungs) in [
                (r#"["vector"]"#, vec![Rung::Vector]),
                (r#"["vector","rerank"]"#, vec![Rung::Vector, Rung::Rerank]),
                (
                    r#"["lexical","expansion"]"#,
                    vec![Rung::Lexical, Rung::Expansion],
                ),
            ] {
                assert_eq!(
                    serde_json::from_str::<RungSet>(spelled)
                        .expect("a ladder holding a retrieval rung"),
                    RungSet::of(rungs).expect("a ladder holding a retrieval rung")
                );
            }
            assert!(
                serde_json::from_str::<RungSet>(r#"["hybrid"]"#).is_err(),
                "a preset spelling read back as a rung"
            );
            round_trip(&RungSet::of(rungs()).expect("a ladder holding a retrieval rung"));
        }
        // the_retrieval_rungs_are_the_lexical_floor_and_vectors
        {
            let retrieving: Vec<Rung> = rungs()
                .into_iter()
                .filter(|rung| rung.retrieves())
                .collect();
            assert_eq!(retrieving, [Rung::Lexical, Rung::Vector]);
        }
        // a_rung_named_twice_is_refused_on_read
        {
            for twice in [
                r#"["lexical","lexical"]"#,
                r#"["lexical","vector","lexical"]"#,
            ] {
                assert!(
                    serde_json::from_str::<RungSet>(twice).is_err(),
                    "`{twice}` read back as a set"
                );
            }
            for twice in [
                r#"{"select":"exactly","rungs":["lexical","lexical"]}"#,
                r#"{"select":"enabled","without":["vector","vector"]}"#,
                r#"{"select":"enabled","without":["rerank","vector","rerank"]}"#,
            ] {
                assert!(
                    serde_json::from_str::<RungSelection>(twice).is_err(),
                    "`{twice}` read back as a selection"
                );
            }
            assert!(
                serde_json::from_str::<RungSelection>(
                    r#"{"select":"enabled","without":["rerank","vector"]}"#
                )
                .is_ok(),
                "a subtraction naming each rung once was refused"
            );
        }
        // a_subtraction_of_every_retrieval_rung_is_refused
        {
            for every in [
                vec![Rung::Lexical, Rung::Vector],
                vec![Rung::Lexical, Rung::Vector, Rung::Rerank],
            ] {
                assert_eq!(
                    RungSelection::enabled_without(every.clone()),
                    Err(NoRetrievalRung),
                    "{every:?} built as a subtraction"
                );
            }
            for every in [
                r#"{"select":"enabled","without":["lexical","vector"]}"#,
                r#"{"select":"enabled","without":["vector","lexical","expansion"]}"#,
            ] {
                assert!(
                    serde_json::from_str::<RungSelection>(every).is_err(),
                    "`{every}` read back as a selection"
                );
            }
            for rung in [Rung::Lexical, Rung::Vector] {
                round_trip(
                    &RungSelection::enabled_without([rung])
                        .expect("a subtraction leaving a retrieval rung"),
                );
            }
        }
        // a_rung_selection_subtracts_from_the_enabled_set_or_names_one_exactly
        {
            for selection in rung_selections() {
                round_trip(&selection);
            }
            assert_eq!(
                wire(&RungSelection::enabled()),
                r#"{"select":"enabled","without":[]}"#
            );
            assert_eq!(
                wire(
                    &RungSelection::enabled_without([Rung::Rerank, Rung::Vector])
                        .expect("a subtraction leaving a retrieval rung")
                ),
                r#"{"select":"enabled","without":["vector","rerank"]}"#
            );
            assert_eq!(
                wire(&RungSelection::exactly(RungSet::lexical())),
                r#"{"select":"exactly","rungs":["lexical"]}"#
            );
            for combined in [
                r#"{"select":"exactly","rungs":["lexical"],"without":["vector"]}"#,
                r#"{"select":"enabled","without":["vector"],"rungs":["lexical"]}"#,
            ] {
                assert!(
                    serde_json::from_str::<RungSelection>(combined).is_err(),
                    "`{combined}` read back as a selection"
                );
            }
            for lax in [
                r#"{"select":"exactly","rungs":[]}"#,
                r#"{"select":"exactly","rungs":["rerank"]}"#,
                r#"{"select":"hybrid"}"#,
                r#"{"select":"enabled"}"#,
            ] {
                assert!(
                    serde_json::from_str::<RungSelection>(lax).is_err(),
                    "`{lax}` read back as a selection"
                );
            }
        }
        // a_rung_set_is_the_resolved_set_in_ladder_order
        {
            let named = RungSet::of([Rung::Rerank, Rung::Lexical, Rung::Rerank, Rung::Vector])
                .expect("a ladder that runs a rung");
            assert_eq!(wire(&named), r#"["lexical","vector","rerank"]"#);
        }
        // a_ladder_declaration_is_a_ladder_in_ladder_order
        {
            let model = || ModelIdentity::new("stub", "1");
            let vector = || RungReport::vector(model(), Freshness::trailing(0));
            for (rungs, refusal) in [
                (vec![], MalformedLadder::NoRetrievalRung),
                (
                    vec![RungReport::rerank(model())],
                    MalformedLadder::NoRetrievalRung,
                ),
                (
                    vec![RungReport::expansion(model()), RungReport::rerank(model())],
                    MalformedLadder::NoRetrievalRung,
                ),
                (
                    vec![RungReport::lexical(), RungReport::lexical()],
                    MalformedLadder::OutOfLadderOrder,
                ),
                (
                    vec![vector(), RungReport::lexical()],
                    MalformedLadder::OutOfLadderOrder,
                ),
                (
                    vec![RungReport::lexical(), vector(), vector()],
                    MalformedLadder::OutOfLadderOrder,
                ),
            ] {
                let named: Vec<Rung> = rungs.iter().map(RungReport::rung).collect();
                assert_eq!(
                    LadderDeclaration::new(rungs.clone(), true),
                    Err(refusal),
                    "{named:?} declared as a ladder"
                );
            }
            for malformed in [
                r#"{"rungs":[],"repeatable":true}"#,
                r#"{"rungs":[{"rung":"rerank","model":{"id":"stub","version":"1"}}],"repeatable":true}"#,
                r#"{"rungs":[{"rung":"lexical"},{"rung":"lexical"}],"repeatable":true}"#,
                r#"{"rungs":[{"rung":"vector","model":{"id":"stub","version":"1"},"freshness":{"state":"rescanning"}},{"rung":"lexical"}],"repeatable":true}"#,
            ] {
                assert!(
                    serde_json::from_str::<LadderDeclaration>(malformed).is_err(),
                    "`{malformed}` read back as a ladder"
                );
            }
            assert_eq!(LadderDeclaration::lexical().rung_set(), RungSet::lexical());
            for ladder in ladder_declarations() {
                let declared: Vec<Rung> = ladder.rungs().iter().map(RungReport::rung).collect();
                assert_eq!(
                    ladder.rung_set(),
                    RungSet::of(declared).expect("a declared ladder holds a retrieval rung")
                );
            }
        }
    }

    /// LinkRow enforces addressing classification, health/targets consistency, loading invariants, TargetGap::Marked, and candidate head bounds.
    #[test]
    fn link_row_addressing_health_and_bound_refusals() {
        // a_links_family_takes_its_target_and_its_form_chooses_where_it_is_read
        {
            use LinkFamily::{Markdown, Wikilink};
            for (family, protocol, target, address) in [
                (
                    Markdown,
                    Some("https"),
                    "example.com",
                    LinkAddress::Elsewhere,
                ),
                (
                    Wikilink,
                    Some("https"),
                    "example.com",
                    LinkAddress::Elsewhere,
                ),
                (
                    Wikilink,
                    Some("vault"),
                    "notes/x",
                    LinkAddress::RootedName("notes/x".into()),
                ),
                (
                    Wikilink,
                    Some("vault"),
                    "notes/my%20x.md?raw=1",
                    LinkAddress::RootedName("notes/my%20x.md?raw=1".into()),
                ),
                (
                    Markdown,
                    Some("vault"),
                    "notes/my%20x.md?raw=1",
                    LinkAddress::RootedName("notes/my x.md".into()),
                ),
                (Wikilink, None, "", LinkAddress::HoldingDocument),
                (Markdown, None, "", LinkAddress::HoldingDocument),
                (Markdown, None, "?x=1", LinkAddress::HoldingDocument),
                (
                    Wikilink,
                    None,
                    "notes/x",
                    LinkAddress::Suffix("notes/x".into()),
                ),
                (
                    Wikilink,
                    None,
                    "mailto:x",
                    LinkAddress::Suffix("mailto:x".into()),
                ),
                (
                    Wikilink,
                    None,
                    "space%20name",
                    LinkAddress::Suffix("space%20name".into()),
                ),
                (Wikilink, None, "./x", LinkAddress::Relative("./x".into())),
                (
                    Wikilink,
                    None,
                    "../t/x",
                    LinkAddress::Relative("../t/x".into()),
                ),
                (
                    Wikilink,
                    None,
                    "/a/b/x",
                    LinkAddress::Rooted("a/b/x".into()),
                ),
                (
                    Markdown,
                    None,
                    "mailto:someone@example.com",
                    LinkAddress::Elsewhere,
                ),
                (Markdown, None, "tel:", LinkAddress::Elsewhere),
                (
                    Markdown,
                    None,
                    "Note+1.x-y:draft.md",
                    LinkAddress::Elsewhere,
                ),
                (
                    Markdown,
                    None,
                    "a/b:c.md",
                    LinkAddress::Suffix("a/b:c.md".into()),
                ),
                (
                    Markdown,
                    None,
                    "1a:b.md",
                    LinkAddress::Suffix("1a:b.md".into()),
                ),
                (Markdown, None, ":b.md", LinkAddress::Suffix(":b.md".into())),
                (
                    Markdown,
                    None,
                    "q.md?x=1",
                    LinkAddress::Suffix("q.md".into()),
                ),
                (Markdown, None, "t", LinkAddress::Suffix("t".into())),
                (
                    Markdown,
                    None,
                    "../x.md",
                    LinkAddress::Relative("../x.md".into()),
                ),
                (
                    Markdown,
                    None,
                    "./x.md",
                    LinkAddress::Relative("./x.md".into()),
                ),
                (Markdown, None, "/x.md", LinkAddress::Rooted("x.md".into())),
                (
                    Markdown,
                    None,
                    "../t/space%20name.md",
                    LinkAddress::Relative("../t/space name.md".into()),
                ),
                (
                    Markdown,
                    None,
                    "../t/percent%25name.md",
                    LinkAddress::Relative("../t/percent%name.md".into()),
                ),
                (
                    Markdown,
                    None,
                    "100%.md",
                    LinkAddress::Suffix("100%.md".into()),
                ),
                (
                    Markdown,
                    None,
                    "a%2Fb.md",
                    LinkAddress::Unnameable("a%2Fb.md"),
                ),
                (
                    Markdown,
                    None,
                    "%2E%2E/x.md",
                    LinkAddress::Unnameable("%2E%2E/x.md"),
                ),
                (Markdown, None, "%FF.md", LinkAddress::Unnameable("%FF.md")),
            ] {
                assert_eq!(
                    LinkAddress::of(family, protocol, target),
                    address,
                    "{family:?} {protocol:?} `{target}`"
                );
            }
        }
        // a_link_is_judged_by_resolving_it_first
        {
            use LinkFamily::{Markdown, Wikilink};
            let judged = |family, protocol: Option<&str>, target: &str, total: u64| {
                let candidates: Vec<Candidate> = (0..total)
                    .map(|index| candidate(&format!("notes/c{index}")))
                    .collect();
                LinkRow::new(
                    family,
                    false,
                    protocol.map(str::to_string),
                    target,
                    None,
                    None,
                    Some(span()),
                    head(candidates, total),
                )
            };
            for (family, protocol, target) in [
                (Markdown, Some("https"), "example.com/page"),
                (Wikilink, Some("https"), "example.com/wiki"),
                (Markdown, None, "mailto:someone@example.com"),
                (Markdown, None, "tel:+1-555-0100"),
            ] {
                let label = format!("{family:?} {protocol:?} `{target}`");
                assert_eq!(
                    judged(family, protocol, target, 0)
                        .unwrap_or_else(|error| panic!("{label} resolving to 0: {error}"))
                        .health(),
                    LinkHealth::NotJudged,
                    "{label}"
                );
                for total in [1, 2] {
                    assert!(
                        judged(family, protocol, target, total).is_err(),
                        "{label} addressed elsewhere accepted a head of {total}"
                    );
                }
            }
            for (family, protocol, target, unresolved) in [
                (Wikilink, None, "picture.png", LinkHealth::Broken),
                (Markdown, None, "assets/pic.png", LinkHealth::Broken),
                (Markdown, None, "pic.png?size=2", LinkHealth::Broken),
                (Wikilink, None, "archive.tar.gz", LinkHealth::Broken),
                (Wikilink, None, "v1.2", LinkHealth::Broken),
                (
                    Wikilink,
                    Some("vault"),
                    "assets/pic.png",
                    LinkHealth::Broken,
                ),
                (Wikilink, None, "notes", LinkHealth::Broken),
                (Markdown, None, "notes.md", LinkHealth::Broken),
                (Wikilink, None, "Notes.MD", LinkHealth::Broken),
                (Wikilink, None, "a.b/c", LinkHealth::Broken),
                (Wikilink, None, ".hidden", LinkHealth::Broken),
                (Wikilink, None, "note:draft", LinkHealth::Broken),
                (Markdown, None, "../x/my%20note.md", LinkHealth::Broken),
                (Markdown, None, "", LinkHealth::Broken),
                (Wikilink, Some("vault"), "Notes", LinkHealth::Broken),
            ] {
                let label = format!("{family:?} {protocol:?} `{target}`");
                assert_eq!(
                    judged(family, protocol, target, 0)
                        .unwrap_or_else(|error| panic!("{label} resolving to 0: {error}"))
                        .health(),
                    unresolved,
                    "{label}"
                );
                assert_eq!(
                    judged(family, protocol, target, 1)
                        .unwrap_or_else(|error| panic!("{label} resolving to 1: {error}"))
                        .health(),
                    LinkHealth::Healthy,
                    "{label}"
                );
                assert_eq!(
                    judged(family, protocol, target, 2)
                        .unwrap_or_else(|error| panic!("{label} resolving to 2: {error}"))
                        .health(),
                    LinkHealth::Ambiguous,
                    "{label}"
                );
            }
        }
        // link_row_new_accepts_a_head_only_where_its_address_names_documents
        {
            use LinkFamily::{Markdown, Wikilink};
            for (family, protocol, target) in [
                (Markdown, Some("https"), "example.com"),
                (Wikilink, Some("https"), "example.com"),
                (Markdown, None, "mailto:someone@example.com"),
                (Wikilink, Some("vault"), "notes/x"),
                (Markdown, Some("vault"), "notes/x.md?raw=1"),
                (Wikilink, None, ""),
                (Markdown, None, ""),
                (Wikilink, None, "notes/x"),
                (Markdown, None, "notes/x.md"),
                (Markdown, None, "/notes/x.md"),
                (Markdown, None, "picture.png"),
            ] {
                let elsewhere = LinkAddress::of(family, protocol, target) == LinkAddress::Elsewhere;
                let label = format!("{family:?} {protocol:?} `{target}`");
                for total in [0, 1, 2] {
                    let candidates: Vec<Candidate> = (0..total)
                        .map(|index| candidate(&format!("notes/c{index}")))
                        .collect();
                    let row = LinkRow::new(
                        family,
                        false,
                        protocol.map(str::to_string),
                        target,
                        None,
                        None,
                        Some(span()),
                        head(candidates, total),
                    );
                    if elsewhere && total != 0 {
                        let refusal: ElsewhereNamesDocuments =
                            row.expect_err(&format!("{label} accepted a head of {total}"));
                        assert_eq!(refusal.total(), total, "{label} resolving to {total}");
                    } else {
                        round_trip(&row.unwrap_or_else(|error| {
                            panic!("{label} resolving to {total}: {error}")
                        }));
                    }
                }
            }
        }
        // a_links_judgement_is_read_back_off_its_addressing
        {
            let json = addressed_row_json(Some("https"), "example.com", "not_judged", &[], 0);
            let read: LinkRow = serde_json::from_str(&json)
                .unwrap_or_else(|error| panic!("reading {json}: {error}"));
            assert_eq!(read.health(), LinkHealth::NotJudged);
            let json = addressed_row_json(
                None,
                "pic.png",
                "healthy",
                &candidate_values(&["pic.png"]),
                1,
            );
            let read: LinkRow = serde_json::from_str(&json)
                .unwrap_or_else(|error| panic!("reading {json}: {error}"));
            assert_eq!(read.health(), LinkHealth::Healthy);
            let json = addressed_row_json(None, "pic.png", "broken", &[], 0);
            let read: LinkRow = serde_json::from_str(&json).expect("a missing file is broken");
            assert_eq!(read.health(), LinkHealth::Broken);
            for json in [
                addressed_row_json(Some("https"), "example.com", "broken", &[], 0),
                addressed_row_json(
                    Some("https"),
                    "example.com",
                    "not_judged",
                    &candidate_values(&["example.md"]),
                    1,
                ),
                addressed_row_json(None, "pic.png", "not_judged", &[], 0),
                addressed_row_json(None, "notes", "not_judged", &[], 0),
                addressed_row_json(
                    None,
                    "pic.png",
                    "not_judged",
                    &candidate_values(&["pic.png"]),
                    1,
                ),
            ] {
                assert!(
                    serde_json::from_str::<LinkRow>(&json).is_err(),
                    "reading {json} produced a row whose judgement is not its addressing's"
                );
            }
        }
        // a_links_health_is_the_heads_total_rather_than_its_length
        {
            let nine: Vec<Candidate> = (0..9)
                .map(|index| candidate(&format!("notes/g{index}")))
                .collect();
            let five_of_nine = head(nine.clone(), 9);
            assert_eq!(five_of_nine.candidates().len(), CANDIDATE_HEAD);
            assert_eq!(link_row(five_of_nine).health(), LinkHealth::Ambiguous);
            let one_of_nine = head(nine.into_iter().take(1), 9);
            assert_eq!(link_row(one_of_nine).health(), LinkHealth::Ambiguous);
            assert_eq!(
                link_row(head([candidate("notes/a")], 1)).health(),
                LinkHealth::Healthy
            );
            assert_eq!(link_row(head([], 0)).health(), LinkHealth::Broken);
        }
        // a_link_whose_health_is_not_its_targets_refuses_the_read
        {
            for (health, paths, total) in [
                ("broken", &[][..], 0),
                ("healthy", &["notes/a.md"][..], 1),
                ("ambiguous", &["notes/a.md", "archive/a.md"][..], 2),
                ("ambiguous", &["notes/a.md"][..], 9),
            ] {
                let json = link_row_json(health, &candidate_values(paths), total);
                assert!(
                    serde_json::from_str::<LinkRow>(&json).is_ok(),
                    "reading {json} refused a row whose halves agree"
                );
            }
            for (health, paths, total) in [
                ("healthy", &[][..], 0),
                ("broken", &["notes/a.md"][..], 1),
                ("healthy", &["notes/a.md", "archive/a.md"][..], 2),
                ("healthy", &["notes/a.md"][..], 9),
            ] {
                let json = link_row_json(health, &candidate_values(paths), total);
                assert!(
                    serde_json::from_str::<LinkRow>(&json).is_err(),
                    "reading {json} produced a row whose halves disagree"
                );
            }
        }
        // a_link_row_whose_head_is_wider_than_the_bound_refuses_the_read
        {
            let nine: Vec<serde_json::Value> = (0..9)
                .map(|index| serde_json::json!({"path": format!("notes/g{index}.md"), "suffix": "g"}))
                .collect();
            let json = link_row_json("ambiguous", &nine, 9);
            assert!(
                serde_json::from_str::<LinkRow>(&json).is_err(),
                "reading {json} produced a link row no bound covers"
            );
            let json = link_row_json("ambiguous", &nine[..CANDIDATE_HEAD], 9);
            let read: LinkRow = serde_json::from_str(&json)
                .unwrap_or_else(|error| panic!("reading {json}: {error}"));
            assert_eq!(
                read.targets.as_ref().unwrap().candidates().len(),
                CANDIDATE_HEAD
            );
            assert_eq!(read.targets.as_ref().unwrap().total(), 9);
            assert!(read.targets.as_ref().unwrap().is_truncated());
            assert_eq!(read.health(), LinkHealth::Ambiguous);
        }
        // a_missing_path_beneath_a_mark_round_trips_as_not_judged
        {
            use norn_wire::TargetGap;

            let row = LinkRow::new(
                LinkFamily::Markdown,
                false,
                None,
                "/Locked/missing.md",
                None,
                None,
                None,
                no_head(),
            )
            .unwrap()
            .with_target_gap(TargetGap::Marked);
            assert_eq!(row.health(), LinkHealth::NotJudged);
            assert_eq!(serde_json::to_value(&row).unwrap()["health"], "not_judged");
            round_trip(&row);
            let held = LinkRow::new(
                LinkFamily::Markdown,
                false,
                None,
                "/Locked/held.md",
                None,
                None,
                None,
                CandidateHead::new(vec![Candidate::new(path("Locked/held.md"), "held")], 1)
                    .unwrap(),
            )
            .unwrap()
            .with_target_gap(TargetGap::Marked);
            assert_eq!(held.health(), LinkHealth::Healthy);
        }
        // a_loading_link_carries_no_targets
        {
            let loading = serde_json::json!({"family":"wikilink","embed":false,"protocol":null,"target":"note","title":null,"anchor":null,"span":null,"targets":null,"health":"loading"});
            let constructed = LinkRow::new(
                LinkFamily::Wikilink,
                false,
                None,
                "note",
                None,
                None,
                None,
                None,
            )
            .unwrap();
            assert_eq!(constructed.health(), LinkHealth::Loading);
            assert!(constructed.targets.is_none());
            assert_eq!(serde_json::to_value(&constructed).unwrap(), loading);
            let row: LinkRow = serde_json::from_value(loading.clone()).unwrap();
            assert_eq!(serde_json::to_value(row).unwrap(), loading);
            let mut invalid = loading.clone();
            invalid["health"] = serde_json::json!("broken");
            assert!(serde_json::from_value::<LinkRow>(invalid).is_err());
            let mut invalid = loading;
            invalid["targets"] = serde_json::json!({"candidates":[],"total":0});
            assert!(serde_json::from_value::<LinkRow>(invalid).is_err());
        }
    }

    /// CandidateHead, ValueHead, Collection, and RuleSet enforce truncation ceilings, UTF-8 boundaries, totals, and canonical rule ordering.
    #[test]
    fn candidate_head_value_head_collection_and_rule_set_bounds() {
        // a_collection_total_below_its_items_heads_nothing
        {
            let refusal = Collection::new(
                vec![BlockRow::new("a1", None), BlockRow::new("a2", None)],
                1,
            )
            .expect_err("a total below its items");
            assert_eq!(refusal.head(), 2);
            assert_eq!(refusal.total(), 1);
            assert_eq!(
                TotalBelowHead::to_string(&refusal),
                "a head of 2 cannot be the head of 1"
            );
            assert!(
                serde_json::from_str::<Collection<BlockRow>>(
                    r#"{"items":[{"id":"a1","span":null},{"id":"a2","span":null}],"total":1}"#
                )
                .is_err(),
                "a collection claiming a total below its items read back"
            );
            assert!(
                serde_json::from_str::<Collection<BlockRow>>(
                    r#"{"items":[{"id":"a1","span":null},{"id":"a2","span":null}],"total":2}"#
                )
                .is_ok(),
                "a collection whose total is its own count refused the read"
            );
        }
        // a_candidate_list_is_bounded_at_the_head_wherever_it_is_built
        {
            let many: Vec<Candidate> = (0..12)
                .map(|index| candidate(&format!("notes/g{index}")))
                .collect();
            let bounded = head(many, 12);
            assert_eq!(bounded.candidates().len(), CANDIDATE_HEAD);
            assert_eq!(bounded.total(), 12);
            assert!(bounded.is_truncated());

            let row = FindingRow::new(
                1,
                FindingKind::UndeclaredTag,
                Severity::Error,
                path("notes/a.md"),
                None,
                None,
                bounded.clone(),
                None,
                "ambiguous",
                3,
            );
            let detail = ErrorDetail::ambiguous_target(
                target("glossary"),
                bounded,
                Hint::resolves(target("glossary")),
            );
            for json in [
                serde_json::to_value(&row).expect("a row as JSON"),
                serde_json::to_value(&detail).expect("a detail as JSON"),
            ] {
                assert_eq!(
                    json["head"]["candidates"].as_array().map(Vec::len),
                    Some(CANDIDATE_HEAD)
                );
                assert_eq!(json["head"]["total"].as_u64(), Some(12));
            }
        }
        // a_head_wider_than_the_bound_refuses_the_read
        {
            let nine: Vec<serde_json::Value> = (0..9)
                .map(|index| serde_json::json!({"path": format!("notes/g{index}.md"), "suffix": "g"}))
                .collect();
            let five = &nine[..CANDIDATE_HEAD];
            let head_json = |candidates: &[serde_json::Value], total: u64| serde_json::json!({"candidates": candidates, "total": total});
            let row_json = |candidates: &[serde_json::Value], total: u64| {
                serde_json::json!({
                    "id": 1,
                    "kind": "document/undeclared-tag",
                    "severity": "error",
                    "path": "notes/a.md",
                    "target": null,
                    "span": null,
                    "head": head_json(candidates, total),
                    "hint": null,
                    "message": "ambiguous",
                    "generation": 3,
                })
                .to_string()
            };
            let detail_json = |candidates: &[serde_json::Value], total: u64| {
                serde_json::json!({
                    "code": "vault/ambiguous-target",
                    "target": "glossary",
                    "head": head_json(candidates, total),
                    "hint": {"hint": "resolves", "target": "glossary"},
                })
                .to_string()
            };

            for json in [row_json(&nine, 12), row_json(five, 4)] {
                assert!(
                    serde_json::from_str::<FindingRow>(&json).is_err(),
                    "reading {json} produced a finding row no bound covers"
                );
            }
            for json in [detail_json(&nine, 12), detail_json(five, 4)] {
                assert!(
                    serde_json::from_str::<ErrorDetail>(&json).is_err(),
                    "reading {json} produced a refusal no bound covers"
                );
            }
            let json = row_json(five, 12);
            let row: FindingRow = serde_json::from_str(&json)
                .unwrap_or_else(|error| panic!("reading {json}: {error}"));
            assert_eq!(row.head.candidates().len(), CANDIDATE_HEAD);
            assert_eq!(row.head.total(), 12);
            assert!(row.head.is_truncated());
            let json = detail_json(five, 12);
            assert!(
                serde_json::from_str::<ErrorDetail>(&json).is_ok(),
                "reading {json} refused a head the bound covers"
            );
        }
        // a_total_below_the_head_it_heads_is_refused
        {
            let two = [candidate("notes/a"), candidate("notes/b")];
            let refusal = CandidateHead::new(two, 1).expect_err("a total below its head");
            assert_eq!(refusal.head(), 2);
            assert_eq!(refusal.total(), 1);
            assert_eq!(
                TotalBelowHead::to_string(&refusal),
                "a head of 2 cannot be the head of 1"
            );
        }
        // a_value_head_is_cut_at_the_last_character_boundary_within_the_bound
        {
            let short = ValueHead::of("done", value_hash());
            assert_eq!(
                (short.text(), short.byte_length(), short.is_truncated()),
                ("done", 4, false)
            );
            for prefix in 0..4 {
                // `é` is two bytes and `€` three, so the value crosses the bound
                // inside a character at every offset but one.
                let value = format!(
                    "{}{}",
                    "a".repeat(VALUE_HEAD_BYTES - 2 + prefix),
                    "é€".repeat(64)
                );
                let head = ValueHead::of(&value, value_hash());
                assert!(head.text().len() <= VALUE_HEAD_BYTES, "{prefix}");
                assert!(head.text().len() > VALUE_HEAD_BYTES - 4, "{prefix}");
                assert!(value.starts_with(head.text()), "{prefix}");
                assert_eq!(head.byte_length(), value.len() as u64);
                assert!(head.is_truncated());
            }
            let exact = "x".repeat(VALUE_HEAD_BYTES);
            let head = ValueHead::of(&exact, value_hash());
            assert_eq!((head.text(), head.is_truncated()), (exact.as_str(), false));
            for length in [
                VALUE_HEAD_BYTES + 1,
                10 * VALUE_HEAD_BYTES,
                1_000 * VALUE_HEAD_BYTES,
            ] {
                let head = ValueHead::of(&"x".repeat(length), value_hash());
                assert_eq!(head.text().len(), VALUE_HEAD_BYTES, "{length}");
                assert_eq!(head.byte_length(), length as u64);
            }
        }
        // a_value_head_no_value_was_cut_to_is_refused
        {
            let past = "x".repeat(VALUE_HEAD_BYTES + 1);
            let short = "x".repeat(VALUE_HEAD_BYTES - 4);
            for (text, byte_length, refusal) in [
                (
                    past.as_str(),
                    1_000,
                    IllegalValueHead::PastTheBound {
                        text: VALUE_HEAD_BYTES + 1,
                    },
                ),
                (
                    "done",
                    3,
                    IllegalValueHead::LongerThanTheValue {
                        text: 4,
                        byte_length: 3,
                    },
                ),
                (
                    short.as_str(),
                    1_000,
                    IllegalValueHead::CutShort {
                        text: VALUE_HEAD_BYTES - 4,
                        byte_length: 1_000,
                    },
                ),
            ] {
                assert_eq!(
                    ValueHead::new(text, byte_length, value_hash()),
                    Err(refusal)
                );
                let json = format!(
                    r#"{{"text":"{text}","byte_length":{byte_length},"hash":"{}"}}"#,
                    value_hash()
                );
                assert!(
                    serde_json::from_str::<ValueHead>(&json).is_err(),
                    "{json} was read as a head"
                );
            }
            let cut = "x".repeat(VALUE_HEAD_BYTES - 3);
            assert!(ValueHead::new(cut, 1_000, value_hash()).is_ok());
            assert!(ValueHead::new("done", 4, value_hash()).is_ok());
        }
        // a_value_within_the_bound_is_carried_whole
        {
            let near = "x".repeat(VALUE_HEAD_BYTES - 3);
            for byte_length in [
                VALUE_HEAD_BYTES as u64 - 2,
                VALUE_HEAD_BYTES as u64 - 1,
                VALUE_HEAD_BYTES as u64,
            ] {
                assert_eq!(
                    ValueHead::new(near.as_str(), byte_length, value_hash()),
                    Err(IllegalValueHead::NotWhole {
                        text: VALUE_HEAD_BYTES - 3,
                        byte_length,
                    })
                );
                let json = format!(
                    r#"{{"text":"{near}","byte_length":{byte_length},"hash":"{}"}}"#,
                    value_hash()
                );
                assert!(
                    serde_json::from_str::<ValueHead>(&json).is_err(),
                    "{json} was read as a head"
                );
            }
            assert_eq!(
                ValueHead::new("done", 5, value_hash()),
                Err(IllegalValueHead::NotWhole {
                    text: 4,
                    byte_length: 5
                })
            );
            let whole = "x".repeat(VALUE_HEAD_BYTES);
            assert!(ValueHead::new(whole, VALUE_HEAD_BYTES as u64, value_hash()).is_ok());
        }
        // a_value_head_keeps_the_longest_prefix_a_character_boundary_allows
        {
            let accented = "é".repeat(128);
            let head = ValueHead::of(&accented, value_hash());
            assert_eq!(head.text(), accented);
            assert_eq!(head.text().len(), VALUE_HEAD_BYTES);
            assert!(!head.is_truncated());

            for (straddling, kept) in [("é", 255), ("€", 254), ("𝄞", 253)] {
                let value = format!("{}{straddling}tail", "a".repeat(kept));
                let head = ValueHead::of(&value, value_hash());
                assert_eq!(head.text().len(), kept, "{straddling}");
                assert_eq!(head.text(), &value[..kept], "{straddling}");
                assert!(head.is_truncated(), "{straddling}");
            }
        }
        // a_rule_findings_bytes_do_not_grow_with_its_value_or_its_rules
        {
            let row = |value_length: usize, rule_set: u64| {
                wire(
                    &rule_finding_row()
                        .citing(rule_set)
                        .with_value(ValueHead::of(&"x".repeat(value_length), value_hash())),
                )
                .len()
            };
            let at_rest = row(10_000, 10);
            for (value_length, rule_set) in [(10_001, 10), (99_999, 99), (50_000, 42)] {
                assert_eq!(row(value_length, rule_set), at_rest, "{value_length}");
            }
        }
        // a_wrong_target_type_names_its_link_and_the_types_allowed_and_no_other_row_does
        {
            let row = wrong_target_type_row();
            round_trip(&row);
            let json = serde_json::to_value(&row).expect("JSON");
            assert_eq!(
                json["target_type"],
                serde_json::json!({
                    "link": "roadmap#Goals",
                    "allowed": { "types": ["initiative", "phase"], "total": 2 },
                })
            );
            let bare = serde_json::to_value(rule_finding_row()).expect("JSON");
            assert!(bare.get("target_type").is_none(), "{bare}");
        }
        // an_allowed_type_head_holds_whole_names_within_the_value_bound
        {
            let none = AllowedTypes::of([]);
            assert_eq!((none.types().len(), none.total()), (0, 0));
            round_trip(&none);
            let long = "x".repeat(200);
            let whole = "y".repeat(56);
            let head = AllowedTypes::of([long.as_str(), whole.as_str()]);
            assert_eq!(head.types(), [long.clone(), whole.clone()]);
            assert!(!head.is_truncated());
            // The name that does not fit ends the head, so what it carries is
            // a prefix of the names and never a gap in them.
            let head = AllowedTypes::of([long.as_str(), &"y".repeat(57), "z"]);
            assert_eq!(head.types(), std::slice::from_ref(&long));
            assert_eq!(head.total(), 3);
            assert!(head.is_truncated());
            round_trip(&head);
            let past = serde_json::json!({ "types": [long, whole, "z"], "total": 3 });
            let short = serde_json::json!({ "types": ["a", "b"], "total": 1 });
            for refused in [past, short] {
                assert!(serde_json::from_value::<AllowedTypes>(refused).is_err());
            }
            let row = |count: usize| {
                let names: Vec<String> = (0..count).map(|at| format!("type-{at:04}")).collect();
                wire(
                    &wrong_target_type_row().with_target_type(WrongTargetType::new(
                        "roadmap",
                        AllowedTypes::of(names.iter().map(String::as_str)),
                    )),
                )
                .len()
            };
            assert_eq!(row(1_000), row(9_999), "a row does not grow with its rules");
        }
        // a_rule_set_names_its_rules_in_byte_order_each_once
        {
            assert_eq!(
                RuleSet::new(1, Vec::<String>::new()),
                Err(IllegalRuleSet::Empty)
            );
            let set = RuleSet::new(1, ["b".to_string(), "a".to_string(), "b".to_string()])
                .expect("a set of two rules");
            assert_eq!(set.rules, ["a", "b"]);
            for (rules, refusal) in [
                ("[]", "no rule"),
                (r#"["b","a"]"#, "byte order"),
                (r#"["a","a"]"#, "twice"),
            ] {
                let json = format!(r#"{{"id":1,"rules":{rules}}}"#);
                let error = serde_json::from_str::<RuleSet>(&json)
                    .expect_err(&format!("{json} was read as a rule set"));
                assert!(error.to_string().contains(refusal), "{json}: {error}");
            }
            round_trip(&set);
        }
        // the_candidate_head_is_five
        {
            assert_eq!(CANDIDATE_HEAD, 5);
        }
    }

    /// Unprojected, empty, present-null, absent, loading, and unreadable content/field values remain distinct on the wire.
    #[test]
    fn content_and_field_value_distinctions() {
        // an_unprojected_column_is_absent_from_the_row
        {
            let bare = DocumentRow::new(path("notes/a.md"));
            assert_eq!(wire(&bare), r#"{"path":"notes/a.md"}"#);
            let projected = bare.clone().with_body(body("hello", 5));
            assert_eq!(
                wire(&projected),
                r#"{"path":"notes/a.md","body":{"state":"known","value":{"text":"hello","byte_length":5}}}"#
            );
            let read: DocumentRow =
                serde_json::from_str(r#"{"path":"notes/a.md"}"#).expect("a row projecting nothing");
            assert_eq!(read, bare);
            assert_eq!(read.body, None);
        }
        // the_content_hash_column_is_the_plan_conditions_hash_or_an_explicit_unknown
        {
            use norn_wire::{Content, ContentHash, UnknownReason};

            assert_eq!(wire(&Column::content_hash()), r#"{"col":"content_hash"}"#);
            let hash = ContentHash::from_sha256([0xab; 32]);
            let row = DocumentRow::new(path("notes/a.md")).with_content_hash(hash.clone());
            assert_eq!(
                wire(&row),
                format!(
                    r#"{{"path":"notes/a.md","content_hash":{{"state":"known","value":"{hash}"}}}}"#
                )
            );
            round_trip(&row);
            let broken = DocumentRow::new(path("locked.md"))
                .with_content_hash(Content::unknown(UnknownReason::Unreadable));
            assert_eq!(
                wire(&broken),
                r#"{"path":"locked.md","content_hash":{"state":"unknown","reason":"unreadable"}}"#
            );
            round_trip(&broken);
        }
        // a_present_null_is_not_an_absent_field
        {
            assert_ne!(FieldValue::null(), FieldValue::absent());
            round_trip(&FieldValue::null());
            let row = DocumentRow::new(path("notes/a.md")).with_fields(BTreeMap::from([
                ("due".to_string(), FieldValue::null()),
                ("area".to_string(), FieldValue::absent()),
            ]));
            assert_eq!(
                wire(&row),
                concat!(
                    r#"{"path":"notes/a.md","fields":{"state":"known","value":{"area":{"kind":"absent"},"#,
                    r#""due":{"kind":"null"}}}}"#
                )
            );
            round_trip(&row);
        }
        // a_nested_field_value_crosses_as_a_tree_rather_than_as_json_in_a_string
        {
            let value = nested_field_value();
            round_trip(&value);
            assert_eq!(
                wire(&value),
                concat!(
                    r#"{"kind":"map","entries":{"outer":{"kind":"sequence","items":["#,
                    r#"{"kind":"scalar","raw":"first"},"#,
                    r#"{"kind":"map","entries":{"inner":{"kind":"scalar","raw":"deep"},"#,
                    r#""missing":{"kind":"absent"}}}]}}}"#
                )
            );
            assert!(
                !wire(&value).contains(r#"raw_json"#),
                "a map crossed as JSON in a string"
            );
        }
        // unreadable_content_is_distinct_from_unprojected_and_empty_content
        {
            use norn_wire::{Content, UnknownReason};

            let bare = DocumentRow::new(path("locked.md"));
            let empty = bare.clone().with_body(body("", 0));
            let broken = bare
                .clone()
                .with_fields(Content::unknown(UnknownReason::Unreadable))
                .with_body(Content::unknown(UnknownReason::Unreadable))
                .with_links(Content::unknown(UnknownReason::Unreadable))
                .with_headings(Content::unknown(UnknownReason::Unreadable))
                .with_blocks(Content::unknown(UnknownReason::Unreadable))
                .with_tags(Content::unknown(UnknownReason::Unreadable))
                .with_findings(collection(
                    vec![FindingRow::new(
                        1,
                        FindingKind::UnreadableDocument,
                        Severity::Error,
                        path("locked.md"),
                        None,
                        None,
                        no_head(),
                        None,
                        "Permission denied (os error 13)",
                        12,
                    )],
                    1,
                ));
            let json = serde_json::to_value(&broken).expect("a broken document");
            for column in ["fields", "body", "links", "headings", "blocks", "tags"] {
                assert_eq!(
                    json[column],
                    serde_json::json!({"state":"unknown","reason":"unreadable"})
                );
            }
            assert_eq!(
                json["findings"]["value"]["items"][0]["kind"],
                "document/unreadable"
            );
            assert_eq!(json["findings"]["value"]["items"][0]["severity"], "error");
            assert_eq!(
                json["findings"]["value"]["items"][0]["message"],
                "Permission denied (os error 13)"
            );
            assert_eq!(wire(&bare), r#"{"path":"locked.md"}"#);
            assert_eq!(
                wire(&empty),
                r#"{"path":"locked.md","body":{"state":"known","value":{"text":"","byte_length":0}}}"#
            );
            assert_ne!(broken, empty);
            round_trip(&broken);
            round_trip(&Content::known(body("", 0)));
            round_trip(&Content::<BodyText>::unknown(UnknownReason::Unreadable));
            let null: DocumentRow = serde_json::from_str(r#"{"path":"locked.md","body":null}"#)
                .expect("unprojected null");
            assert_eq!(null, bare);
            assert!(
                serde_json::from_str::<Content<BodyText>>(
                    r#"{"state":"unknown","reason":"future"}"#
                )
                .is_err()
            );
        }
        // anchored_gets_carry_unknown_unreadable_content
        {
            use norn_wire::{Content, UnknownReason};

            for report in [
                GetReport::section(
                    path("locked.md"),
                    Content::unknown(UnknownReason::Unreadable),
                    Content::unknown(UnknownReason::Unreadable),
                ),
                GetReport::block(
                    path("locked.md"),
                    Content::unknown(UnknownReason::Unreadable),
                    Content::unknown(UnknownReason::Unreadable),
                ),
            ] {
                let json = serde_json::to_value(&report).expect("an anchored get");
                let metadata = if json["shape"] == "section" {
                    "heading"
                } else {
                    "block"
                };
                for column in [metadata, "body"] {
                    assert_eq!(
                        json[column],
                        serde_json::json!({"state":"unknown","reason":"unreadable"})
                    );
                }
                round_trip(&report);
            }
        }
        // collection_content_pages_round_trip_unknown_unreadable_and_known_empty_values
        {
            for selector in ["links", "headings", "blocks", "tags"] {
                for content in [
                    serde_json::json!({"state":"unknown", "reason":"unreadable"}),
                    serde_json::json!({"state":"known", "value":{"rows":[], "next":null, "moved":[]}}),
                ] {
                    let json = serde_json::json!({"of":selector, "page":content});
                    let page: CollectionPage =
                        serde_json::from_value(json.clone()).expect("a collection content page");
                    assert_eq!(serde_json::to_value(&page).expect("a page as JSON"), json);
                    assert_eq!(serde_json::to_value(page.selector()).unwrap(), selector);
                    round_trip(&page);
                }
            }
            let findings =
                CollectionPage::findings(Page::new(vec![finding_row()], None, vec![]), []);
            let json = serde_json::to_value(&findings).unwrap();
            assert_eq!(json["page"]["state"], "known");
            assert_eq!(json["page"]["value"]["rows"][0]["id"], 7);
            round_trip(&findings);
        }
        // loading_content_round_trips
        {
            let value: norn_wire::Content<String> =
                serde_json::from_value(serde_json::json!({"state":"unknown","reason":"loading"}))
                    .unwrap();
            assert_eq!(
                serde_json::to_value(value).unwrap(),
                serde_json::json!({"state":"unknown","reason":"loading"})
            );
        }
        // findings_columns_are_content
        {
            for findings in [
                serde_json::json!({"state":"unknown","reason":"loading"}),
                serde_json::json!({"state":"known","value":{"items":[],"total":0}}),
            ] {
                let json = serde_json::json!({"path":"note.md","findings":findings});
                let row: DocumentRow = serde_json::from_value(json.clone()).unwrap();
                assert_eq!(serde_json::to_value(row).unwrap(), json);
            }
            for page in [
                serde_json::json!({"state":"unknown","reason":"loading"}),
                serde_json::json!({"state":"known","value":{"rows":[],"next":null,"moved":[]}}),
            ] {
                let json = serde_json::json!({"of":"findings","page":page,"rule_sets":[]});
                let row: CollectionPage = serde_json::from_value(json.clone()).unwrap();
                assert_eq!(serde_json::to_value(row).unwrap(), json);
            }
        }
    }

    /// RollUp enforces checked count sums and attention reporting; RegistrySanity refuses empty problem lists at both doors.
    #[test]
    fn roll_up_counts_overflow_and_registry_sanity_boundaries() {
        // a_roll_ups_counts_sum_to_the_vaults_it_counted
        {
            let statuses = vault_statuses();
            assert!(statuses.len() > 5, "the census counts too few vaults");
            let roll_up = RollUp::of(&statuses);
            assert_eq!(roll_up.vaults(), statuses.len() as u64);
            assert_eq!(
                roll_up.ready()
                    + roll_up.warming()
                    + roll_up.untrusted()
                    + roll_up.parked()
                    + roll_up.unattached(),
                roll_up.vaults(),
                "the counts do not partition the vaults counted"
            );
            assert_eq!(RollUp::of(&[]).vaults(), 0);
            assert!(RollUp::of(&[]).attention().is_empty());
        }
        // a_roll_up_counts_each_entry_under_what_it_publishes
        {
            let status = |published: Published| {
                VaultStatus::new(
                    registrations().remove(0),
                    published,
                    Drift::current(),
                    EngineStatus::off(),
                    EngineSection::absent(),
                )
            };
            let roll_up = RollUp::of(&[
                status(Published::state(TrustState::Ready)),
                status(Published::state(TrustState::Unattached)),
                status(Published::state(TrustState::warming(
                    WarmingPhase::Healing,
                    1,
                    None,
                    0,
                    None,
                ))),
                status(Published::state(TrustState::untrusted(
                    UntrustedReason::WatcherOverflow,
                ))),
                status(Published::parked(park())),
            ]);
            assert_eq!(roll_up.vaults(), 5);
            assert_eq!(roll_up.ready(), 1);
            assert_eq!(roll_up.unattached(), 1);
            assert_eq!(roll_up.warming(), 1);
            assert_eq!(roll_up.untrusted(), 1);
            assert_eq!(roll_up.parked(), 1);
        }
        // a_roll_up_names_what_each_status_wants_attention_for
        {
            let sound = VaultStatus::new(
                registrations().remove(0),
                Published::state(TrustState::Ready),
                Drift::current(),
                EngineStatus::off(),
                EngineSection::absent(),
            );
            assert!(RollUp::of(&[sound]).attention().is_empty());

            let wanting = VaultStatus::new(
                registrations().remove(0),
                Published::parked(park()),
                Drift::reload_pending(),
                EngineStatus::self_disabled("out of service"),
                EngineSection::enabled(),
            )
            .with_last_reload_failure(ControlFileFailure::new(
                ControlFile::Config,
                ReloadStage::Read,
                "the vault config cannot be read",
            ))
            .with_reads_refusing("this coverage mints no read handle")
            .with_advisories([Advisory::symlink_skipped("/home/person/notes/elsewhere")]);
            assert_eq!(
                RollUp::of(&[wanting]).attention(),
                [
                    Attention::parked(name("notes"), ReasonCode::HostEntryUntrusted),
                    Attention::reads_refusing(name("notes"), "this coverage mints no read handle"),
                    Attention::reload_failed(
                        name("notes"),
                        ControlFileFailure::new(
                            ControlFile::Config,
                            ReloadStage::Read,
                            "the vault config cannot be read",
                        )
                    ),
                    Attention::reload_pending(name("notes")),
                    Attention::engine_self_disabled(name("notes"), "out of service"),
                    Attention::advisory(
                        name("notes"),
                        Advisory::symlink_skipped("/home/person/notes/elsewhere")
                    ),
                ]
            );
            let untrusted = VaultStatus::new(
                registrations().remove(0),
                Published::state(TrustState::untrusted(UntrustedReason::WatcherOverflow)),
                Drift::current(),
                EngineStatus::off(),
                EngineSection::absent(),
            );
            assert_eq!(
                RollUp::of(&[untrusted]).attention(),
                [Attention::untrusted(
                    name("notes"),
                    UntrustedReason::WatcherOverflow
                )]
            );
        }
        // a_roll_up_whose_counts_do_not_sum_is_refused_on_read
        {
            let summing = r#"{"vaults":3,"ready":1,"warming":1,"untrusted":0,"parked":1,"unattached":0,"attention":[]}"#;
            let not_summing = r#"{"vaults":3,"ready":1,"warming":0,"untrusted":0,"parked":1,"unattached":0,"attention":[]}"#;

            let read = serde_json::from_str::<RollUp>(summing).expect("a summing roll-up");
            assert_eq!(read.vaults(), 3);
            assert_eq!(read.ready(), 1);

            let refusal = serde_json::from_str::<RollUp>(not_summing)
                .expect_err("a roll-up whose counts do not sum")
                .to_string();
            for named in [
                "3",
                "2",
                "ready",
                "warming",
                "untrusted",
                "parked",
                "unattached",
            ] {
                assert!(
                    refusal.contains(named),
                    "the refusal `{refusal}` does not name `{named}`"
                );
            }

            let inside_a_status = format!(r#"{{"shape":"roll_up","roll_up":{not_summing}}}"#);
            assert!(
                serde_json::from_str::<StatusReport>(&inside_a_status).is_err(),
                "a status answer read back a roll-up that disagrees with itself"
            );
            let inside_a_reading = format!(
                r#"{{"roll_up":{not_summing},"registry":{{"state":"sound"}},"engines":[]}}"#
            );
            assert!(
                serde_json::from_str::<DoctorRegistryReport>(&inside_a_reading).is_err(),
                "a registry reading read back a roll-up that disagrees with itself"
            );
            let sound_reading =
                format!(r#"{{"roll_up":{summing},"registry":{{"state":"sound"}},"engines":[]}}"#);
            serde_json::from_str::<DoctorRegistryReport>(&sound_reading)
                .expect("a registry reading over a summing roll-up");
        }
        // a_roll_up_whose_counts_sum_past_a_count_is_refused_on_read
        {
            let overflowing = r#"{"vaults":0,"ready":18446744073709551615,"warming":1,"untrusted":0,"parked":0,"unattached":0,"attention":[]}"#;

            let refusal = serde_json::from_str::<RollUp>(overflowing)
                .expect_err("a roll-up whose counts sum past a count")
                .to_string();
            for named in [
                "18446744073709551615",
                "ready",
                "warming",
                "untrusted",
                "parked",
                "unattached",
            ] {
                assert!(
                    refusal.contains(named),
                    "the refusal `{refusal}` does not name `{named}`"
                );
            }

            let inside_a_status = format!(r#"{{"shape":"roll_up","roll_up":{overflowing}}}"#);
            assert!(
                serde_json::from_str::<StatusReport>(&inside_a_status).is_err(),
                "a status answer read back a roll-up whose counts sum past a count"
            );
        }
        // a_registry_sanity_naming_no_problem_is_refused_at_both_doors
        {
            assert_eq!(RegistrySanity::problems([]), Err(NoProblems));

            let refusal =
                serde_json::from_str::<RegistrySanity>(r#"{"state":"problems","problems":[]}"#)
                    .expect_err("a problems reading naming no problem")
                    .to_string();
            assert!(
                refusal.contains(&NoProblems.to_string()),
                "the refusal `{refusal}` does not carry the reason the list names no reading"
            );

            serde_json::from_str::<RegistrySanity>(
                r#"{"state":"problems","problems":[{"problem":"root_missing","name":"notes"}]}"#,
            )
            .expect("a problems reading naming one problem");

            let inside_a_reading = concat!(
                r#"{"roll_up":{"vaults":0,"ready":0,"warming":0,"untrusted":0,"parked":0,"#,
                r#""unattached":0,"attention":[]},"#,
                r#""registry":{"state":"problems","problems":[]},"engines":[]}"#
            );
            assert!(
                serde_json::from_str::<DoctorRegistryReport>(inside_a_reading).is_err(),
                "a registry reading read back a problems reading that names no problem"
            );
        }
    }

    /// ContentHash and RootIdentity accept only canonical hex spellings and refuse malformed strings.
    #[test]
    fn content_hash_and_root_identity_grammar_boundaries() {
        // a_content_hash_is_the_prefixed_hex_of_its_digest
        {
            let hash = ContentHash::from_sha256(empty_sha256_digest());
            assert_eq!(hash.as_str(), format!("sha256:{EMPTY_SHA256}"));
            assert_eq!(hash.hex(), EMPTY_SHA256);
            assert_eq!(wire(&hash), format!("\"sha256:{EMPTY_SHA256}\""));
            assert_eq!(
                ContentHash::new(format!("sha256:{EMPTY_SHA256}")),
                Ok(hash.clone())
            );
            round_trip(&hash);
            round_trip(&content_hash(0));
            round_trip(&content_hash(0xff));
        }
        // a_content_hash_refuses_a_string_outside_its_grammar
        {
            let blake3_looking = format!("blake3:{EMPTY_SHA256}");
            let refused = [
                String::new(),
                EMPTY_SHA256.to_string(),
                format!("SHA256:{EMPTY_SHA256}"),
                format!("sha256:{}", EMPTY_SHA256.to_uppercase()),
                format!("sha256:{}", &EMPTY_SHA256[..63]),
                format!("sha256:{EMPTY_SHA256}0"),
                format!("sha256:{}g", &EMPTY_SHA256[..63]),
                format!("sha256: {}", &EMPTY_SHA256[..63]),
                blake3_looking,
            ];
            for text in refused {
                assert_eq!(
                    ContentHash::new(&text),
                    Err(IllegalContentHash),
                    "`{text}` was built as a content hash"
                );
                assert!(
                    serde_json::from_str::<ContentHash>(&format!("\"{text}\"")).is_err(),
                    "`{text}` was read back as a content hash"
                );
            }
        }
        // a_root_identity_is_one_opaque_string_per_device_and_inode
        {
            let identity = RootIdentity::from_device_and_inode(66_306, 2);
            assert_eq!(wire(&identity), r#""00000000000103020000000000000002""#);
            assert_eq!(identity, RootIdentity::from_device_and_inode(66_306, 2));
            assert_ne!(identity, RootIdentity::from_device_and_inode(66_306, 3));
            assert_ne!(identity, RootIdentity::from_device_and_inode(2, 66_306));
            for (device, inode) in [(0, 0), (u64::MAX, u64::MAX), (66_306, 2)] {
                round_trip(&RootIdentity::from_device_and_inode(device, inode));
            }
        }
        // a_root_identity_refuses_a_string_nobody_built
        {
            for text in [
                "",
                "junk",
                "0000000000010302000000000000000",
                "000000000001030200000000000000020",
                "00000000000103020000000000000002 ",
                "0000000000010302000000000000000G",
                "00000000000103020000000000000O02",
                "0000000000010302:000000000000002",
                "00000000000103020000000000000A02",
            ] {
                assert!(
                    serde_json::from_str::<RootIdentity>(&format!("\"{text}\"")).is_err(),
                    "`{text}` was read back as a root identity"
                );
            }
        }
    }

    /// Plans refuse unknown fields at every depth (including under /vault), unknown variants, missing/mismatched plan tags, and provenance on operations plans.
    #[test]
    fn plan_unknown_field_unknown_variant_and_tag_strictness() {
        let mut plan = a_resolved_plan();
        plan.vault = VaultAddress::resolved(registrations().remove(3));
        let plan = PlanDocument::resolved(plan);
        round_trip(&plan);
        let resolved = serde_json::to_value(&plan).unwrap();
        for pointer in ["/vault", "/vault/registration"] {
            assert!(
                serde_json::from_str::<PlanDocument>(&with_surprise(&resolved, pointer)).is_err()
            );
        }
        // a_plan_refuses_a_field_it_does_not_know_at_every_level
        {
            let resolved = serde_json::to_value(PlanDocument::resolved(a_resolved_plan()))
                .expect("a resolved plan as JSON");
            for pointer in [
                "",
                "/operations/0",
                "/operations/0/fields",
                "/transitions/0",
                "/transitions/0/before",
                "/transitions/0/after",
                "/conditions/0",
                "/conditions/1",
                "/conditions/1/link",
                "/conditions/1/before",
                "/conditions/1/after",
                "/conditions/3",
                "/conditions/3/link",
                "/conditions/3/after",
                "/provenance",
                "/provenance/citations/0",
                "/provenance/citations/0/findings/1",
                "/provenance/citations/0/findings/1/value",
                "/provenance/skipped/0/candidates/head",
                "/provenance/skipped/0/candidates/head/candidates/0",
                "/provenance/skipped/1/value",
                "/provenance/skipped/1/candidates/head/candidates/0/value",
                "/provenance/skipped/3/required_fields/fields/0/default",
                "/provenance/skipped/0",
                "/provenance/skipped/0/candidates",
                "/provenance/skipped/1/candidates",
                "/provenance/skipped/1/candidates/head",
                "/provenance/skipped/1/candidates/head/candidates/0",
                "/provenance/skipped/2/proposed",
                "/provenance/skipped/3/required_fields",
                "/provenance/skipped/3/required_fields/fields/0",
            ] {
                let json = with_surprise(&resolved, pointer);
                let refusal = serde_json::from_str::<PlanDocument>(&json)
                    .expect_err(&format!("a plan carrying an unknown field at `{pointer}`"));
                assert!(
                    refusal.to_string().contains("surprise"),
                    "the refusal at `{pointer}` does not name the field: {refusal}"
                );
            }
            let bare = serde_json::to_value(a_resolved_plan()).expect("a resolved plan as JSON");
            assert!(
                serde_json::from_str::<ResolvedPlan>(&with_surprise(&bare, "")).is_err(),
                "a resolved plan carried outside a document dropped a field it does not know"
            );

            let authored = serde_json::to_value(PlanDocument::operations(an_authored_plan()))
                .expect("an authored plan as JSON");
            // The authored plan holds one operation of every kind, then a cascading
            // move, then an operation carrying conditions.
            let (cascading, conditioned) = (operation_kinds().len(), operation_kinds().len() + 1);
            for pointer in [
                String::new(),
                format!("/operations/{cascading}/cascade/0"),
                format!("/operations/{conditioned}"),
                format!("/operations/{conditioned}/fields"),
                format!("/operations/{conditioned}/conditions/0"),
            ] {
                let pointer = pointer.as_str();
                let json = with_surprise(&authored, pointer);
                assert!(
                    serde_json::from_str::<PlanDocument>(&json).is_err(),
                    "a plan carrying an unknown field at `{pointer}` read back"
                );
            }
        }
        // a_plan_refuses_a_variant_it_does_not_know
        {
            for json in [
                r#"{"kind":"rename_document","fields":{"path":"notes/b.md"}}"#,
                r#"{"kind":"delete_document","fields":{"path":"notes/b.md"},"conditions":[{"condition":"expected_value","path":"notes/b.md"}]}"#,
            ] {
                assert!(
                    serde_json::from_str::<Operation>(json).is_err(),
                    "reading {json} produced an operation"
                );
            }
            assert!(serde_json::from_str::<FileState>(r#"{"state":"missing"}"#).is_err());
            assert!(
                serde_json::from_str::<FileState>(r#"{"state":"absent","surprise":true}"#).is_err(),
                "an absent state dropped a field it does not know"
            );
            assert!(
                serde_json::from_str::<PlanCondition>(
                    r#"{"condition":"backlinks","path":"notes/b.md"}"#
                )
                .is_err()
            );
            assert!(
                serde_json::from_str::<PlanDocument>(
                    r#"{"plan":"draft","vault":{"by":"name","name":"notes"},"operations":[]}"#
                )
                .is_err()
            );
            assert!(
                serde_json::from_str::<PlanDocument>(
                    r#"{"vault":{"by":"name","name":"notes"},"operations":[]}"#
                )
                .is_err(),
                "a document naming no plan read back as one"
            );
        }
        // a_plan_document_reads_as_the_plan_it_holds_reads_alone
        {
            let resolved = wire(&a_bare_resolved_plan());
            let tag_last = format!(
                r#"{},"plan":"resolved"}}"#,
                spliced(&resolved, r#"{"plan":"resolved","#, "{").trim_end_matches('}')
            );
            assert_eq!(
                serde_json::from_str::<PlanDocument>(&tag_last).expect("a document tagged last"),
                PlanDocument::resolved(a_bare_resolved_plan())
            );
            let without_provenance = spliced(
                &resolved,
                r#""conditions":[]"#,
                r#""conditions":[],"provenance":null"#,
            );
            assert_eq!(
                serde_json::from_str::<PlanDocument>(&without_provenance)
                    .expect("a null provenance"),
                PlanDocument::resolved(
                    serde_json::from_str::<ResolvedPlan>(&without_provenance)
                        .expect("a null provenance")
                )
            );

            let authored = wire(&an_authored_plan());
            for foreign in [
                r#""root":"00000000000103020000000000000002""#,
                r#""transitions":[]"#,
                r#""conditions":[]"#,
                r#""provenance":null"#,
            ] {
                let json = spliced(
                    &authored,
                    r#"{"plan":"operations","#,
                    &format!(r#"{{"plan":"operations",{foreign},"#),
                );
                assert!(
                    serde_json::from_str::<AuthoredPlan>(&json).is_err(),
                    "an authored plan carrying {foreign} read back"
                );
                assert!(
                    serde_json::from_str::<PlanDocument>(&json).is_err(),
                    "a document holding an authored plan carrying {foreign} read back"
                );
            }
            for missing in [
                r#""root":"00000000000103020000000000000002","#,
                r#""conditions":[]"#,
            ] {
                let json = spliced(&resolved, missing, "").replace(",}", "}");
                assert!(
                    serde_json::from_str::<ResolvedPlan>(&json).is_err()
                        && serde_json::from_str::<PlanDocument>(&json).is_err(),
                    "a resolved plan without {missing} read back"
                );
            }
        }
        // each_plan_carries_its_own_tag
        {
            let authored = an_authored_plan();
            assert!(wire(&authored).starts_with(r#"{"plan":"operations","#));
            assert_eq!(wire(&authored), wire(&PlanDocument::operations(authored)));
            assert!(wire(&a_bare_resolved_plan()).starts_with(r#"{"plan":"resolved","#));
        }
        // a_plan_refuses_a_missing_or_mismatched_tag
        {
            let resolved =
                serde_json::to_value(a_resolved_plan()).expect("a resolved plan as JSON");
            let authored =
                serde_json::to_value(an_authored_plan()).expect("an authored plan as JSON");
            let retagged = |plan: &serde_json::Value, tag: Option<&str>| -> String {
                let mut plan = plan.clone();
                let members = plan.as_object_mut().expect("a plan is an object");
                match tag {
                    Some(tag) => members.insert("plan".to_string(), tag.into()),
                    None => members.remove("plan"),
                };
                plan.to_string()
            };
            for tag in [None, Some("operations"), Some("draft")] {
                let json = retagged(&resolved, tag);
                assert!(
                    serde_json::from_str::<ResolvedPlan>(&json).is_err(),
                    "a resolved plan tagged {tag:?} read back"
                );
                assert!(
                    serde_json::from_str::<PlanDocument>(&json).is_err(),
                    "a document holding a resolved plan tagged {tag:?} read back"
                );
            }
            for tag in [None, Some("resolved"), Some("draft")] {
                let json = retagged(&authored, tag);
                assert!(
                    serde_json::from_str::<AuthoredPlan>(&json).is_err(),
                    "an authored plan tagged {tag:?} read back"
                );
                assert!(
                    serde_json::from_str::<PlanDocument>(&json).is_err(),
                    "a document holding an authored plan tagged {tag:?} read back"
                );
            }
            assert!(
                serde_json::from_str::<PlanDocument>(
                    &retagged(&resolved, None).replace(r#"{"#, r#"{"plan":7,"#)
                )
                .is_err(),
                "a document whose tag is no string read back"
            );
        }
        // a_plan_is_forced_only_where_it_says_so
        {
            let unforced = wire(&a_bare_resolved_plan());
            assert!(!unforced.contains("force"), "{unforced}");
            let forced = a_bare_resolved_plan().with_force(true);
            let json = wire(&forced);
            assert_eq!(
                json,
                spliced(
                    &unforced,
                    r#""conditions":[]"#,
                    r#""conditions":[],"force":true"#
                )
            );
            round_trip(&forced);
            assert_eq!(
                serde_json::from_str::<PlanDocument>(&json).ok(),
                Some(PlanDocument::resolved(forced))
            );
            let authored = an_authored_plan().with_force(true);
            let json = wire(&PlanDocument::operations(authored.clone()));
            assert!(json.ends_with(r#""force":true}"#), "{json}");
            assert_eq!(
                serde_json::from_str::<PlanDocument>(&json).ok(),
                Some(PlanDocument::operations(authored))
            );
            assert_eq!(
                serde_json::from_str::<AuthoredPlan>(
                    r#"{"plan":"operations","vault":{"by":"name","name":"notes"},"operations":[]}"#
                )
                .map(|plan| plan.force)
                .ok(),
                Some(false)
            );
            for plan in [
                r#"{"plan":"operations","vault":{"by":"name","name":"notes"},"operations":[],"force":null}"#,
                r#"{"plan":"operations","vault":{"by":"name","name":"notes"},"operations":[],"force":"yes"}"#,
                r#"{"plan":"operations","vault":{"by":"name","name":"notes"},"operations":[],"force":true,"force":false}"#,
            ] {
                assert!(
                    serde_json::from_str::<PlanDocument>(plan).is_err(),
                    "{plan} read as a plan"
                );
            }
        }
        // an_operations_plan_refuses_a_full_provenance_block
        {
            let authored = wire(&an_authored_plan());
            let provenance = wire(&a_provenance());
            let json = spliced(
                &authored,
                r#"{"plan":"operations","#,
                &format!(r#"{{"plan":"operations","provenance":{provenance},"#),
            );
            assert!(serde_json::from_str::<AuthoredPlan>(&json).is_err());
            let refusal = serde_json::from_str::<PlanDocument>(&json)
                .expect_err("an operations plan carrying provenance")
                .to_string();
            assert!(refusal.contains("provenance"), "{refusal}");
        }
        // a_plan_refuses_an_unknown_key_under_its_vault_address
        {
            let operations = serde_json::to_value(PlanDocument::operations(AuthoredPlan::new(
                VaultAddress::name(VaultName::new("notes").expect("a name")),
                Vec::new(),
            )))
            .expect("an operations plan as JSON");
            let resolved = serde_json::to_value(PlanDocument::resolved(a_resolved_plan()))
                .expect("a resolved plan as JSON");
            for (what, json) in [("operations", &operations), ("resolved", &resolved)] {
                let surprised = with_surprise(json, "/vault");
                assert!(
                    serde_json::from_str::<PlanDocument>(&surprised).is_err(),
                    "{what} plan read with an unknown key under /vault"
                );
            }
            let authored = serde_json::to_value(AuthoredPlan::new(
                VaultAddress::name(VaultName::new("notes").expect("a name")),
                Vec::new(),
            ))
            .expect("JSON");
            assert!(
                serde_json::from_str::<AuthoredPlan>(&with_surprise(&authored, "/vault")).is_err()
            );
            let resolved_only = serde_json::to_value(a_resolved_plan()).expect("JSON");
            assert!(
                serde_json::from_str::<ResolvedPlan>(&with_surprise(&resolved_only, "/vault"))
                    .is_err()
            );
            // Without the key, the same documents read.
            assert!(serde_json::from_value::<PlanDocument>(operations).is_ok());
            assert!(serde_json::from_value::<PlanDocument>(resolved).is_ok());
        }
    }

    /// Plans and operations refuse duplicate keys everywhere they are read and parse identically in YAML alone and inside requests.
    #[test]
    fn plan_duplicate_key_and_cross_format_yaml_parity() {
        // a_plan_refuses_a_key_written_twice_wherever_it_is_read
        {
            let bare = wire(&a_bare_resolved_plan());
            let full = resolved_plan_json();
            let constructions = [
                (
                    "the plan's conditions",
                    spliced(
                        &bare,
                        r#""conditions":[]"#,
                        r#""conditions":[],"conditions":[]"#,
                    ),
                ),
                (
                    "the plan's tag",
                    spliced(
                        &bare,
                        r#"{"plan":"resolved","#,
                        r#"{"plan":"resolved","plan":"resolved","#,
                    ),
                ),
                (
                    "an operation",
                    spliced(
                        &bare,
                        r#"{"kind":"delete_document","#,
                        r#"{"kind":"delete_document","id":"a","id":"b","#,
                    ),
                ),
                (
                    "an operation's fields",
                    spliced(
                        &bare,
                        r#""fields":{"path":"notes/b.md"}"#,
                        r#""fields":{"path":"notes/b.md","path":"notes/z.md"}"#,
                    ),
                ),
                (
                    "a condition",
                    spliced(
                        &full,
                        r#""path":"notes/c.md","#,
                        r#""path":"notes/c.md","path":"notes/z.md","#,
                    ),
                ),
                (
                    "a transition",
                    spliced(
                        &bare,
                        r#"{"path":"notes/b.md","before""#,
                        r#"{"path":"notes/b.md","path":"notes/z.md","before""#,
                    ),
                ),
                (
                    "a file state",
                    spliced(
                        &bare,
                        r#""after":{"state":"absent"}"#,
                        r#""after":{"state":"absent","state":"absent"}"#,
                    ),
                ),
                (
                    "the provenance",
                    spliced(
                        &full,
                        r#""finding_generation":7"#,
                        r#""finding_generation":7,"finding_generation":8"#,
                    ),
                ),
            ];
            for (place, json) in constructions {
                for (reading, refusal) in every_reading_of_a_resolved_plan(&json) {
                    let refusal = refusal.unwrap_or_else(|| {
                        panic!(
                            "{reading} kept one of two values written for a key of {place}: {json}"
                        )
                    });
                    assert!(
                        refusal.contains("duplicate field"),
                        "{reading} refused a key of {place} written twice for another reason: {refusal}"
                    );
                }
            }

            let authored = spliced(
                &wire(&an_authored_plan()),
                r#"{"plan":"operations","#,
                r#"{"plan":"operations","footnote":"a","footnote":"b","#,
            );
            for refusal in [
                serde_json::from_str::<AuthoredPlan>(&authored).err(),
                serde_json::from_str::<PlanDocument>(&authored).err(),
                serde_json::from_str::<ApplyParams>(&format!(
                    r#"{{"mode":"apply","plan":{authored}}}"#
                ))
                .err(),
            ] {
                let refusal =
                    refusal.expect("an authored plan writing its footnote twice read back");
                assert!(refusal.to_string().contains("duplicate field"), "{refusal}");
            }
        }
        // an_operation_refuses_a_field_written_twice_wherever_it_is_read
        {
            let doubled =
                r#"{"kind":"move_document","fields":{"from":"a.md","from":"z.md","to":"b.md"}}"#;
            let refusal = serde_json::from_str::<Operation>(doubled)
                .expect_err("an operation naming where it moves from twice");
            assert!(refusal.to_string().contains("duplicate field"), "{refusal}");

            let authored = spliced(
                &wire(&an_authored_plan()),
                r#""operations":["#,
                &format!(r#""operations":[{doubled},"#),
            );
            assert!(
                serde_json::from_str::<PlanDocument>(&authored).is_err(),
                "an authored plan kept the last of two sources for a move"
            );
            let resolved = spliced(
                &wire(&a_bare_resolved_plan()),
                r#"{"kind":"delete_document","fields":{"path":"notes/b.md"}}"#,
                doubled,
            );
            for (reading, refusal) in every_reading_of_a_resolved_plan(&resolved) {
                assert!(
                    refusal.is_some_and(|refusal| refusal.contains("duplicate field")),
                    "{reading} kept the last of two sources for a move"
                );
            }
        }
        // a_plan_reads_the_same_in_any_format_alone_and_inside_a_request
        {
            fn readings(plan: &str) -> [Option<PlanDocument>; 3] {
                let request = format!(
                    "mode: apply\nplan:\n{}",
                    plan.lines()
                        .map(|line| format!("  {line}\n"))
                        .collect::<String>()
                );
                [
                    serde_yaml::from_str::<ResolvedPlan>(plan)
                        .ok()
                        .map(PlanDocument::resolved),
                    serde_yaml::from_str::<PlanDocument>(plan).ok(),
                    serde_yaml::from_str::<ApplyParams>(&request)
                        .ok()
                        .map(|params| params.plan),
                ]
            }
            let plan = serde_yaml::to_string(&a_bare_resolved_plan()).expect("a plan as YAML");
            let [alone, document, request] = readings(&plan);
            assert_eq!(alone, Some(PlanDocument::resolved(a_bare_resolved_plan())));
            assert_eq!(document, alone);
            assert_eq!(request, alone);

            let tagged = format!("{plan}footnote: !x f\n");
            let [alone, document, request] = readings(&tagged);
            assert_eq!(
                document, alone,
                "a document read a tagged footnote otherwise"
            );
            assert_eq!(request, alone, "a request read a tagged footnote otherwise");
        }
    }

    /// Operation field-order flexibility, strict per-kind field checks, delete backlink exclusivity, link rewrite protocol preservation, create_by_rule, and ExpectedField boundaries.
    #[test]
    fn operation_fields_backlinks_and_link_rewrite_boundaries() {
        // an_operation_reads_its_fields_before_its_kind
        {
            let read: Operation = serde_json::from_str(
                r#"{"fields":{"from":"notes/a.md","to":"archive/a.md"},"id":"move-a","kind":"move_document"}"#,
            )
            .expect("an operation whose fields precede its kind");
            assert_eq!(
                read,
                Operation::new(OperationKind::move_document(
                    path("notes/a.md"),
                    path("archive/a.md")
                ))
                .with_id(operation_id("move-a"))
            );
        }
        // an_operation_refuses_fields_that_are_not_its_kinds
        {
            for json in [
                r#"{"kind":"delete_document","fields":{}}"#,
                r#"{"kind":"delete_document","fields":{"from":"notes/a.md","to":"archive/a.md"}}"#,
                r#"{"kind":"create_document","fields":{"path":"notes/new.md"}}"#,
                r#"{"kind":"delete_document"}"#,
                r#"{"kind":"delete_document","fields":null}"#,
                r#"{"kind":"delete_document","fields":{"path":""}}"#,
                r#"{"kind":"delete_document","fields":{"path":"notes/b.md"},"id":""}"#,
                r#"{"kind":"delete_document","fields":{"path":"notes/b.md"},"requires":[""]}"#,
                r#"{"fields":{"path":"notes/b.md"}}"#,
            ] {
                assert!(
                    serde_json::from_str::<Operation>(json).is_err(),
                    "reading {json} produced an operation"
                );
            }
            assert_eq!(OperationId::new(""), Err(IllegalOperationId));
        }
        // a_delete_rewrites_or_breaks_its_backlinks_only_where_it_says_so
        {
            let rewriting =
                OperationKind::delete_document_rewriting(path("notes/b.md"), target("c"));
            let breaking = OperationKind::delete_document_breaking_links(path("notes/b.md"));
            for (kind, json) in [
                (
                    &rewriting,
                    r#"{"kind":"delete_document","fields":{"path":"notes/b.md","rewrite_to":"c"}}"#,
                ),
                (
                    &breaking,
                    r#"{"kind":"delete_document","fields":{"path":"notes/b.md","allow_broken_links":true}}"#,
                ),
            ] {
                assert_eq!(wire(kind), json);
                round_trip(kind);
                round_trip(&Operation::new(kind.clone()));
            }
            assert_eq!(
                serde_json::from_str::<OperationKind>(
                    r#"{"kind":"delete_document","fields":{"path":"notes/b.md","rewrite_to":"c","allow_broken_links":false}}"#
                )
                .ok(),
                Some(rewriting)
            );
            for json in [
                r#"{"kind":"delete_document","fields":{"path":"notes/b.md","rewrite_to":"c","allow_broken_links":true}}"#,
                r#"{"kind":"delete_document","fields":{"path":"notes/b.md","rewrite_to":null}}"#,
                r#"{"kind":"delete_document","fields":{"path":"notes/b.md","allow_broken_links":null}}"#,
                r##"{"kind":"delete_document","fields":{"path":"notes/b.md","rewrite_to":"c#Notes"}}"##,
                r##"{"kind":"delete_document","fields":{"path":"notes/b.md","rewrite_to":"c#^a1"}}"##,
                r#"{"kind":"move_document","fields":{"from":"a.md","to":"b.md","allow_broken_links":true}}"#,
            ] {
                assert!(
                    serde_json::from_str::<Operation>(json).is_err(),
                    "reading {json} produced an operation"
                );
            }
        }
        // a_link_kind_reads_its_ends_through_their_own_grammars
        {
            let read: OperationKind = serde_json::from_str(
                r#"{"kind":"rewrite_wikilink","fields":{"old":"gone/never-was","new":"here"}}"#,
            )
            .expect("a wikilink rewrite of a document no vault need hold");
            assert_eq!(
                read,
                OperationKind::rewrite_wikilink(target("gone/never-was"), target("here"))
            );
            let rewrite: OperationKind = serde_json::from_str(
                r#"{"kind":"rewrite_link","fields":{"path":"notes/c.md","syntax":"markdown","from":"../a.md","to":"../archive/a.md"}}"#,
            )
            .expect("a Markdown link rewrite");
            assert_eq!(
                rewrite,
                OperationKind::rewrite_link(
                    path("notes/c.md"),
                    LinkFamily::Markdown,
                    "../a.md",
                    "../archive/a.md"
                )
            );
            for json in [
                r#"{"kind":"move_folder","fields":{"from":"","to":"archive"}}"#,
                r#"{"kind":"move_folder","fields":{"from":"notes","to":"/archive"}}"#,
                r#"{"kind":"move_document","fields":{"from":"","to":"b.md"}}"#,
                r#"{"kind":"move_document","fields":{"from":"a.md","to":"/b.md"}}"#,
                r#"{"kind":"rewrite_link","fields":{"path":"notes/c.md","from":"a","to":"b"}}"#,
                r#"{"kind":"rewrite_link","fields":{"path":"notes/c.md","syntax":"embed","from":"a","to":"b"}}"#,
                r#"{"kind":"rewrite_link","fields":{"path":"notes/c.md","syntax":"wikilink","from":"a","to":"b","old":"a"}}"#,
                r##"{"kind":"rewrite_wikilink","fields":{"old":"a#Notes","new":"b"}}"##,
                r##"{"kind":"rewrite_wikilink","fields":{"old":"a","new":"b#^a1"}}"##,
                r##"{"kind":"rewrite_wikilink","fields":{"old":"#Notes","new":"b"}}"##,
                r#"{"kind":"rewrite_wikilink","fields":{"old":"a"}}"#,
                r#"{"kind":"rewrite_wikilink","fields":{"old":"a","new":"b","path":"notes/c.md"}}"#,
            ] {
                assert!(
                    serde_json::from_str::<Operation>(json).is_err(),
                    "reading {json} produced an operation"
                );
            }
        }
        // a_link_rewrite_respells_an_address_and_never_its_protocol
        {
            let kind = |from: &str, to: &str| {
                format!(
                    r#"{{"kind":"rewrite_link","fields":{{"path":"notes/c.md","syntax":"wikilink","from":"{from}","to":"{to}"}}}}"#
                )
            };
            let rewrite = |from: &str, to: &str| {
                format!(
                    r#"{{"path":"notes/c.md","syntax":"wikilink","from":"{from}","to":"{to}"}}"#
                )
            };
            for (from, to) in [
                ("", "b"),
                ("vault://a", "b"),
                ("a", "vault://b"),
                ("vault://a", "https://a"),
                ("vault://a", "//example.com/a"),
            ] {
                assert!(
                    serde_json::from_str::<OperationKind>(&kind(from, to)).is_err(),
                    "a rewrite of `{from}` to `{to}` read as an operation"
                );
                assert!(
                    serde_json::from_str::<LinkRewrite>(&rewrite(from, to)).is_err(),
                    "a rewrite of `{from}` to `{to}` read as a cascade's rewrite"
                );
            }
            for (from, to) in [
                ("a", ""),
                ("a", "a"),
                ("vault://notes/a", "vault://archive/a"),
                ("vault://notes/a", "/notes/a"),
                ("a", "b"),
                // Not a protocol: the sentinel is a lowercase scheme, `://` and a
                // stem, so each end reads as a plain address.
                ("HTTPS://a", "b"),
                ("note:draft", "b"),
            ] {
                assert_eq!(
                    serde_json::from_str::<OperationKind>(&kind(from, to)).ok(),
                    Some(OperationKind::rewrite_link(
                        path("notes/c.md"),
                        LinkFamily::Wikilink,
                        from,
                        to
                    )),
                    "a rewrite of `{from}` to `{to}`"
                );
                assert_eq!(
                    serde_json::from_str::<LinkRewrite>(&rewrite(from, to)).ok(),
                    Some(LinkRewrite::new(
                        path("notes/c.md"),
                        LinkFamily::Wikilink,
                        from,
                        to
                    )),
                    "a cascade's rewrite of `{from}` to `{to}`"
                );
            }
        }
        // a_document_local_kind_refuses_fields_that_are_not_its_own
        {
            for json in [
                r#"{"kind":"set_frontmatter","fields":{"path":"a.md","field":"k","value":1,"heading":"H"}}"#,
                r#"{"kind":"set_frontmatter","fields":{"path":"a.md","field":"k"}}"#,
                r#"{"kind":"remove_frontmatter","fields":{"path":"a.md","field":"k","value":1}}"#,
                r#"{"kind":"rename_frontmatter","fields":{"path":"a.md","field":"k"}}"#,
                r#"{"kind":"rename_frontmatter","fields":{"path":"a.md","field":"k","to":"n","value":1}}"#,
                r#"{"kind":"remove_frontmatter","fields":{"path":"a.md","field":"k","to":"n"}}"#,
                r#"{"kind":"push_frontmatter","fields":{"path":"a.md","value":1}}"#,
                r#"{"kind":"pop_frontmatter","fields":{"path":"a.md","field":"k","value":1,"content":"x"}}"#,
                r#"{"kind":"replace_body","fields":{"path":"a.md","content":"x","heading":"H"}}"#,
                r#"{"kind":"replace_section","fields":{"path":"a.md","heading":"H","content":"x","value":1}}"#,
                r#"{"kind":"replace_section","fields":{"path":"a.md","content":"x"}}"#,
                r#"{"kind":"append_to_section","fields":{"path":"a.md","heading":"H"}}"#,
                r#"{"kind":"delete_section","fields":{"path":"a.md","heading":"H","content":"x"}}"#,
                r#"{"kind":"insert_before_heading","fields":{"where":[],"heading":"H","content":"x"}}"#,
                r#"{"kind":"insert_after_heading","fields":{"path":"a.md","heading":"H","old_str":"x"}}"#,
                r#"{"kind":"delete_document","fields":{"where":[]}}"#,
                r#"{"kind":"str_replace","fields":{"path":"a.md","old_str":"a","new_str":"b","field":"k"}}"#,
                r#"{"kind":"set_frontmatter","fields":{"path":"a.md","field":"k","value":1,"value":2}}"#,
            ] {
                assert!(
                    serde_json::from_str::<Operation>(json).is_err(),
                    "reading {json} produced an operation"
                );
            }
            let null_value: Operation = serde_json::from_str(
                r#"{"kind":"set_frontmatter","fields":{"path":"a.md","field":"k","value":null}}"#,
            )
            .expect("a field set to null");
            assert_eq!(
                null_value.kind,
                OperationKind::set_frontmatter(
                    WriteTarget::path(path("a.md")),
                    "k",
                    AuthoredValue::Null
                )
            );
        }
        // a_match_set_names_its_selection_and_every_expected_path
        {
            let a = || vec![path("notes/a.md")];
            for (condition, json) in [
                (
                    AuthorCondition::match_set(
                        AuthorMatch::fields(vec![
                            FieldEquals::new("id", "T-41"),
                            FieldEquals::new("type", "task"),
                        ]),
                        a(),
                    ),
                    r#"{"condition":"match_set","match":{"by":"fields","eq":[{"key":"id","value":"T-41"},{"key":"type","value":"task"}]},"expected":["notes/a.md"]}"#,
                ),
                (
                    AuthorCondition::match_set(AuthorMatch::stem("T-41"), a()),
                    r#"{"condition":"match_set","match":{"by":"stem","stem":"T-41"},"expected":["notes/a.md"]}"#,
                ),
                (
                    AuthorCondition::match_set(
                        AuthorMatch::created_stem(Some(operation_id("new"))),
                        Vec::new(),
                    ),
                    r#"{"condition":"match_set","match":{"by":"created_stem","operation":"new"},"expected":[]}"#,
                ),
                (
                    AuthorCondition::match_set(AuthorMatch::created_stem(None), Vec::new()),
                    r#"{"condition":"match_set","match":{"by":"created_stem"},"expected":[]}"#,
                ),
            ] {
                assert_eq!(wire(&condition), json);
                round_trip(&condition);
            }
            for refused in [
                r#"{"condition":"match_set","match":{"by":"fields","eq":[]},"expected":[]}"#,
                r#"{"condition":"match_set","match":{"by":"stem","stem":""},"expected":[]}"#,
                r#"{"condition":"match_set","match":{"by":"stem","stem":"tasks/T-41"},"expected":[]}"#,
                r#"{"condition":"match_set","match":{"by":"stem","stem":"T-41"}}"#,
                r#"{"condition":"match_set","match":{"by":"stem","stem":"T-41","eq":[]},"expected":[]}"#,
                r#"{"condition":"match_set","match":{"by":"everything"},"expected":[]}"#,
                r#"{"condition":"match_set","match":{"by":"stem","stem":"T-41"},"expected":[],"only":true}"#,
            ] {
                assert!(
                    serde_json::from_str::<AuthorCondition>(refused).is_err(),
                    "{refused} was read"
                );
                assert!(
                    serde_json::from_str::<PlanCondition>(refused).is_err(),
                    "{refused} was read"
                );
            }
            // A resolved plan names every stem it depends on.
            assert!(
                serde_json::from_str::<PlanCondition>(
                    r#"{"condition":"match_set","match":{"by":"created_stem"},"expected":[]}"#
                )
                .is_err()
            );
        }
        // a_match_set_refusal_heads_each_set_beside_its_true_total
        {
            let numbered = |count: usize| {
                (0..count)
                    .map(|at| path(&format!("n/{at:03}.md")))
                    .collect()
            };
            let mut found: BTreeSet<DocumentPath> = numbered(200);
            let expected = found.clone();
            found.insert(path("z.md"));
            let RefusedCheck::MatchSetDiffers {
                expected,
                found,
                missing,
                unexpected,
                ..
            } = RefusedCheck::match_set_differs(PlanMatch::stem("x"), &expected, &found)
            else {
                panic!("another check");
            };
            assert_eq!((expected.paths().len(), expected.total()), (5, 200));
            assert_eq!((found.paths().len(), found.total()), (5, 201));
            assert_eq!((missing.paths().len(), missing.total()), (0, 0));
            assert_eq!(
                (unexpected.paths(), unexpected.total()),
                (&[path("z.md")][..], 1)
            );
        }
        // a_match_set_takes_the_stem_of_a_creation_of_its_own_plan_alone
        {
            let guarded = |kind: OperationKind, named: Option<&str>| {
                Operation::new(kind).with_conditions(vec![AuthorCondition::match_set(
                    AuthorMatch::created_stem(named.map(operation_id)),
                    Vec::new(),
                )])
            };
            let create = || OperationKind::create_document(path("n.md"), "");
            let delete = || OperationKind::delete_document(path("notes/a.md"));
            let plan =
                |operations| AuthoredPlan::new(VaultAddress::name(name("notes")), operations);
            let made = || Operation::new(create()).with_id(operation_id("made"));
            assert_eq!(plan(vec![guarded(create(), None)]).uncreated_stem(), None);
            assert_eq!(
                plan(vec![guarded(delete(), Some("made")), made()]).uncreated_stem(),
                None
            );
            assert_eq!(
                plan(vec![made(), guarded(delete(), None)]).uncreated_stem(),
                Some(PlanFault::uncreated_stem(1, None))
            );
            // Of two operations holding one identifier, the first answers.
            let unmade = || Operation::new(delete()).with_id(operation_id("made"));
            assert_eq!(
                plan(vec![guarded(delete(), Some("made")), made(), unmade()]).uncreated_stem(),
                None
            );
            assert_eq!(
                plan(vec![guarded(delete(), Some("made")), unmade(), made()]).uncreated_stem(),
                Some(PlanFault::uncreated_stem(0, Some(operation_id("made"))))
            );
            let mut resolved = a_bare_resolved_plan();
            resolved.operations = vec![guarded(delete(), Some("gone"))];
            assert_eq!(
                resolved.uncreated_stem(),
                Some(PlanFault::uncreated_stem(0, Some(operation_id("gone"))))
            );
        }
        // an_expected_value_is_absent_or_present_with_its_value
        {
            let pinned = [
                (
                    ExpectedField::absent(),
                    r#"{"condition":"expected_value","path":"notes/a.md","field":"owner","expect":{"state":"absent"}}"#,
                ),
                (
                    ExpectedField::present(AuthoredValue::Null),
                    r#"{"condition":"expected_value","path":"notes/a.md","field":"owner","expect":{"state":"present","value":null}}"#,
                ),
                (
                    ExpectedField::present(AuthoredValue::list([AuthoredValue::string("x")])),
                    r#"{"condition":"expected_value","path":"notes/a.md","field":"owner","expect":{"state":"present","value":["x"]}}"#,
                ),
            ];
            for (expect, json) in pinned {
                let condition =
                    AuthorCondition::expected_value(path("notes/a.md"), "owner", expect);
                assert_eq!(wire(&condition), json);
                round_trip(&condition);
            }
            assert_ne!(
                ExpectedField::absent(),
                ExpectedField::present(AuthoredValue::Null)
            );
            for expect in [
                r#"{"state":"absent","value":null}"#,
                r#"{"state":"present"}"#,
                r#"{"state":"missing"}"#,
                r#"{"value":1}"#,
            ] {
                let json = format!(
                    r#"{{"condition":"expected_value","path":"notes/a.md","field":"owner","expect":{expect}}}"#
                );
                assert!(
                    serde_json::from_str::<AuthorCondition>(&json).is_err(),
                    "{json} read as a condition"
                );
            }
            assert!(
                serde_json::from_str::<AuthorCondition>(
                    r#"{"condition":"expected_value","path":"notes/a.md","field":"owner"}"#
                )
                .is_err(),
                "an expected value observing nothing read as a condition"
            );
        }
        // a_create_by_rule_reads_with_and_without_a_rule
        {
            let inbox: OperationKind = serde_json::from_str(
                r#"{"kind":"create_by_rule","fields":{"body":"Call Sam.\n"}}"#,
            )
            .expect("an inbox capture");
            assert_eq!(
                inbox,
                OperationKind::create_by_rule(
                    None,
                    Variables::default(),
                    ValueMap::default(),
                    Some("Call Sam.\n".to_string())
                )
            );
            assert_eq!(
                wire(&inbox),
                r#"{"kind":"create_by_rule","fields":{"body":"Call Sam.\n"}}"#
            );
            let bare: OperationKind =
                serde_json::from_str(r#"{"kind":"create_by_rule","fields":{}}"#)
                    .expect("a creation naming nothing");
            assert_eq!(
                bare,
                OperationKind::create_by_rule(
                    None,
                    Variables::default(),
                    ValueMap::default(),
                    None
                )
            );
            round_trip(&bare);
            for refused in [
                r#"{"kind":"create_by_rule","fields":{"rule":"a","path":"a.md"}}"#,
                r#"{"kind":"create_by_rule","fields":{"rule":"a","variables":{"k":"1","k":"2"}}}"#,
                r#"{"kind":"create_by_rule","fields":{"rule":"a","variables":{"k":1}}}"#,
                r#"{"kind":"create_by_rule","fields":{"rule":"a","fields":{"k":1,"k":2}}}"#,
                r#"{"kind":"create_by_rule","fields":{"rule":null}}"#,
                r#"{"kind":"create_by_rule","fields":{"rule":""}}"#,
                r#"{"kind":"create_document","fields":{"path":"a.md","content":"","rule":"a"}}"#,
                r#"{"kind":"set_frontmatter","fields":{"path":"a.md","field":"f","value":1,"body":"a"}}"#,
            ] {
                assert!(
                    serde_json::from_str::<Operation>(refused).is_err(),
                    "reading {refused} produced an operation"
                );
            }
        }
        // a_link_key_splits_its_address_into_protocol_and_stem
        {
            let split = |address: &str| {
                let key = LinkKey::new(path("notes/c.md"), LinkFamily::Wikilink, address);
                let (protocol, stem) = key.protocol_and_stem();
                (protocol.map(str::to_owned), stem.to_owned())
            };
            assert_eq!(
                split("vault://notes/a"),
                (Some("vault".to_owned()), "notes/a".to_owned())
            );
            for unprotocoled in ["notes/a", "", "HTTPS://x", "note:draft", "vault://"] {
                assert_eq!(split(unprotocoled), (None, unprotocoled.to_owned()));
            }
        }
        // an_address_resolution_is_a_link_and_where_its_address_lands
        {
            assert_eq!(
                wire(&PlanCondition::address_resolution(
                    a_link_key(),
                    Resolves::one(path("notes/a.md"))
                )),
                r#"{"condition":"address_resolution","link":{"holder":"notes/c.md","syntax":"wikilink","address":"a"},"after":{"resolves":"one","path":"notes/a.md"}}"#
            );
            assert!(
                serde_json::from_str::<PlanCondition>(
                    r#"{"condition":"address_resolution","link":{"holder":"notes/c.md","syntax":"wikilink","address":"a"}}"#
                )
                .is_err(),
                "an address resolution read without where it lands"
            );
        }
    }

    /// AuthoredValue preserves map key order, distinguishes integers from floats, and rejects non-finite floats and duplicate keys at any depth.
    #[test]
    fn authored_value_float_integer_order_and_duplicate_key_boundaries() {
        // a_written_value_is_the_plain_value_of_its_shape
        {
            let map = AuthoredValue::map([
                ("zeta".to_string(), AuthoredValue::Integer(1)),
                ("alpha".to_string(), AuthoredValue::Null),
            ])
            .expect("distinct keys");
            let pinned = [
                (AuthoredValue::Null, "null"),
                (AuthoredValue::Bool(true), "true"),
                (AuthoredValue::Integer(-3), "-3"),
                (AuthoredValue::float(2.5).expect("a finite float"), "2.5"),
                (AuthoredValue::float(1.0).expect("a finite float"), "1.0"),
                (AuthoredValue::string("done"), r#""done""#),
                (
                    AuthoredValue::list([AuthoredValue::string("a"), AuthoredValue::Integer(2)]),
                    r#"["a",2]"#,
                ),
                (map, r#"{"zeta":1,"alpha":null}"#),
                (AuthoredValue::Integer(i64::MAX), "9223372036854775807"),
            ];
            for (value, json) in pinned {
                assert_eq!(wire(&value), json);
                assert_eq!(authored_value(json), Ok(value.clone()), "{json}");
                round_trip(&value);
            }
            assert_ne!(authored_value("1"), authored_value("1.0"));
        }
        // a_written_map_keeps_the_order_its_keys_are_written_in
        {
            let read = authored_value(r#"{"b":1,"a":2,"c":{"z":1,"y":2}}"#).expect("a map");
            assert_eq!(wire(&read), r#"{"b":1,"a":2,"c":{"z":1,"y":2}}"#);
            let AuthoredValue::Map(map) = read else {
                panic!("a map reads as a map");
            };
            let keys: Vec<&str> = map.entries().iter().map(|(key, _)| key.as_str()).collect();
            assert_eq!(keys, ["b", "a", "c"]);
        }
        // a_written_value_refuses_a_non_finite_float_a_wide_integer_and_a_repeated_key
        {
            for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                assert!(AuthoredValue::float(number).is_err(), "{number} was built");
                let deserializer: F64Deserializer<ValueError> = number.into_deserializer();
                assert!(
                    AuthoredValue::deserialize(deserializer).is_err(),
                    "{number} was read as a written value"
                );
                let deserializer: F64Deserializer<ValueError> = number.into_deserializer();
                assert!(
                    norn_wire::FiniteFloat::deserialize(deserializer).is_err(),
                    "{number} was read as a finite float"
                );
            }
            for yaml in [".nan", ".inf", "-.inf", "[1, .nan]"] {
                assert!(
                    serde_yaml::from_str::<AuthoredValue>(yaml).is_err(),
                    "`{yaml}` was read as a written value"
                );
            }
            assert!(authored_value("9223372036854775808").is_err());
            for json in [
                r#"{"a":1,"a":2}"#,
                r#"{"a":1,"b":{"c":1,"c":1}}"#,
                r#"[{"a":1,"a":1}]"#,
            ] {
                let refusal = authored_value(json).expect_err(json);
                assert!(refusal.contains("twice"), "{json}: {refusal}");
            }
            assert_eq!(
                ValueMap::new([
                    ("a".to_string(), AuthoredValue::Null),
                    ("a".to_string(), AuthoredValue::Null),
                ]),
                Err(norn_wire::DuplicateKey("a".to_string()))
            );
        }
    }

    #[test]
    fn authored_json_numbers_follow_their_spelling_before_rounding() {
        for (json, integer) in [
            ("-9223372036854775808", i64::MIN),
            ("-9223372036854775807", i64::MIN + 1),
            ("-0", 0),
            ("9223372036854775806", i64::MAX - 1),
            ("9223372036854775807", i64::MAX),
        ] {
            assert_eq!(
                authored_value(json),
                Ok(AuthoredValue::Integer(integer)),
                "{json}"
            );
        }
        for digits in [
            "-9223372036854775810",
            "-9223372036854775809",
            "9223372036854775808",
            "18446744073709551614",
            "18446744073709551615",
            "18446744073709551616",
            "18446744073709551617",
            &"9".repeat(400),
        ] {
            for json in [
                digits.to_owned(),
                format!(r#"{{"nested":[0,{{"id":{digits}}}]}}"#),
            ] {
                let error = authored_value(&json).expect_err(&json);
                assert!(
                    error.contains("signed 64-bit") && error.contains("quote"),
                    "{error}"
                );
            }
            assert_eq!(
                authored_value(&format!(r#""{digits}""#)),
                Ok(AuthoredValue::string(digits))
            );
        }
        let json =
            r#"{"z":[-0,-0.0,1e0,-0E+3,18446744073709551616.0],"a":"\"-0 18446744073709551617"}"#;
        assert_eq!(
            wire(&authored_value(json).unwrap()),
            r#"{"z":[0,-0.0,1.0,-0.0,1.8446744073709552e+19],"a":"\"-0 18446744073709551617"}"#
        );
        assert!(authored_value("1e400").is_err());
    }

    #[test]
    fn authored_numbers_keep_typed_and_yaml_inputs() {
        let typed: F64Deserializer<ValueError> = 1.0.into_deserializer();
        assert_eq!(
            AuthoredValue::deserialize(typed).unwrap(),
            AuthoredValue::float(1.0).unwrap()
        );

        let fields = [
            ("change", "set"),
            ("field", "x"),
            ("value", "18446744073709551617"),
        ];
        let typed = serde::de::value::MapDeserializer::<_, ValueError>::new(fields.into_iter());
        assert_eq!(
            FieldChange::deserialize(typed).unwrap(),
            FieldChange::set("x", AuthoredValue::string("18446744073709551617"))
        );

        let yaml = "z: [-2, 1.0, -0.0]\na: '18446744073709551617'\n";
        let map: ValueMap = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(
            wire(&map),
            r#"{"z":[-2,1.0,-0.0],"a":"18446744073709551617"}"#
        );
        let condition: AuthorCondition = serde_yaml::from_str(
            "condition: expected_value\npath: a.md\nfield: x\nexpect: {state: present, value: 1.0}",
        )
        .unwrap();
        assert_eq!(
            condition,
            AuthorCondition::expected_value(
                path("a.md"),
                "x",
                ExpectedField::present(AuthoredValue::float(1.0).unwrap())
            )
        );
        let deep = format!("{}-0{}", "[".repeat(200), "]".repeat(200));
        assert!(authored_value(&deep).is_err());
    }

    /// **A value a write carries nests at most 50 lists and maps**, in every
    /// shape a request sends one in, and a deeper one is refused by that
    /// number however deep it is. The map of a creation's fields is not a
    /// level of the values it holds.
    #[test]
    fn a_written_value_nests_to_a_fixed_depth_in_every_request() {
        fn reads<T: serde::de::DeserializeOwned>(json: &str) -> Result<(), String> {
            serde_json::from_str::<T>(json)
                .map(drop)
                .map_err(|error| error.to_string())
        }
        type Reader = fn(&str) -> Result<(), String>;
        let vault = r#""vault":{"by":"name","name":"notes"}"#;
        let expects = r#"{"condition":"expected_value","path":"a.md","field":"f","expect":{"state":"present","value":VALUE}}"#;
        let operation = |kind: &str, rest: &str| {
            format!(
                r#"{{"plan":"operations",{vault},"operations":[{{"kind":"{kind}","fields":{{"path":"a.md","field":"f","value":VALUE}}{rest}}}]}}"#
            )
        };
        let change = |change: &str| {
            format!(
                r#"{{{vault},"mode":"apply","path":"a.md","changes":[{{"change":"{change}","field":"f","value":VALUE}}]}}"#
            )
        };
        let resolved = operation("set_frontmatter", "").replace(
            r#""plan":"operations""#,
            r#""plan":"resolved","root":"00000000000103020000000000000002","transitions":[],"conditions":[]"#,
        );
        let requests: [(&str, Reader, String); 13] = [
            (
                "written",
                |json| {
                    AuthoredValue::written(json)
                        .map(drop)
                        .map_err(|e| e.to_string())
                },
                "VALUE".into(),
            ),
            (
                "set_frontmatter",
                reads::<PlanDocument>,
                operation("set_frontmatter", ""),
            ),
            (
                "push_frontmatter",
                reads::<PlanDocument>,
                operation("push_frontmatter", ""),
            ),
            (
                "pop_frontmatter",
                reads::<PlanDocument>,
                operation("pop_frontmatter", ""),
            ),
            ("resolved", reads::<PlanDocument>, resolved),
            (
                "create_by_rule",
                reads::<PlanDocument>,
                format!(
                    r#"{{"plan":"operations",{vault},"operations":[{{"kind":"create_by_rule","fields":{{"fields":{{"g":1,"f":VALUE}}}}}}]}}"#
                ),
            ),
            (
                "a plan's condition",
                reads::<PlanDocument>,
                format!(
                    r#"{{"plan":"operations",{vault},"operations":[{{"kind":"delete_document","fields":{{"path":"a.md"}},"conditions":[{expects}]}}]}}"#
                ),
            ),
            ("condition", reads::<AuthorCondition>, expects.into()),
            ("set", reads::<SetParams>, change("set")),
            ("push", reads::<SetParams>, change("push")),
            ("pop", reads::<SetParams>, change("pop")),
            (
                "new",
                reads::<NewParams>,
                format!(r#"{{{vault},"mode":"apply","fields":{{"g":1,"f":VALUE}}}}"#),
            ),
            (
                "a new's condition",
                reads::<NewParams>,
                format!(r#"{{{vault},"mode":"apply","conditions":[{expects}]}}"#),
            ),
        ];
        let lists = |depth: usize| format!(r#"{}"[{{"{}"#, "[".repeat(depth), "]".repeat(depth));
        let maps = |depth: usize| format!(r#"{}1{}"#, r#"{"k":"#.repeat(depth), "}".repeat(depth));
        for (name, read, request) in requests {
            for spelled in [&lists as &dyn Fn(usize) -> String, &maps] {
                let sent = |depth| request.replace("VALUE", &spelled(depth));
                assert_eq!(read(&sent(50)), Ok(()), "{name}");
                for depth in [51, 126, 5_000] {
                    let refusal = read(&sent(depth)).expect_err(name);
                    assert!(refusal.contains("nests at most 50"), "{name}: {refusal}");
                }
            }
            // Values beside one another are not inside one another.
            let wide = format!("[{}]", vec![lists(49); 3].join(","));
            assert_eq!(read(&request.replace("VALUE", &wide)), Ok(()), "{name}");
        }
    }

    /// A value an answer shows can be one a schema or a file holds, so the
    /// limit on what a write sends does not make the answer unreadable.
    #[test]
    fn a_value_in_an_answer_is_not_held_to_the_depth_of_a_written_one() {
        let deep = format!("{}1{}", "[".repeat(80), "]".repeat(80));
        assert!(authored_value(&deep).is_ok());
        let map = format!(r#"{{"f":{deep}}}"#);
        assert!(serde_json::from_str::<ValueMap>(&map).is_ok());
    }

    #[test]
    fn a_raw_value_marker_in_authored_data_is_never_interpreted_as_a_number() {
        // Some serde_json versions refuse the marker as the first key of a
        // raw object. Propagate that refusal or preserve the literal map.
        let first = r#"{"$serde_json::private::RawValue":"18446744073709551617","a":-0.0}"#;
        let expected = serde_json::from_str::<&serde_json::value::RawValue>(first)
            .map(|_| first.to_owned())
            .map_err(|error| error.to_string());
        assert_eq!(authored_value(first).map(|value| wire(&value)), expected);

        let other = r#"{"a":-0.0,"$serde_json::private::RawValue":"18446744073709551617"}"#;
        assert_eq!(wire(&authored_value(other).unwrap()), other);
    }

    #[test]
    fn authored_json_in_tagged_changes_and_conditions_keeps_number_spelling() {
        fn check<T: DeserializeOwned + Serialize>(template: &str) {
            let input = |value: &str| template.replace("VALUE", value);
            let read = |value: &str| serde_json::from_str::<T>(&input(value));
            let value = read("[-0,-0.0,1e0]").unwrap();
            assert!(wire(&value).contains("[0,-0.0,1.0]"), "{}", wire(&value));
            for invalid in ["18446744073709551617", r#"{"k":[-9223372036854775809]}"#] {
                let error = read(invalid).err().expect("integer overflow").to_string();
                assert!(
                    error.contains("signed 64-bit") && error.contains("quote"),
                    "{error}"
                );
            }
            assert!(read(r#"{"a":0,"a":1}"#).is_err());
        }
        for change in ["set", "push", "pop"] {
            check::<FieldChange>(&format!(
                r#"{{"value":VALUE,"field":"f","change":"{change}"}}"#
            ));
        }
        check::<ExpectedField>(r#"{"value":VALUE,"state":"present"}"#);
        check::<AuthorCondition>(
            r#"{"expect":{"value":VALUE,"state":"present"},"field":"f","path":"a.md","condition":"expected_value"}"#,
        );
        check::<NewParams>(
            r#"{"vault":{"by":"name","name":"notes"},"mode":"apply","fields":{"f":VALUE}}"#,
        );
        check::<Operation>(r#"{"fields":{"fields":{"f":VALUE}},"kind":"create_by_rule"}"#);
        check::<Operation>(
            r#"{"fields":{"path":"a.md","field":"f","value":VALUE},"kind":"set_frontmatter"}"#,
        );
    }

    /// WriteTarget exclusivity/non-empty `where`, cascades, control-file isolation, unexpanded target faults, and forced violation reporting.
    #[test]
    fn write_target_and_plan_fault_invariants() {
        // an_empty_where_list_is_refused
        {
            let alone = r#"{"where":[]}"#;
            assert!(
                serde_json::from_str::<WriteTarget>(alone).is_err(),
                "{alone} read as a target"
            );
            let operation = r#"{"kind":"set_frontmatter","fields":{"where":[],"field":"status","value":"done"}}"#;
            let refusal = serde_json::from_str::<Operation>(operation)
                .expect_err("an empty where read as an operation");
            assert!(
                refusal.to_string().contains("at least one predicate"),
                "{refusal}"
            );
            let request = r#"{"vault":{"by":"name","name":"notes"},"mode":"preview","where":[],"changes":[{"change":"remove","field":"due"}]}"#;
            assert!(serde_json::from_str::<SetParams>(request).is_err());
        }
        // a_target_is_exactly_one_of_path_and_where
        {
            let where_list = r#"[{"op":"eq","key":"status","value":"draft"}]"#;
            assert_eq!(
                serde_json::from_str::<WriteTarget>(r#"{"path":"notes/a.md"}"#).ok(),
                Some(WriteTarget::path(path("notes/a.md")))
            );
            assert_eq!(
                serde_json::from_str::<WriteTarget>(&format!(r#"{{"where":{where_list}}}"#)).ok(),
                Some(WriteTarget::matching(drafts()))
            );
            for target in [
                format!(r#""path":"notes/a.md","where":{where_list},"#),
                String::new(),
            ] {
                let alone = format!("{{{}}}", target.trim_end_matches(','));
                assert!(
                    serde_json::from_str::<WriteTarget>(&alone).is_err(),
                    "{alone} read as a target"
                );
                let operation = format!(
                    r#"{{"kind":"set_frontmatter","fields":{{{target}"field":"status","value":"done"}}}}"#
                );
                let refusal = serde_json::from_str::<Operation>(&operation)
                    .expect_err(&format!("{operation} read as an operation"));
                assert!(
                    refusal.to_string().contains("`path` or `where`"),
                    "{refusal}"
                );
                assert!(serde_json::from_str::<OperationKind>(&operation).is_err());
                let request = format!(
                    r#"{{"vault":{{"by":"name","name":"notes"}},"mode":"preview",{target}"changes":[{{"change":"remove","field":"due"}}]}}"#
                );
                assert!(
                    serde_json::from_str::<SetParams>(&request).is_err(),
                    "{request} read as a request"
                );
            }
        }
        // a_resolved_plan_with_a_where_target_is_a_fault
        {
            let set = |target| {
                Operation::new(OperationKind::set_frontmatter(
                    target,
                    "status",
                    AuthoredValue::string("done"),
                ))
            };
            let mut plan = a_bare_resolved_plan();
            plan.operations
                .push(set(WriteTarget::path(path("notes/a.md"))));
            assert_eq!(plan.unexpanded_targets(), None);
            plan.operations.push(set(WriteTarget::matching(drafts())));
            plan.operations
                .push(Operation::new(OperationKind::remove_frontmatter(
                    WriteTarget::matching(Vec::new()),
                    "due",
                )));
            assert_eq!(
                plan.unexpanded_targets(),
                Some(PlanFault::unexpanded_target(vec![2, 3]))
            );
            assert_eq!(
                wire(&PlanFault::unexpanded_target(vec![2, 3])),
                r#"{"kind":"unexpanded_target","positions":[2,3]}"#
            );
        }
        // a_cascade_travels_on_the_operation_that_caused_it
        {
            let moved = Operation::new(OperationKind::move_document(
                path("notes/a.md"),
                path("archive/a.md"),
            ))
            .with_id(operation_id("move-a"))
            .with_cascade(a_cascade());
            let json = concat!(
                r#"{"kind":"move_document","fields":{"from":"notes/a.md","to":"archive/a.md"},"id":"move-a","#,
                r#""cascade":[{"path":"notes/c.md","syntax":"wikilink","from":"a","to":"archive/a"},"#,
                r#"{"path":"notes/d.md","syntax":"markdown","from":"a.md","to":"../archive/a.md"}]}"#
            );
            assert_eq!(wire(&moved), json);
            round_trip(&moved);
            for rewrite in a_cascade() {
                round_trip(&rewrite);
                let LinkRewrite {
                    path,
                    syntax,
                    from,
                    to,
                } = rewrite.clone();
                let as_kind =
                    serde_json::to_value(OperationKind::rewrite_link(path, syntax, from, to))
                        .expect("a kind as JSON");
                assert_eq!(as_kind["kind"], "rewrite_link");
                assert_eq!(
                    as_kind["fields"],
                    serde_json::to_value(&rewrite).expect("a rewrite as JSON"),
                    "a cascade's rewrite is not a `rewrite_link`'s fields"
                );
            }
            for refused in [
                json.replace(r#""syntax":"wikilink""#, r#""syntax":"embed""#),
                json.replace(r#""to":"archive/a"}"#, r#""to":"archive/a","anchor":"x"}"#),
                json.replace(r#""path":"notes/c.md","#, ""),
                json.replace(r#""cascade":["#, r#""cascade":null,"x":["#),
            ] {
                assert!(
                    serde_json::from_str::<Operation>(&refused).is_err(),
                    "{refused} read as an operation"
                );
            }
        }
        // a_cascade_where_planning_writes_none_is_a_fault
        {
            let cascading = |kind| Operation::new(kind).with_cascade(a_cascade());
            let target = |text: &str| ResolutionTarget::new(text).expect("a target");
            let mut authored = AuthoredPlan::new(
                VaultAddress::name(name("notes")),
                vec![Operation::new(OperationKind::move_document(
                    path("notes/a.md"),
                    path("archive/a.md"),
                ))],
            );
            assert_eq!(authored.misplaced_cascades(), None);
            authored
                .operations
                .push(cascading(OperationKind::move_document(
                    path("notes/b.md"),
                    path("archive/b.md"),
                )));
            assert_eq!(
                authored.misplaced_cascades(),
                Some(PlanFault::misplaced_cascade(vec![1]))
            );

            let mut resolved = a_bare_resolved_plan();
            resolved.operations = vec![
                cascading(OperationKind::move_document(
                    path("notes/a.md"),
                    path("archive/a.md"),
                )),
                cascading(OperationKind::delete_document_rewriting(
                    path("notes/b.md"),
                    target("c"),
                )),
                cascading(OperationKind::rewrite_wikilink(target("a"), target("b"))),
            ];
            assert_eq!(resolved.misplaced_cascades(), None);
            resolved.operations.extend([
                cascading(OperationKind::str_replace(path("notes/a.md"), "x", "y")),
                cascading(OperationKind::rewrite_link(
                    path("notes/c.md"),
                    LinkFamily::Wikilink,
                    "a",
                    "b",
                )),
                cascading(OperationKind::delete_document(path("notes/d.md"))),
                cascading(OperationKind::delete_document_breaking_links(path(
                    "notes/e.md",
                ))),
            ]);
            assert_eq!(
                resolved.misplaced_cascades(),
                Some(PlanFault::misplaced_cascade(vec![3, 4, 5, 6]))
            );
            assert_eq!(
                wire(&PlanFault::misplaced_cascade(vec![3, 4])),
                r#"{"kind":"misplaced_cascade","positions":[3,4]}"#
            );
        }
        // a_control_file_write_beside_a_document_operation_is_a_fault
        {
            let schema = || {
                Operation::new(OperationKind::write_control_file(
                    ControlFile::Schema,
                    "version: 1\n",
                ))
            };
            let config =
                || Operation::new(OperationKind::write_control_file(ControlFile::Config, ""));
            let document = || Operation::new(OperationKind::delete_document(path("notes/a.md")));
            let authored =
                |operations| AuthoredPlan::new(VaultAddress::name(name("notes")), operations);
            assert_eq!(
                authored(vec![schema(), config()]).control_files_beside_documents(),
                None
            );
            assert_eq!(
                authored(vec![document(), document()]).control_files_beside_documents(),
                None
            );
            assert_eq!(
                authored(vec![document(), schema(), config()]).control_files_beside_documents(),
                Some(PlanFault::control_file_beside_documents(vec![1, 2]))
            );

            let mut resolved = a_bare_resolved_plan();
            resolved.operations = vec![config()];
            assert_eq!(resolved.control_files_beside_documents(), None);
            resolved.operations.insert(0, document());
            assert_eq!(
                resolved.control_files_beside_documents(),
                Some(PlanFault::control_file_beside_documents(vec![1]))
            );
            assert_eq!(
                wire(&PlanFault::control_file_beside_documents(vec![1])),
                r#"{"kind":"control_file_beside_documents","positions":[1]}"#
            );
        }
        // a_resolved_plan_with_a_folder_move_is_a_fault
        {
            let mut plan = a_bare_resolved_plan();
            plan.operations
                .push(Operation::new(OperationKind::move_folder(
                    folder("notes"),
                    folder("archive"),
                )));
            assert_eq!(
                plan.unexpanded_targets(),
                Some(PlanFault::unexpanded_target(vec![1]))
            );
        }
        // an_authored_expanded_operation_carrying_an_id_or_a_requirement_is_a_fault
        {
            let set = |target| {
                Operation::new(OperationKind::set_frontmatter(
                    target,
                    "status",
                    AuthoredValue::string("done"),
                ))
            };
            let mut plan = AuthoredPlan::new(
                VaultAddress::name(name("notes")),
                vec![
                    set(WriteTarget::path(path("notes/a.md"))).with_id(operation_id("first")),
                    set(WriteTarget::matching(drafts())),
                ],
            );
            assert_eq!(plan.ordered_expanded_targets(), None);
            plan.operations
                .push(set(WriteTarget::matching(drafts())).with_id(operation_id("bulk")));
            plan.operations.push(
                set(WriteTarget::matching(drafts())).with_requires(vec![operation_id("first")]),
            );
            plan.operations.push(
                Operation::new(OperationKind::move_folder(
                    FolderPath::new("notes").expect("a folder path"),
                    FolderPath::new("archive").expect("a folder path"),
                ))
                .with_id(operation_id("folder")),
            );
            assert_eq!(
                plan.ordered_expanded_targets(),
                Some(PlanFault::expanded_target_ordered(vec![2, 3, 4]))
            );
            assert_eq!(
                wire(&PlanFault::expanded_target_ordered(vec![2, 3])),
                r#"{"kind":"expanded_target_ordered","positions":[2,3]}"#
            );
        }
        // a_resolved_plan_with_a_creation_by_rule_is_a_fault
        {
            let mut plan = a_bare_resolved_plan();
            assert_eq!(plan.unexpanded_rules(), None);
            plan.operations
                .push(Operation::new(OperationKind::create_document(
                    path("notes/new.md"),
                    "# New\n",
                )));
            plan.operations
                .push(Operation::new(OperationKind::create_by_rule(
                    None,
                    Variables::default(),
                    ValueMap::default(),
                    None,
                )));
            assert_eq!(
                plan.unexpanded_rules(),
                Some(PlanFault::unexpanded_rule(vec![2]))
            );
            assert_eq!(
                wire(&PlanFault::unexpanded_rule(vec![2])),
                r#"{"kind":"unexpanded_rule","positions":[2]}"#
            );
        }
        // a_forced_violation_is_listed_in_the_shape_a_refusal_carries
        {
            let violation = a_rule_violation();
            let refused = serde_json::to_value(RefusedCheck::violation(violation.clone()))
                .expect("a check as JSON");
            let mut without_tag = refused.as_object().expect("an object").clone();
            without_tag.remove("check");
            assert_eq!(
                serde_json::to_value(&violation).expect("a violation as JSON"),
                serde_json::Value::Object(without_tag)
            );
            let forecast =
                a_forecast().with_forced(vec![violation.clone()], vec![rule_set_three()]);
            round_trip(&forecast);
            let forced_json = wire(&vec![violation.clone()]);
            let cited_json = wire(&vec![rule_set_three()]);
            assert!(
                wire(&forecast).ends_with(&format!(
                    r#""forced":{forced_json},"rule_sets":{cited_json},"links":[],"left_behind":[]}}"#
                )),
                "{}",
                wire(&forecast)
            );
            let applied = ApplyReport::applied(
                a_bare_resolved_plan().with_force(true),
                ChangesetOutcome::Committed,
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
            .with_forced(vec![violation.clone()], vec![rule_set_three()]);
            round_trip(&applied);
            assert!(
                wire(&applied).ends_with(&format!(
                    r#""forced":{forced_json},"rule_sets":{cited_json}}}"#
                )),
                "{}",
                wire(&applied)
            );
            let interrupted = ErrorDetail::plan_interrupted(
                a_bare_resolved_plan().with_force(true),
                vec![path("notes/a.md")],
                InterruptionCause::io_failure("the disk is full"),
                vec![violation.clone()],
                vec![rule_set_three()],
            );
            round_trip(&interrupted);
            assert!(
                wire(&interrupted).ends_with(&format!(
                    r#""forced":{forced_json},"rule_sets":{cited_json}}}"#
                )),
                "{}",
                wire(&interrupted)
            );
            let previewed = ApplyReport::previewed(a_bare_resolved_plan(), a_forecast())
                .with_forced(vec![violation], vec![rule_set_three()]);
            assert_eq!(
                previewed,
                ApplyReport::previewed(a_bare_resolved_plan(), forecast)
            );
        }
    }

    #[test]
    fn applied_reports_preserve_link_warnings_and_read_older_answers() {
        let applied = &apply_reports()[1];
        let mut report = serde_json::to_value(applied).unwrap();
        assert!(report.get("links").is_none());
        let old: ApplyReport = serde_json::from_value(report.clone()).unwrap();
        assert_eq!(serde_json::to_value(old).unwrap(), report);
        for (links, incomplete) in [
            (Vec::new(), None),
            (link_advisories(), Some(Box::from([path("archive/new.md")]))),
        ] {
            report["links"] = serde_json::to_value(&links).unwrap();
            if incomplete.is_some() {
                report["incomplete_link_holders"] = serde_json::json!(["archive/new.md"]);
            }
            let read: ApplyReport = serde_json::from_value(report.clone()).unwrap();
            assert_eq!(read, applied.clone().with_links(links, incomplete));
            assert_eq!(serde_json::to_value(read).unwrap(), report);
        }
    }

    /// Write verb requests compile to operations, refuse invalid form mixes/unknown/duplicate keys, require ApplyMode, and retry resolved plans verbatim.
    #[test]
    fn write_requests_compilation_and_strict_refusals() {
        // a_set_request_compiles_to_one_operation_per_change
        {
            let condition = AuthorCondition::expected_value(
                path("notes/a.md"),
                "status",
                ExpectedField::present(AuthoredValue::string("draft")),
            );
            let target = WriteTarget::matching(drafts());
            let request = SetParams::new(
                notes(),
                ApplyMode::Preview,
                target.clone(),
                vec![
                    FieldChange::set("status", AuthoredValue::string("done")),
                    FieldChange::remove("due"),
                    FieldChange::push("tags", AuthoredValue::string("closed")),
                    FieldChange::pop("tags", AuthoredValue::string("open")),
                ],
            )
            .with_conditions(vec![condition.clone()])
            .with_force(true);
            round_trip(&request);
            let operation = |kind| Operation::new(kind).with_conditions(vec![condition.clone()]);
            assert_eq!(
                request.plan(),
                AuthoredPlan::new(
                    notes(),
                    vec![
                        operation(OperationKind::set_frontmatter(
                            target.clone(),
                            "status",
                            AuthoredValue::string("done")
                        )),
                        operation(OperationKind::remove_frontmatter(target.clone(), "due")),
                        operation(OperationKind::push_frontmatter(
                            target.clone(),
                            "tags",
                            AuthoredValue::string("closed")
                        )),
                        operation(OperationKind::pop_frontmatter(
                            target,
                            "tags",
                            AuthoredValue::string("open")
                        )),
                    ],
                )
                .with_force(true)
            );
        }
        // an_edit_request_compiles_to_one_operation_per_edit
        {
            let condition = AuthorCondition::content_hash(path("notes/a.md"), content_hash(0xab));
            let request = EditParams::new(
                notes(),
                ApplyMode::Apply,
                path("notes/a.md"),
                vec![
                    DocumentEdit::str_replace("draft", "final"),
                    DocumentEdit::replace_section("Notes", "New.\n"),
                    DocumentEdit::append_to_section("Log", "- done\n"),
                    DocumentEdit::delete_section("Scratch"),
                    DocumentEdit::insert_before_heading("Notes", "Intro.\n"),
                    DocumentEdit::insert_after_heading("Notes", "First.\n"),
                    DocumentEdit::replace_body("Body.\n"),
                ],
            )
            .with_conditions(vec![condition.clone()]);
            round_trip(&request);
            let at = || path("notes/a.md");
            let expected: Vec<Operation> = [
                OperationKind::str_replace(at(), "draft", "final"),
                OperationKind::replace_section(at(), "Notes", "New.\n"),
                OperationKind::append_to_section(at(), "Log", "- done\n"),
                OperationKind::delete_section(at(), "Scratch"),
                OperationKind::insert_before_heading(at(), "Notes", "Intro.\n"),
                OperationKind::insert_after_heading(at(), "Notes", "First.\n"),
                OperationKind::replace_body(at(), "Body.\n"),
            ]
            .into_iter()
            .map(|kind| Operation::new(kind).with_conditions(vec![condition.clone()]))
            .collect();
            assert_eq!(request.plan(), AuthoredPlan::new(notes(), expected));
            let json = r#"{"vault":{"by":"name","name":"notes"},"mode":"preview","path":"notes/a.md","edits":[{"edit":"delete_section","heading":"Scratch"}]}"#;
            let read: EditParams = serde_json::from_str(json).expect("an edit request");
            assert_eq!(wire(&read), json);
            for refused in [
                json.replace(r#""mode":"preview","#, ""),
                json.replace(r#"[{"edit":"delete_section","heading":"Scratch"}]"#, "[]"),
                json.replace(
                    r#""heading":"Scratch""#,
                    r#""heading":"Scratch","content":"x""#,
                ),
                json.replace(r#""edits":"#, r#""force":true,"surprise":1,"edits":"#),
            ] {
                assert!(
                    serde_json::from_str::<EditParams>(&refused).is_err(),
                    "{refused} read as an edit request"
                );
            }
        }
        // a_new_request_compiles_each_of_its_three_forms
        {
            let document =
                NewParams::new(notes(), ApplyMode::Preview, path("inbox/new.md"), "# New\n");
            round_trip(&document);
            assert_eq!(
                document.plan().operations[0].kind,
                OperationKind::create_document(path("inbox/new.md"), "# New\n")
            );

            let by_rule = NewParams::for_subject(
                notes(),
                ApplyMode::Apply,
                NewSubject::by_rule(
                    "meeting",
                    variables(&[("project", "norn")]),
                    a_value_map(),
                    Some("Agenda.\n".to_string()),
                ),
            )
            .with_force(true);
            round_trip(&by_rule);
            assert_eq!(
                wire(&by_rule),
                r#"{"vault":{"by":"name","name":"notes"},"mode":"apply","as":"meeting","variables":{"project":"norn"},"fields":{"status":"draft","owner":{"name":"drew","tags":["a","b"]}},"body":"Agenda.\n","force":true}"#
            );
            assert_eq!(
                by_rule.plan(),
                AuthoredPlan::new(
                    notes(),
                    vec![Operation::new(OperationKind::create_by_rule(
                        Some("meeting".to_string()),
                        variables(&[("project", "norn")]),
                        a_value_map(),
                        Some("Agenda.\n".to_string()),
                    ))],
                )
                .with_force(true)
            );

            let bare_rule = NewParams::for_subject(
                notes(),
                ApplyMode::Preview,
                NewSubject::by_rule("meeting", Variables::default(), ValueMap::default(), None),
            );
            round_trip(&bare_rule);
            assert_eq!(
                wire(&bare_rule),
                r#"{"vault":{"by":"name","name":"notes"},"mode":"preview","as":"meeting"}"#
            );

            let inbox = NewParams::for_subject(
                notes(),
                ApplyMode::Preview,
                NewSubject::inbox(a_value_map(), Some("Call Sam.\n".to_string())),
            );
            round_trip(&inbox);
            assert_eq!(
                wire(&inbox),
                r#"{"vault":{"by":"name","name":"notes"},"mode":"preview","fields":{"status":"draft","owner":{"name":"drew","tags":["a","b"]}},"body":"Call Sam.\n"}"#
            );
            assert_eq!(
                inbox.plan().operations[0].kind,
                OperationKind::create_by_rule(
                    None,
                    Variables::default(),
                    a_value_map(),
                    Some("Call Sam.\n".to_string())
                )
            );

            let capture = NewParams::for_subject(
                notes(),
                ApplyMode::Preview,
                NewSubject::inbox(ValueMap::default(), None),
            );
            round_trip(&capture);
            assert_eq!(
                wire(&capture),
                r#"{"vault":{"by":"name","name":"notes"},"mode":"preview"}"#
            );
        }
        // a_new_request_mixing_its_forms_is_refused
        {
            for rest in [
                r#""path":"a.md","content":"","as":"meeting""#,
                r#""content":"text""#,
                r#""path":"a.md""#,
                r#""variables":{"project":"norn"}"#,
                r#""path":"a.md","content":"","fields":{"status":"draft"}"#,
                r#""path":"a.md","content":"","body":"text""#,
                r#""path":"a.md","content":"","variables":{"project":"norn"}"#,
                r#""as":"meeting","content":"text""#,
                r#""path":"a.md","as":"meeting""#,
            ] {
                let refused = new_request(rest);
                let error = serde_json::from_str::<NewParams>(&refused)
                    .expect_err(&format!("{refused} read as a new request"))
                    .to_string();
                assert!(
                    error.contains("exactly one of three forms"),
                    "{refused} was refused without naming the rule: {error}"
                );
            }
        }
        // a_new_request_by_rule_refuses_unknown_and_repeated_keys
        {
            for rest in [
                r#""as":"meeting","title":"A""#,
                r#""as":"meeting","variables":{"project":"a","project":"b"}"#,
                r#""as":"meeting","variables":{"year":2026}"#,
                r#""as":"meeting","fields":{"status":"a","status":"b"}"#,
                r#""as":"meeting","as":"other""#,
                r#""as":null"#,
                r#""as":"""#,
            ] {
                let refused = new_request(rest);
                assert!(
                    serde_json::from_str::<NewParams>(&refused).is_err(),
                    "{refused} read as a new request"
                );
            }
        }
        // a_move_request_compiles_to_the_move_its_source_names
        {
            let condition = AuthorCondition::content_hash(path("notes/a.md"), content_hash(0xab));
            let document = MoveParams::new(
                notes(),
                ApplyMode::Preview,
                MoveSubject::new("notes/a.md", "archive/A.MD").expect("a document move"),
            )
            .with_conditions(vec![condition.clone()])
            .with_force(true);
            round_trip(&document);
            assert_eq!(
                document.plan(),
                AuthoredPlan::new(
                    notes(),
                    vec![
                        Operation::new(OperationKind::move_document(
                            path("notes/a.md"),
                            path("archive/A.MD")
                        ))
                        .with_conditions(vec![condition])
                    ],
                )
                .with_force(true)
            );
            let json = r#"{"vault":{"by":"name","name":"notes"},"mode":"apply","from":"notes","to":"archive/notes"}"#;
            let folder_move: MoveParams = serde_json::from_str(json).expect("a folder move");
            assert_eq!(wire(&folder_move), json);
            assert_eq!(
                folder_move.subject,
                MoveSubject::folder(folder("notes"), folder("archive/notes"))
            );
            assert_eq!(
                folder_move.plan(),
                AuthoredPlan::new(
                    notes(),
                    vec![Operation::new(OperationKind::move_folder(
                        folder("notes"),
                        folder("archive/notes")
                    ))],
                )
            );
            for (from, to) in [
                ("notes/a.md", "archive"),
                ("notes", "archive/a.md"),
                ("", "archive"),
                ("notes/a.md", "/archive/a.md"),
                ("notes/.md", "archive/a.md"),
            ] {
                assert!(
                    MoveSubject::new(from, to).is_err(),
                    "moving `{from}` to `{to}` read as a move"
                );
            }
            assert_eq!(
                MoveSubject::new(".md", "x").ok(),
                Some(MoveSubject::folder(folder(".md"), folder("x"))),
                "a leaf that is only an extension names no document"
            );
            for refused in [
                json.replace(r#""mode":"apply","#, ""),
                json.replace(r#""to":"archive/notes""#, r#""to":"archive/notes.md""#),
                json.replace(
                    r#""to":"archive/notes""#,
                    r#""to":"archive/notes","parents":true"#,
                ),
                json.replace(
                    r#""to":"archive/notes""#,
                    r#""to":"archive/notes","force":null"#,
                ),
            ] {
                assert!(
                    serde_json::from_str::<MoveParams>(&refused).is_err(),
                    "{refused} read as a move request"
                );
            }
        }
        // a_trailing_slash_does_not_turn_a_document_into_a_folder
        {
            for (from, to) in [("a.md/", "b/"), ("notes/a.md/", "archive"), ("a/", "b.md/")] {
                assert!(
                    MoveSubject::new(from, to).is_err(),
                    "moving `{from}` to `{to}` read as a move"
                );
            }
            assert!(
                serde_json::from_str::<MoveParams>(
                    r#"{"vault":{"by":"name","name":"notes"},"mode":"preview","from":"a.md/","to":"b/"}"#
                )
                .is_err(),
                "a document's name with a trailing slash read as a folder move"
            );
            assert_eq!(
                MoveSubject::new("notes/", "archive/").ok(),
                Some(MoveSubject::folder(folder("notes/"), folder("archive/")))
            );
        }
        // a_delete_request_compiles_to_one_delete_saying_what_becomes_of_its_links
        {
            let plain = DeleteParams::new(notes(), ApplyMode::Apply, path("notes/b.md"));
            assert_eq!(
                wire(&plain),
                r#"{"vault":{"by":"name","name":"notes"},"mode":"apply","path":"notes/b.md"}"#
            );
            assert_eq!(
                plain.clone().plan(),
                AuthoredPlan::new(
                    notes(),
                    vec![Operation::new(OperationKind::delete_document(path(
                        "notes/b.md"
                    )))]
                )
            );
            let rewriting = plain.clone().rewriting_to(target("notes/c"));
            let breaking = plain.clone().breaking_links().with_force(true);
            for (request, json, kind) in [
                (
                    &rewriting,
                    r#"{"vault":{"by":"name","name":"notes"},"mode":"apply","path":"notes/b.md","rewrite_to":"notes/c"}"#,
                    OperationKind::delete_document_rewriting(path("notes/b.md"), target("notes/c")),
                ),
                (
                    &breaking,
                    r#"{"vault":{"by":"name","name":"notes"},"mode":"apply","path":"notes/b.md","allow_broken_links":true,"force":true}"#,
                    OperationKind::delete_document_breaking_links(path("notes/b.md")),
                ),
            ] {
                assert_eq!(wire(request), json);
                round_trip(request);
                assert_eq!(
                    request.clone().plan().operations,
                    vec![Operation::new(kind)]
                );
            }
            assert_eq!(rewriting.breaking_links(), plain.clone().breaking_links());
            let json = wire(&plain);
            for refused in [
                json.replace(
                    r#""path":"notes/b.md""#,
                    r#""path":"notes/b.md","rewrite_to":"c","allow_broken_links":true"#,
                ),
                json.replace(
                    r#""path":"notes/b.md""#,
                    r##""path":"notes/b.md","rewrite_to":"c#Notes""##,
                ),
                json.replace(
                    r#""path":"notes/b.md""#,
                    r#""path":"notes/b.md","rewrite_to":null"#,
                ),
                json.replace(
                    r#""path":"notes/b.md""#,
                    r#""path":"notes/b.md","recursive":true"#,
                ),
                json.replace(r#""mode":"apply","#, ""),
            ] {
                assert!(
                    serde_json::from_str::<DeleteParams>(&refused).is_err(),
                    "{refused} read as a delete request"
                );
            }
        }
        // a_rewrite_wikilink_request_compiles_to_one_rewrite
        {
            let json = r#"{"vault":{"by":"name","name":"notes"},"mode":"preview","old":"gone/never-was","new":"plans/2026"}"#;
            let request: RewriteWikilinkParams =
                serde_json::from_str(json).expect("a rewrite request");
            assert_eq!(wire(&request), json);
            assert_eq!(
                request,
                RewriteWikilinkParams::new(
                    notes(),
                    ApplyMode::Preview,
                    target("gone/never-was"),
                    target("plans/2026")
                )
            );
            let condition = AuthorCondition::content_hash(path("notes/a.md"), content_hash(0xab));
            let conditioned = request.with_conditions(vec![condition.clone()]);
            round_trip(&conditioned);
            assert_eq!(
                conditioned.plan(),
                AuthoredPlan::new(
                    notes(),
                    vec![
                        Operation::new(OperationKind::rewrite_wikilink(
                            target("gone/never-was"),
                            target("plans/2026")
                        ))
                        .with_conditions(vec![condition])
                    ],
                )
            );
            for refused in [
                json.replace(r#""mode":"preview","#, ""),
                json.replace(r#""old":"gone/never-was""#, r##""old":"gone#Heading""##),
                json.replace(r#""new":"plans/2026""#, r##""new":"plans/2026#^a1""##),
                json.replace(r#""old":"gone/never-was","#, ""),
                json.replace(
                    r#""new":"plans/2026""#,
                    r#""new":"plans/2026","path":"a.md""#,
                ),
            ] {
                assert!(
                    serde_json::from_str::<RewriteWikilinkParams>(&refused).is_err(),
                    "{refused} read as a rewrite request"
                );
            }
        }
        // an_apply_request_states_its_mode
        {
            let plan = PlanDocument::resolved(a_bare_resolved_plan());
            let json = wire(&ApplyParams::new(ApplyMode::Preview, plan.clone()));
            assert_eq!(
                json,
                format!(r#"{{"mode":"preview","plan":{}}}"#, wire(&plan))
            );
            assert_eq!(flat_string(&ApplyMode::Apply), "apply");
            assert!(
                serde_json::from_str::<ApplyParams>(&format!(r#"{{"plan":{}}}"#, wire(&plan)))
                    .is_err(),
                "an apply naming no mode read back as one"
            );
            assert!(
                serde_json::from_str::<ApplyParams>(&format!(
                    r#"{{"mode":"dry_run","plan":{}}}"#,
                    wire(&plan)
                ))
                .is_err(),
                "a mode nobody minted read back as one"
            );
            assert_eq!(
                ApplyParams::new(ApplyMode::Apply, plan.clone())
                    .plan
                    .vault(),
                &VaultAddress::name(name("notes"))
            );
        }
        // a_resolved_plan_in_any_answer_is_sent_back_verbatim
        {
            let plan = a_resolved_plan();
            let mut carriers: Vec<(String, serde_json::Value)> = apply_reports()
                .into_iter()
                .filter(|report| {
                    serde_json::to_value(report).expect("a report as JSON")["plan"]
                        == serde_json::to_value(&plan).expect("a plan as JSON")
                })
                .map(|report| {
                    let json = serde_json::to_value(&report).expect("a report as JSON");
                    (tag_string(&report, "outcome"), json["plan"].clone())
                })
                .collect();
            let details = [
                ErrorDetail::plan_refused(
                    plan.clone(),
                    a_forecast(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                ),
                ErrorDetail::plan_interrupted(
                    plan.clone(),
                    vec![path("notes/a.md")],
                    InterruptionCause::io_failure("the disk is full"),
                    Vec::new(),
                    Vec::new(),
                ),
                ErrorDetail::write_failed(plan.clone(), "the disk is full", Vec::new()),
                ErrorDetail::apply_not_run(a_park(), Some(plan.clone())),
                ErrorDetail::apply_outcome_unknown(plan.clone()),
            ];
            for detail in details {
                let envelope = ErrorEnvelope::new("the apply did not apply", detail);
                let json = serde_json::to_value(&envelope).expect("an envelope as JSON");
                carriers.push((
                    json["code"].as_str().expect("a code").to_owned(),
                    json["detail"]["plan"].clone(),
                ));
            }
            let carried: BTreeSet<&str> = carriers.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(
                carried,
                [
                    "previewed",
                    "applied",
                    "vault/plan-refused",
                    "vault/plan-interrupted",
                    "vault/write-failed",
                    "host/apply-not-run",
                    "host/apply-outcome-unknown",
                ]
                .into_iter()
                .collect(),
                "an answer carrying a resolved plan is left out of this check"
            );
            for (carrier, carried) in carriers {
                let request = format!(r#"{{"mode":"apply","plan":{carried}}}"#);
                let params: ApplyParams = serde_json::from_str(&request).unwrap_or_else(|error| {
                    panic!("the plan {carrier} carries does not read as a request's plan: {error}")
                });
                assert_eq!(
                    params.plan,
                    PlanDocument::resolved(plan.clone()),
                    "the plan {carrier} carries read back as another plan"
                );
                assert_eq!(
                    serde_json::to_value(&params.plan).expect("a plan as JSON"),
                    carried
                );
            }
        }
    }

    /// Repair confidence thresholds, provenance advisory states, strict unknown-field refusal, bounded sample/value/field heads, and RepairParams restrictions.
    #[test]
    fn repair_provenance_advisory_and_head_boundaries() {
        // a_confidence_threshold_admits_its_own_level_and_every_stronger_one
        {
            use Confidence::{Declared, Derived, Suggested};
            let admits = |threshold: Confidence| {
                [Declared, Derived, Suggested]
                    .into_iter()
                    .filter(|level| threshold.admits(*level))
                    .collect::<Vec<_>>()
            };
            assert_eq!(admits(Declared), [Declared]);
            assert_eq!(admits(Derived), [Declared, Derived]);
            assert_eq!(admits(Suggested), [Declared, Derived, Suggested]);
            assert_eq!(Confidence::DEFAULT_THRESHOLD, Derived);
            assert!(Declared < Derived && Derived < Suggested);
            for (level, text) in [
                (Declared, r#""declared""#),
                (Derived, r#""derived""#),
                (Suggested, r#""suggested""#),
            ] {
                assert_eq!(wire(&level), text);
                round_trip(&level);
            }
            assert!(serde_json::from_str::<Confidence>(r#""certain""#).is_err());
        }
        // every_repair_plan_type_round_trips_and_refuses_an_unknown_field
        {
            let provenance = a_provenance();
            round_trip(&provenance);
            round_trip(&Provenance::new(3, Vec::new()));
            for citation in &provenance.citations {
                round_trip(citation);
            }
            for finding in &provenance.citations[0].findings {
                round_trip(finding);
            }
            for skipped in &provenance.skipped {
                round_trip(skipped);
                round_trip(&skipped.candidates);
            }
            round_trip(&ValueCandidate::new(a_value("done")).by_rule("closed-status"));
            round_trip(&RequiredField::new("owner").with_default(a_value("someone")));
            round_trip(&PlanCondition::address_resolution(
                a_link_key(),
                Resolves::several(),
            ));

            let json = serde_json::to_value(&provenance).expect("provenance as JSON");
            for pointer in [
                "",
                "/citations/0",
                "/citations/0/findings/0",
                "/citations/0/findings/1/value",
                "/skipped/0/candidates/head",
                "/skipped/0/candidates/head/candidates/0",
                "/skipped/1/value",
                "/skipped/1/candidates/head/candidates/0/value",
                "/skipped/3/required_fields/fields/0/default",
                "/skipped/0",
                "/skipped/0/candidates",
                "/skipped/1/candidates",
                "/skipped/1/candidates/head",
                "/skipped/1/candidates/head/candidates/0",
                "/skipped/3/required_fields",
                "/skipped/3/required_fields/fields/0",
            ] {
                assert!(
                    serde_json::from_str::<Provenance>(&with_surprise(&json, pointer)).is_err(),
                    "provenance carrying an unknown field at `{pointer}` read back"
                );
            }
            let condition = serde_json::to_value(PlanCondition::address_resolution(
                a_link_key(),
                Resolves::none(),
            ))
            .expect("a condition as JSON");
            for pointer in ["", "/link", "/after"] {
                assert!(
                    serde_json::from_str::<PlanCondition>(&with_surprise(&condition, pointer))
                        .is_err(),
                    "an address resolution carrying an unknown field at `{pointer}` read back"
                );
            }
        }
        // a_provenance_carries_its_advisories_in_one_of_three_states
        {
            let bare = Provenance::new(3, Vec::new());
            assert_eq!(
                wire(&bare),
                r#"{"finding_generation":3,"citations":[],"skipped":[]}"#,
                "a continuation batch carries no advisories"
            );
            round_trip(&bare);

            let narrowed = bare
                .clone()
                .with_advisories(RepairAdvisories::omitted_narrowed());
            assert_eq!(
                wire(&narrowed),
                r#"{"finding_generation":3,"citations":[],"skipped":[],"advisories":{"omitted":"narrowed"}}"#
            );
            round_trip(&narrowed);

            let items: Vec<RepairAdvisory> = every_repair_advisory()
                .into_iter()
                .map(|(advisory, _)| advisory)
                .collect();
            let computed = bare.clone().with_advisories(
                RepairAdvisories::computed(items.clone(), items.len() as u64)
                    .expect("a whole list"),
            );
            round_trip(&computed);
            let json = serde_json::to_value(&computed).expect("provenance as JSON");
            assert_eq!(json["advisories"]["computed"]["total"], items.len());
            assert_eq!(
                json["advisories"]["computed"]["items"]
                    .as_array()
                    .map(Vec::len),
                Some(items.len())
            );

            // A truncated list is implicit: fewer items than the total.
            let truncated = RepairAdvisories::computed(items[..2].to_vec(), 40).expect("a head");
            let RepairAdvisories::Computed(list) = &truncated else {
                panic!("not computed: {truncated:?}");
            };
            assert_eq!((list.items().len(), list.total()), (2, 40));
            assert!(list.is_truncated());
            round_trip(&bare.with_advisories(truncated));

            // Truncation is the total exceeding the items, and no sooner.
            let whole = ComputedAdvisories::new(items[..2].to_vec(), 2).expect("a whole list");
            assert!(!whole.is_truncated(), "a total equal to its items");
            let empty = ComputedAdvisories::new(Vec::new(), 0).expect("an empty list");
            assert!(!empty.is_truncated(), "no items out of none");
            let cut = ComputedAdvisories::new(items[..2].to_vec(), 3).expect("a head");
            assert!(cut.is_truncated(), "a total one above its items");
            assert_eq!(
                RepairAdvisories::omitted(AdvisoriesOmitted::Narrowed),
                RepairAdvisories::omitted_narrowed()
            );
            assert_eq!(
                wire(&RepairAdvisories::computed(Vec::new(), 0).expect("an empty list")),
                r#"{"computed":{"items":[],"total":0}}"#
            );
        }
        // a_provenance_refuses_an_advisory_it_does_not_know
        {
            let items: Vec<RepairAdvisory> = every_repair_advisory()
                .into_iter()
                .map(|(advisory, _)| advisory)
                .collect();
            let provenance = Provenance::new(3, Vec::new()).with_advisories(
                RepairAdvisories::computed(items.clone(), items.len() as u64)
                    .expect("a whole list"),
            );
            let json = serde_json::to_value(&provenance).expect("provenance as JSON");
            for pointer in [
                "/advisories/computed",
                "/advisories/computed/items/0",
                "/advisories/computed/items/0/types/0",
                "/advisories/computed/items/0/sample",
                "/advisories/computed/items/1/shapes/0",
                "/advisories/computed/items/2",
                "/advisories/computed/items/2/sample",
                "/advisories/computed/items/3/spellings/0",
                "/advisories/computed/items/4",
                "/advisories/computed/items/4/hygiene",
                "/advisories/computed/items/5/hygiene",
                "/advisories/computed/items/6/hygiene",
                "/advisories/computed/items/6/hygiene/conflict",
                "/advisories/computed/items/7/hygiene/conflict",
                "/advisories/computed/items/8/hygiene/conflict",
            ] {
                assert!(
                    serde_json::from_str::<Provenance>(&with_surprise(&json, pointer)).is_err(),
                    "provenance carrying an unknown field at `{pointer}` read back"
                );
            }

            let advisories = |state: &str| {
                format!(
                    r#"{{"finding_generation":3,"citations":[],"skipped":[],"advisories":{state}}}"#
                )
            };
            assert!(
                serde_json::from_str::<Provenance>(&advisories(r#"{"omitted":"narrowed"}"#))
                    .is_ok()
            );
            for refused in [
                r#"{"omitted":"unnarrowed"}"#,
                r#"{"omitted":"narrowed","computed":{"items":[],"total":0}}"#,
                r#"{"pending":"narrowed"}"#,
                r#"{"computed":{"items":[],"total":0,"surprise":true}}"#,
                r#"{"computed":{"items":[{"kind":"mixed_colors","key":"a"}],"total":1}}"#,
                r#"{"computed":{"items":[{"kind":"schema_hygiene","hygiene":{"case":"rule_is_loud","rule":"r"}}],"total":1}}"#,
                r#"{"computed":{"items":[{"kind":"schema_hygiene","hygiene":{"case":"empty_combination","rules":["a"],"conflict":{"of":"empty_one_of","field":"f"}}}],"total":1}}"#,
                r#"{"computed":{"items":[{"kind":"schema_hygiene","hygiene":{"case":"empty_combination","rules":["a","b"],"conflict":{"of":"unfair"}}}],"total":1}}"#,
                r#""narrowed""#,
                "{}",
            ] {
                assert!(
                    serde_json::from_str::<Provenance>(&advisories(refused)).is_err(),
                    "advisories {refused} read back"
                );
            }
        }
        // an_advisory_refuses_a_sample_or_a_total_that_does_not_hold
        {
            let sample = |count: usize, total: u64| {
                let paths: Vec<String> = (0..count)
                    .map(|index| format!("notes/n{index}.md"))
                    .collect();
                serde_json::json!({ "paths": paths, "total": total })
            };
            let advisory = |sample: serde_json::Value| {
                serde_json::json!({
                    "kind": "mixed_types",
                    "key": "priority",
                    "types": [{ "type": "string", "documents": 1 }],
                    "sample": sample,
                })
                .to_string()
            };
            for count in 0..=CANDIDATE_HEAD {
                assert!(
                    serde_json::from_str::<RepairAdvisory>(&advisory(sample(
                        count,
                        count as u64 + 3
                    )))
                    .is_ok(),
                    "a sample of {count} was refused"
                );
            }
            let over =
                serde_json::from_str::<RepairAdvisory>(&advisory(sample(CANDIDATE_HEAD + 1, 20)))
                    .expect_err("a sample over the bound")
                    .to_string();
            assert!(over.contains("at most 5"), "{over}");
            assert!(serde_json::from_str::<RepairAdvisory>(&advisory(sample(3, 2))).is_err());

            // The constructor truncates to the bound and refuses a total below it.
            let truncated = a_sample(9, 9);
            assert_eq!(truncated.paths().len(), CANDIDATE_HEAD);
            assert!(truncated.is_truncated());
            assert!(DocumentPathHead::new([path("notes/a.md"), path("notes/b.md")], 1).is_err());

            // A computed total below its items.
            let items: Vec<_> = every_repair_advisory()
                .into_iter()
                .map(|(advisory, _)| serde_json::to_value(advisory).expect("an advisory as JSON"))
                .collect();
            let computed = |total: u64| {
                serde_json::json!({ "computed": { "items": items, "total": total } }).to_string()
            };
            let state = |json: &str| serde_json::from_str::<RepairAdvisories>(json);
            assert!(state(&computed(items.len() as u64)).is_ok());
            assert!(state(&computed(items.len() as u64 + 90)).is_ok());
            assert!(state(&computed(items.len() as u64 - 1)).is_err());
            let refusal = RepairAdvisories::computed(
                every_repair_advisory()
                    .into_iter()
                    .map(|(advisory, _)| advisory),
                2,
            )
            .expect_err("a total below its items");
            assert_eq!((refusal.head(), refusal.total()), (items.len(), 2));
        }
        // the_repair_heads_refuse_what_the_candidate_head_refuses
        {
            let value_candidate =
                |index: usize| ValueCandidate::new(a_value(&format!("value-{index}")));
            let field = |index: usize| RequiredField::new(format!("field-{index}"));

            let heads =
                ValueCandidateHead::new((0..9).map(value_candidate), 9).expect("a truncated head");
            assert_eq!(heads.candidates().len(), CANDIDATE_HEAD);
            assert_eq!(heads.total(), 9);
            assert!(heads.is_truncated());
            let fields = RequiredFieldHead::new((0..9).map(field), 9).expect("a truncated head");
            assert_eq!(fields.fields().len(), CANDIDATE_HEAD);
            assert!(fields.is_truncated());

            let refusal = ValueCandidateHead::new((0..3).map(value_candidate), 2)
                .expect_err("a total below its head");
            assert_eq!((refusal.head(), refusal.total()), (3, 2));
            assert!(RequiredFieldHead::new((0..3).map(field), 2).is_err());

            let value_json = |count: usize, total: u64| {
                let candidates: Vec<_> = (0..count).map(value_candidate).collect();
                serde_json::json!({ "candidates": candidates, "total": total }).to_string()
            };
            let field_json = |count: usize, total: u64| {
                let fields: Vec<_> = (0..count).map(field).collect();
                serde_json::json!({ "fields": fields, "total": total }).to_string()
            };
            for count in 0..=CANDIDATE_HEAD {
                let total = count as u64;
                assert!(
                    serde_json::from_str::<ValueCandidateHead>(&value_json(count, total)).is_ok(),
                    "a value head of {count} was refused"
                );
                assert!(
                    serde_json::from_str::<RequiredFieldHead>(&field_json(count, total + 4))
                        .is_ok(),
                    "a required-field head of {count} was refused"
                );
            }
            let over = CANDIDATE_HEAD + 1;
            let refusal = serde_json::from_str::<ValueCandidateHead>(&value_json(over, 20))
                .expect_err("a value head over the bound")
                .to_string();
            assert!(refusal.contains("at most 5"), "{refusal}");
            let refusal = serde_json::from_str::<RequiredFieldHead>(&field_json(over, 20))
                .expect_err("a required-field head over the bound")
                .to_string();
            assert!(refusal.contains("at most 5"), "{refusal}");
            assert!(serde_json::from_str::<ValueCandidateHead>(&value_json(3, 2)).is_err());
            assert!(serde_json::from_str::<RequiredFieldHead>(&field_json(3, 2)).is_err());
            assert!(
                serde_json::from_str::<ValueCandidateHead>(&spliced(
                    &value_json(1, 1),
                    r#""total":1"#,
                    r#""total":1,"surprise":true"#
                ))
                .is_err()
            );
            assert!(
                serde_json::from_str::<RequiredFieldHead>(&spliced(
                    &field_json(1, 1),
                    r#""total":1"#,
                    r#""total":1,"surprise":true"#
                ))
                .is_err()
            );

            // The same bound holds where a head rides in a skipped finding.
            let skipped = |candidates: &str| {
                format!(
                    r#"{{"finding":1,"reason":"tie","candidates":{{"of":"values","head":{candidates}}}}}"#
                )
            };
            assert!(serde_json::from_str::<SkippedFinding>(&skipped(&value_json(5, 5))).is_ok());
            assert!(serde_json::from_str::<SkippedFinding>(&skipped(&value_json(6, 6))).is_err());
            assert!(serde_json::from_str::<SkippedFinding>(&skipped(&value_json(2, 1))).is_err());
            let brings_in = |head: &str| {
                format!(
                    r#"{{"finding":1,"reason":"brings_in_required_fields","required_fields":{head}}}"#
                )
            };
            assert!(serde_json::from_str::<SkippedFinding>(&brings_in(&field_json(5, 5))).is_ok());
            assert!(serde_json::from_str::<SkippedFinding>(&brings_in(&field_json(6, 6))).is_err());
            assert!(serde_json::from_str::<SkippedFinding>(&brings_in(&field_json(2, 1))).is_err());
            // A document head is the candidate head as it is.
            let documents = |head: &str| {
                format!(
                    r#"{{"finding":1,"reason":"ambiguous_link","candidates":{{"of":"documents","head":{head}}}}}"#
                )
            };
            let candidates = |count: usize| -> Vec<_> {
                (0..count)
                    .map(|index| candidate(&format!("notes/{index}")))
                    .collect()
            };
            for (count, total, accepted) in [(5, 5, true), (6, 6, false), (2, 1, false)] {
                let head = serde_json::json!({ "candidates": candidates(count), "total": total });
                assert_eq!(
                    serde_json::from_str::<SkippedFinding>(&documents(&head.to_string())).is_ok(),
                    accepted,
                    "a document head of {count} out of {total}"
                );
            }
        }
        // a_repair_request_names_its_mode_and_takes_no_force_or_conditions
        {
            let vault = VaultAddress::name(name("notes"));
            let bare = RepairParams::new(vault.clone(), ApplyMode::Preview);
            assert_eq!(
                wire(&bare),
                r#"{"vault":{"by":"name","name":"notes"},"mode":"preview"}"#
            );
            assert_eq!(bare.threshold(), Confidence::Derived);
            round_trip(&bare);
            let full = RepairParams::new(vault, ApplyMode::Apply)
                .with_predicates(predicates())
                .with_kinds(finding_kinds())
                .with_severity(Severity::Error)
                .with_rule("closed-status")
                .with_limit(20)
                .with_after(Cursor::new(
                    Snapshot::new("epoch-1", 7, None, None),
                    CursorKey::repair_document("notes/m.md"),
                ))
                .with_threshold(Confidence::Suggested);
            round_trip(&full);
            assert_eq!(full.threshold(), Confidence::Suggested);
            assert_eq!(
                RepairParams::new(VaultAddress::name(name("notes")), ApplyMode::Apply)
                    .with_threshold(Confidence::Declared)
                    .threshold(),
                Confidence::Declared
            );

            // The mode has no default.
            assert!(
                serde_json::from_str::<RepairParams>(r#"{"vault":{"by":"name","name":"notes"}}"#)
                    .is_err()
            );
            for foreign in [
                r#""force":true"#,
                r#""conditions":[]"#,
                r#""summary":false"#,
                r#""surprise":1"#,
            ] {
                let json = format!(
                    r#"{{"vault":{{"by":"name","name":"notes"}},"mode":"apply",{foreign}}}"#
                );
                assert!(
                    serde_json::from_str::<RepairParams>(&json).is_err(),
                    "a repair request carrying {foreign} read back"
                );
            }
            // A cursor is one opaque string; a position nobody minted is refused.
            assert!(
                serde_json::from_str::<RepairParams>(
                    r#"{"vault":{"by":"name","name":"notes"},"mode":"apply","after":"not a cursor"}"#
                )
                .is_err()
            );
        }
    }

    /// FindingKind scope/severity partitions, ReasonCode namespaces, VaultAnswer completeness, and Facet cursor-key mapping.
    #[test]
    fn finding_kind_scope_severity_and_facet_invariants() {
        // a_selector_is_a_kind_or_the_shorthand_and_expands_to_real_kinds
        {
            for kind in finding_kinds() {
                let selector = FindingSelector::from(kind);
                assert_eq!(FindingSelector::try_from(kind.as_str()), Ok(selector));
                assert_eq!(selector.as_str(), kind.as_str());
                assert_eq!(selector.kinds(), [kind]);
                round_trip(&selector);
            }
            let shorthand = FindingSelector::try_from("link/missing-anchor").expect("a selector");
            assert_eq!(
                shorthand.kinds(),
                [FindingKind::MissingHeading, FindingKind::MissingBlock]
            );
            assert_eq!(wire(&shorthand), r#""link/missing-anchor""#);
            round_trip(&shorthand);
            for kinds in [
                vec![shorthand],
                vec![shorthand, FindingKind::MissingBlock.into()],
            ] {
                let vault = VaultAddress::name(name("notes"));
                round_trip(&ValidateParams::new(vault.clone()).with_kinds(kinds.clone()));
                round_trip(&RepairParams::new(vault, ApplyMode::Preview).with_kinds(kinds));
            }
        }
        // fields_and_targets_are_additive_lists_beside_kinds
        {
            // The bytes a request naming neither had before either existed,
            // written out rather than built.
            let validate = r#"{"vault":{"by":"name","name":"notes"},"predicates":[],"kinds":[],"severity":null,"rule":null,"summary":false,"limit":null,"after":null}"#;
            let repair = r#"{"vault":{"by":"name","name":"notes"},"mode":"preview"}"#;
            let vault = VaultAddress::name(name("notes"));
            let bare = ValidateParams::new(vault.clone());
            assert_eq!(wire(&bare), validate);
            assert_eq!(
                serde_json::from_str::<ValidateParams>(validate).unwrap(),
                bare
            );
            let mending = RepairParams::new(vault, ApplyMode::Preview);
            assert_eq!(wire(&mending), repair);
            assert_eq!(
                serde_json::from_str::<RepairParams>(repair).unwrap(),
                mending
            );

            let about = bare
                .with_fields(["owner", "status"])
                .with_targets(["gone#Part"]);
            assert_eq!(
                wire(&about),
                validate.replace(
                    r#""kinds":[],"#,
                    r#""kinds":[],"fields":["owner","status"],"targets":["gone#Part"],"#
                )
            );
            round_trip(&about);
            let mending = mending.with_fields(["owner"]).with_targets(["gone"]);
            assert_eq!(
                wire(&mending),
                repair.replace(
                    r#""preview""#,
                    r#""preview","fields":["owner"],"targets":["gone"]"#
                )
            );
            round_trip(&mending);
            let schema = serde_json::to_value(schemars::schema_for!(ValidateParams)).unwrap();
            for optional in ["fields", "targets"] {
                assert!(schema["properties"][optional].is_object(), "{optional}");
                let required = schema["required"].as_array().unwrap();
                assert!(!required.contains(&optional.into()), "{optional}");
            }
        }
        // a_family_covers_every_kind_under_its_prefix
        {
            let codes = |kinds: &[FindingKind]| {
                let mut codes: Vec<&str> = kinds.iter().map(FindingKind::as_str).collect();
                codes.sort_unstable();
                codes
            };
            let mut covered = Vec::new();
            for word in ["directory/*", "document/*", "field/*", "link/*"] {
                let family = FindingSelector::try_from(word).expect("a selector");
                let prefix = word.strip_suffix('*').expect("a family word");
                let members: Vec<FindingKind> = finding_kinds()
                    .into_iter()
                    .filter(|kind| kind.as_str().starts_with(prefix))
                    .collect();
                assert!(!members.is_empty(), "{word}");
                assert_eq!(codes(family.kinds()), codes(&members), "{word}");
                assert_eq!(wire(&family), format!("\"{word}\""));
                assert_eq!(family.to_string(), word);
                round_trip(&family);
                let vault = VaultAddress::name(name("notes"));
                round_trip(&ValidateParams::new(vault.clone()).with_kinds([family]));
                round_trip(&RepairParams::new(vault, ApplyMode::Preview).with_kinds([family]));
                covered.extend_from_slice(family.kinds());
            }
            // Every kind the registry holds stands in exactly one family.
            assert_eq!(codes(&covered), codes(&finding_kinds()));
        }
        // an_unknown_selector_is_refused_with_what_is_accepted
        {
            for unknown in [
                "",
                "link",
                "*",
                "*/*",
                "link/",
                "link/b*",
                "LINK/*",
                "tag/*",
                " link/*",
                "link/missing",
                "Link/Missing-Anchor",
                " link/missing-anchor",
                "link-anchor-missing",
            ] {
                assert!(FindingSelector::try_from(unknown).is_err(), "{unknown:?}");
                let refused = serde_json::from_value::<FindingSelector>(unknown.into())
                    .expect_err(unknown)
                    .to_string();
                for accepted in [
                    "link/broken",
                    "link/missing-anchor",
                    "link/missing-block",
                    "`directory/*`",
                    "`document/*`",
                    "`field/*`",
                    "`link/*`",
                ] {
                    assert!(refused.contains(accepted), "{refused}");
                }
                let selecting = serde_json::json!({"op": "has_finding", "kind": unknown});
                assert!(serde_json::from_value::<Predicate>(selecting).is_err());
            }
        }
        // the_two_scopes_partition_the_finding_kinds
        {
            let spellings = |scope: FindingScope| {
                let mut kinds: Vec<&str> = finding_kinds()
                    .into_iter()
                    .filter(|kind| kind.scope() == scope)
                    .map(|kind| kind.as_str())
                    .collect();
                kinds.sort_unstable();
                kinds
            };
            let place = spellings(FindingScope::Place);
            let document = spellings(FindingScope::Document);
            assert_eq!(
                place,
                [
                    "directory/unreadable",
                    "document/body-bytes-not-utf8",
                    "document/path-bytes-not-utf8",
                    "document/path-names-no-document",
                ]
            );
            assert_eq!(
                document,
                [
                    "document/frontmatter-too-large",
                    "document/frontmatter-unclosed",
                    "document/frontmatter-unreadable",
                    "document/misplaced",
                    "document/rules-conflict",
                    "document/undeclared-tag",
                    "document/unreadable",
                    "field/forbidden",
                    "field/not-one-of",
                    "field/required-missing",
                    "field/rules-conflict",
                    "field/shape-mismatch",
                    "field/too-long",
                    "field/type-mismatch",
                    "field/wrong-target-type",
                    "link/ambiguous",
                    "link/broken",
                    "link/missing-block",
                    "link/missing-heading",
                    "link/vault-scheme",
                ]
            );
            assert_eq!(place.len() + document.len(), FindingKind::ALL.len());
        }
        // schema_kinds_are_document_scoped_warnings
        {
            for kind in [
                FindingKind::Misplaced,
                FindingKind::DocumentRulesConflict,
                FindingKind::RequiredMissing,
                FindingKind::Forbidden,
                FindingKind::NotOneOf,
                FindingKind::TooLong,
                FindingKind::WrongTargetType,
                FindingKind::TypeMismatch,
                FindingKind::ShapeMismatch,
                FindingKind::FieldRulesConflict,
            ] {
                assert_eq!(kind.scope(), FindingScope::Document, "{kind}");
                assert_eq!(kind.default_severity(), Severity::Warning, "{kind}");
            }
        }
        // link_kinds_are_document_scoped_warnings
        {
            for kind in [
                FindingKind::Broken,
                FindingKind::Ambiguous,
                FindingKind::MissingHeading,
                FindingKind::MissingBlock,
                FindingKind::VaultScheme,
            ] {
                assert_eq!(kind.scope(), FindingScope::Document, "{kind}");
                assert_eq!(kind.default_severity(), Severity::Warning, "{kind}");
            }
        }
        // an_unreadable_document_finding_stands_beside_its_names_only_row
        {
            let kind: FindingKind =
                serde_json::from_str(r#""document/unreadable""#).expect("unreadable document kind");
            assert_eq!(kind, FindingKind::UnreadableDocument);
            assert_eq!(kind.scope(), FindingScope::Document);
            assert_eq!(kind.default_severity(), Severity::Error);
            round_trip(&kind);
            assert_eq!(
                wire(&SkipReason::UnreadableTarget),
                r#""unreadable_target""#
            );
            round_trip(&SkipReason::UnreadableTarget);
            assert_eq!(
                wire(&SkipReason::RouteFieldUnusable),
                r#""route_field_unusable""#
            );
            round_trip(&SkipReason::RouteFieldUnusable);
        }
        // an_unreadable_directory_finding_marks_a_place
        {
            let kind: FindingKind = serde_json::from_str(r#""directory/unreadable""#)
                .expect("unreadable directory kind");
            assert_eq!(kind.as_str(), "directory/unreadable");
            assert_eq!(kind.scope(), FindingScope::Place);
            assert_eq!(kind.default_severity(), Severity::Error);
            round_trip(&kind);
        }
        // every_code_sits_in_one_of_the_six_namespaces
        {
            let namespaces: BTreeSet<String> = reason_codes()
                .iter()
                .map(|code| {
                    flat_string(code)
                        .split_once('/')
                        .expect("a code carries a namespace")
                        .0
                        .to_string()
                })
                .collect();
            assert_eq!(
                namespaces,
                ["host", "vault", "engine", "request", "serve", "token"]
                    .map(str::to_string)
                    .into_iter()
                    .collect()
            );
        }
        // a_vault_answer_is_complete_exactly_when_nothing_was_left_unapplied
        {
            let reading = || AnswerReading::new(TrustState::Ready, "epoch-1", 12);
            let whole: VaultAnswer<u64> = VaultAnswer::new(reading(), vec![], 3);
            assert!(whole.is_complete());
            assert!(whole.advisories.is_empty());
            assert_eq!(whole.report, 3);
            round_trip(&whole);
            assert_eq!(
                wire(&whole),
                r#"{"reading":{"trust":{"state":"ready"},"epoch":"epoch-1","generation":12},"unsatisfied":[],"advisories":[],"report":3}"#
            );

            let advised: VaultAnswer<u64> =
                VaultAnswer::new(reading(), vec![], 3).with_advisories(answer_advisories());
            assert!(advised.is_complete());
            assert_eq!(advised.advisories, answer_advisories());
            round_trip(&advised);

            let partial: VaultAnswer<u64> = VaultAnswer::new(reading(), unsatisfied_parts(), 3);
            assert!(!partial.is_complete());
            assert_eq!(partial.unsatisfied.len(), unsatisfied_parts().len());
            round_trip(&partial);
        }
        // every_facet_names_the_kind_a_cursor_orders_it_under
        {
            for facet in facets() {
                let kind = facet.kind();
                let key = CursorKey::facet(kind, "type");
                round_trip(&key);
                let json = serde_json::to_value(&key).expect("a key as JSON");
                assert_eq!(json["kind"], serde_json::to_value(kind).unwrap());
            }
            let kinds: BTreeSet<String> = facets()
                .iter()
                .map(|facet| flat_string(&facet.kind()))
                .collect();
            assert_eq!(
                kinds,
                facet_kinds()
                    .iter()
                    .map(flat_string)
                    .collect::<BTreeSet<_>>()
            );
            assert_eq!(
                wire(&Facet::declared_field("due", FieldType::Date, None)),
                r#"{"facet":"declared_field","key":"due","field_type":"date"}"#,
                "a field declaring no shape admits either, and its facet carries none"
            );
            assert_eq!(
                wire(&Facet::declared_field(
                    "tags",
                    FieldType::Tags,
                    Some(FieldShape::List)
                )),
                r#"{"facet":"declared_field","key":"tags","field_type":"tags","shape":"list"}"#
            );
            assert_eq!(
                wire(&Facet::declared_field(
                    "project",
                    FieldType::Link,
                    Some(FieldShape::Single)
                )),
                r#"{"facet":"declared_field","key":"project","field_type":"link","shape":"single"}"#
            );
            assert_eq!(
                wire(&Facet::undeclared_tags(TagStance::Report)),
                r#"{"facet":"undeclared_tags","stance":"report"}"#
            );
            assert_eq!(
                wire(&Facet::creation_rule(
                    "task",
                    "tasks/{{seq}}.md",
                    vec!["title".to_string()],
                    ValueMap::new([
                        ("status".to_string(), AuthoredValue::string("todo")),
                        (
                            "meta".to_string(),
                            AuthoredValue::list([AuthoredValue::Integer(1), AuthoredValue::Null]),
                        ),
                    ])
                    .expect("each key once"),
                    Some("# {{var.title}}\n".to_string()),
                )),
                r##"{"facet":"creation_rule","name":"task","target":"tasks/{{seq}}.md","variables":["title"],"frontmatter_defaults":{"status":"todo","meta":[1,null]},"body":"# {{var.title}}\n"}"##,
                "a creation rule reports its templates as their source text and its defaults as the values they are written as"
            );
            assert_eq!(
                wire(&Facet::inbox("inbox/{{seq}}.md")),
                r#"{"facet":"inbox","target":"inbox/{{seq}}.md"}"#
            );
            assert_eq!(
                wire(&Facet::folder("projects/alpha")),
                r#"{"facet":"folder","path":"projects/alpha"}"#
            );
            assert_eq!(
                wire(&Facet::folder(ROOT_FOLDER)),
                r#"{"facet":"folder","path":"."}"#,
                "the vault root is spelled as one dot"
            );
            let by_default: Vec<&str> = FacetKind::ALL
                .iter()
                .filter(|kind| kind.reported_by_default())
                .map(FacetKind::as_str)
                .collect();
            assert_eq!(by_default.len(), FacetKind::ALL.len() - 1);
            assert!(
                !by_default.contains(&"folder"),
                "the folder inventory is opt-in"
            );
            assert_eq!(
                wire(&Facet::observed_field(
                    "aliases",
                    [
                        ContainerKind::Sequence,
                        ContainerKind::Scalar,
                        ContainerKind::Sequence
                    ]
                )),
                r#"{"facet":"observed_field","key":"aliases","containers":["scalar","sequence"]}"#,
                "an observed field lists each container once, in the vocabulary's order"
            );
            for kind in facet_kinds() {
                assert_eq!(kind.as_str(), flat_string(&kind));
            }
        }
        // every_facet_says_where_a_page_of_facets_stops_at_it
        {
            for (facet, kind, key) in [
                (
                    Facet::declared_field("due", FieldType::Date, Some(FieldShape::Single)),
                    FacetKind::DeclaredField,
                    "due",
                ),
                (Facet::rule(every_part_rule()), FacetKind::Rule, "tasks"),
                (
                    Facet::observed_field("author", [ContainerKind::Sequence]),
                    FacetKind::ObservedField,
                    "author",
                ),
                (Facet::declared_tag("area"), FacetKind::DeclaredTag, "area"),
                (
                    Facet::tag_pattern("person/**"),
                    FacetKind::TagPattern,
                    "person/**",
                ),
                (
                    Facet::path_rule(PathRuleKind::AmbiguityIgnore, "archive/**"),
                    FacetKind::PathRule,
                    "archive/**",
                ),
                (
                    Facet::undeclared_tags(TagStance::Allow),
                    FacetKind::UndeclaredTags,
                    "allow",
                ),
                (
                    Facet::undeclared_tags(TagStance::Report),
                    FacetKind::UndeclaredTags,
                    "report",
                ),
                (
                    Facet::creation_rule(
                        "task",
                        "tasks/{{seq}}.md",
                        Vec::new(),
                        ValueMap::default(),
                        None,
                    ),
                    FacetKind::CreationRule,
                    "task",
                ),
                (
                    Facet::inbox("inbox/{{seq}}.md"),
                    FacetKind::Inbox,
                    "inbox/{{seq}}.md",
                ),
                (
                    Facet::folder("projects/alpha"),
                    FacetKind::Folder,
                    "projects/alpha",
                ),
                (Facet::folder(ROOT_FOLDER), FacetKind::Folder, "."),
            ] {
                let cursor_key = facet.cursor_key();
                assert_eq!(cursor_key, CursorKey::facet(kind, key));
                round_trip(&cursor_key);
                let json = serde_json::to_value(&cursor_key).expect("a key as JSON");
                assert_eq!(json["row"].as_str(), Some("facet"));
                assert_eq!(json["kind"].as_str(), Some(flat_string(&kind).as_str()));
                assert_eq!(json["key"].as_str(), Some(key));
            }
            for facet in facets() {
                let json = serde_json::to_value(facet.cursor_key()).expect("a key as JSON");
                assert_eq!(
                    json["kind"].as_str(),
                    Some(flat_string(&facet.kind()).as_str()),
                    "a facet is keyed under a kind that is not its own: {facet:?}"
                );
                assert!(
                    json["key"].as_str().is_some_and(|key| !key.is_empty()),
                    "a facet stops a page at no text at all: {facet:?}"
                );
            }
        }
    }
}

/// What a waiting client reads off two warming samples: forward movement within
/// and between steps of one run, and nothing else.
mod warming_progress {
    use norn_wire::{BuildStep, NotReady, TrustState, WarmingPhase};

    fn healing(run: u64, step: Option<BuildStep>, healed: u64, total: Option<u64>) -> NotReady {
        NotReady::warming(WarmingPhase::Healing, run, step, healed, total)
    }

    fn installing(run: u64) -> NotReady {
        NotReady::warming(WarmingPhase::InstallingCoverage, run, None, 0, None)
    }

    #[test]
    fn a_build_advances_within_and_between_its_five_steps_and_nothing_else_does() {
        let steps = BuildStep::ALL;
        assert_eq!(
            steps,
            [
                BuildStep::Names,
                BuildStep::Content,
                BuildStep::Structure,
                BuildStep::LinkHealth,
                BuildStep::FullText,
            ]
        );
        // advancing_into_the_first_step_from_the_prologue_is_progress
        assert!(healing(7, Some(BuildStep::Names), 0, None).advances_over(&installing(7)));
        for pair in steps.windows(2) {
            let earlier = healing(7, Some(pair[0]), 500, Some(500));
            let later = healing(7, Some(pair[1]), 0, Some(500));
            assert!(
                later.advances_over(&earlier),
                "{:?} at zero did not advance over {:?} at its end",
                pair[1],
                pair[0]
            );
            assert!(
                !earlier.advances_over(&later),
                "going back to {:?} read as progress",
                pair[0]
            );
        }
        for step in steps {
            let first = healing(7, Some(step), 10, None);
            let more = healing(7, Some(step), 11, None);
            assert!(more.advances_over(&first), "{step:?} 10 → 11 is progress");
            assert!(
                !first.advances_over(&first),
                "a repeated sample is not progress"
            );
            assert!(
                !healing(7, Some(step), 10, Some(900)).advances_over(&first),
                "an estimate that changed alone is not progress"
            );
            assert!(
                !first.advances_over(&more),
                "a count that went back is not progress"
            );
            assert!(
                !healing(8, Some(step), 11, None).advances_over(&first),
                "a new run is a restart, not progress"
            );
        }
    }

    #[test]
    fn an_existing_store_heal_advances_on_documents_checked_with_no_total() {
        let first = healing(3, None, 40, None);
        assert!(healing(3, None, 41, None).advances_over(&first));
        assert!(healing(3, None, 0, None).advances_over(&installing(3)));
        assert!(!healing(3, None, 40, None).advances_over(&first));
        assert!(!healing(4, None, 41, None).advances_over(&first));
        // a_heal_that_turns_into_a_build_is_a_restart_either_way
        assert!(!healing(3, Some(BuildStep::Names), 41, None).advances_over(&first));
        assert!(!first.advances_over(&healing(3, Some(BuildStep::Names), 1, None)));
    }

    #[test]
    fn nothing_but_warming_counts_as_progress() {
        let releasing = NotReady::warming(WarmingPhase::ReleasingCoverage, 5, None, 0, None);
        let healing_one = healing(5, None, 1, None);
        assert!(!releasing.advances_over(&healing_one));
        assert!(!healing_one.advances_over(&releasing));
        assert!(!installing(5).advances_over(&installing(5)));
        assert!(!installing(5).advances_over(&healing(5, None, 0, None)));
        assert!(!NotReady::unattached().advances_over(&healing_one));
        assert!(!healing_one.advances_over(&NotReady::unattached()));
    }

    #[test]
    fn status_and_refusal_carry_the_same_run_step_and_counters() {
        let state = TrustState::warming(
            WarmingPhase::Healing,
            9,
            Some(BuildStep::LinkHealth),
            12,
            Some(400),
        );
        assert_eq!(
            state.not_ready(),
            Some(NotReady::warming(
                WarmingPhase::Healing,
                9,
                Some(BuildStep::LinkHealth),
                12,
                Some(400)
            ))
        );
        let json = serde_json::to_value(&state).expect("a warming state as JSON");
        assert_eq!(
            json,
            serde_json::json!({
                "state": "warming",
                "phase": "healing",
                "run": 9,
                "step": "link_health",
                "healed": 12,
                "total_estimate": 400,
            })
        );
        let heal = serde_json::to_value(NotReady::warming(WarmingPhase::Healing, 9, None, 3, None))
            .expect("a heal as JSON");
        assert_eq!(heal["step"], serde_json::Value::Null);
        for (step, spelled) in BuildStep::ALL.into_iter().zip([
            "names",
            "content",
            "structure",
            "link_health",
            "full_text",
        ]) {
            assert_eq!(serde_json::to_value(step).unwrap(), spelled);
        }
    }
}

mod validate_verdict {
    use norn_wire::{FindingKind, KindTally, Page, Severity, ValidateReport};
    use serde_json::{Value, json};

    /// **Both shapes of a validate carry its error verdict**, a required
    /// boolean beside the rows or the tallies, so a reader never takes an
    /// absent verdict for a clean one.
    #[test]
    fn both_validate_shapes_carry_a_required_error_verdict() {
        let findings = ValidateReport::findings(Page::new(vec![], None, vec![]), [], true);
        assert_eq!(
            serde_json::to_value(&findings).unwrap(),
            json!({"shape":"findings","page":{"rows":[],"next":null,"moved":[]},
                "rule_sets":[],"has_errors":true})
        );
        let summary = ValidateReport::summary(
            [KindTally::new(
                FindingKind::UndeclaredTag,
                Severity::Warning,
                3,
            )],
            false,
        );
        let wire = serde_json::to_value(&summary).unwrap();
        assert_eq!(wire["has_errors"], false);
        assert_eq!(
            serde_json::from_value::<ValidateReport>(wire.clone()).unwrap(),
            summary
        );

        let mut unjudged = wire;
        unjudged.as_object_mut().unwrap().remove("has_errors");
        assert!(serde_json::from_value::<ValidateReport>(unjudged).is_err());

        let schema = serde_json::to_value(schemars::schema_for!(ValidateReport)).unwrap();
        let shapes = schema["oneOf"].as_array().expect("one branch per shape");
        assert_eq!(shapes.len(), 2);
        for shape in shapes {
            assert_eq!(
                shape["properties"]["has_errors"]["type"], "boolean",
                "{shape}"
            );
            let required: Vec<&Value> = shape["required"].as_array().unwrap().iter().collect();
            assert!(required.contains(&&json!("has_errors")), "{shape}");
        }
    }
}

/// **A ranking explanation is asked for, never assumed** (NORN-595): a
/// search request that omits `explain` reads as one that asks for none and
/// writes back without the field, a hit carrying no explanation writes no
/// field, and an explanation names either the one rung that scored the
/// answer, by method and native score, or each rung that contributed to a
/// fused score, by its one-based rank and its share.
mod search_explanations {
    use norn_wire::{
        DocumentPath, FusionMethod, Hit, HitExplanation, Rung, RungContribution, Score,
        ScoringMethod, SearchParams, VaultAddress, VaultName,
    };
    use serde_json::{Value, json};

    fn score(value: f64) -> Score {
        Score::new(value).expect("a finite score")
    }

    fn vault() -> VaultAddress {
        VaultAddress::name(VaultName::new("notes").expect("a name"))
    }

    #[test]
    fn a_request_that_omits_explain_asks_for_none_and_keeps_its_bytes() {
        let omitted = json!({"vault":{"by":"name","name":"notes"},"query":"alpha",
            "predicates":[],"rungs":{"select":"enabled","without":[]},"min_score":null,
            "columns":[],"limit":null,"after":null});
        let read: SearchParams = serde_json::from_value(omitted.clone()).expect("an old request");
        assert!(!read.explain);
        assert_eq!(read, SearchParams::new(vault(), "alpha"));
        assert_eq!(serde_json::to_value(&read).unwrap(), omitted);

        let explained = SearchParams::new(vault(), "alpha").with_explain();
        let mut expected = omitted;
        expected["explain"] = json!(true);
        assert_eq!(serde_json::to_value(&explained).unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<SearchParams>(expected).unwrap(),
            explained
        );

        let schema = serde_json::to_value(schemars::schema_for!(SearchParams)).unwrap();
        assert_eq!(schema["properties"]["explain"]["type"], "boolean");
        let required: Vec<&str> = schema["required"]
            .as_array()
            .expect("required properties")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!required.contains(&"explain"), "{required:?}");
    }

    #[test]
    fn a_hit_writes_an_explanation_only_where_it_carries_one() {
        let path = DocumentPath::new("notes/a.md").expect("a path");
        let plain = Hit::new(path.clone(), score(1.5));
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            json!({"path":"notes/a.md","score":1.5})
        );

        let single = Hit::new(path.clone(), score(1.5)).with_explanation(HitExplanation::single(
            Rung::Lexical,
            ScoringMethod::Bm25,
            score(1.5),
        ));
        assert_eq!(
            serde_json::to_value(&single).unwrap(),
            json!({"path":"notes/a.md","score":1.5,"explanation":
                {"ranking":"single","rung":"lexical","method":"bm25","score":1.5}})
        );
        let vector = HitExplanation::single(Rung::Vector, ScoringMethod::DotProduct, score(0.25));
        assert_eq!(
            serde_json::to_value(&vector).unwrap(),
            json!({"ranking":"single","rung":"vector","method":"dot_product","score":0.25})
        );

        let fused = HitExplanation::fused(
            60,
            vec![
                RungContribution::new(Rung::Lexical, 1, score(1.0 / 61.0)),
                RungContribution::new(Rung::Vector, 3, score(1.0 / 63.0)),
            ],
            score(1.0 / 61.0 + 1.0 / 63.0),
        );
        assert_eq!(
            serde_json::to_value(&fused).unwrap(),
            json!({"ranking":"fused","method":"reciprocal_rank","k":60,
                "contributions":[
                    {"rung":"lexical","rank":1,"contribution":1.0 / 61.0},
                    {"rung":"vector","rank":3,"contribution":1.0 / 63.0}],
                "score":1.0 / 61.0 + 1.0 / 63.0})
        );
        assert!(matches!(
            &fused,
            HitExplanation::Fused {
                method: FusionMethod::ReciprocalRank,
                ..
            }
        ));
        for hit in [
            plain,
            single,
            Hit::new(path, score(0.1)).with_explanation(fused),
        ] {
            let text = serde_json::to_string(&hit).unwrap();
            assert_eq!(serde_json::from_str::<Hit>(&text).unwrap(), hit, "{text}");
        }
    }
}

mod count_summary {
    use norn_wire::{
        CountParams, CountReport, CountSummary, DateSummary, GroupEntry, GroupKey, KeySummary,
        Page, Snapshot, Tally, VaultAddress, VaultName,
    };
    use serde_json::{Value, json};

    fn wire(value: &impl serde::Serialize) -> Value {
        serde_json::to_value(value).unwrap()
    }

    /// **An ordinary count keeps its bytes**: the request names no `summary`,
    /// a request without one is ordinary, and the answer is the page alone.
    #[test]
    fn an_ordinary_count_says_nothing_of_a_summary() {
        let vault = VaultAddress::name(VaultName::new("notes").unwrap());
        let ordinary = CountParams::new(vault).with_by([GroupKey::field("status")]);
        let asked = json!({"vault":{"by":"name","name":"notes"}, "predicates":[],
            "by":[{"by":"field","key":"status"}], "limit":null, "after":null});
        assert_eq!(wire(&ordinary), asked);
        assert_eq!(
            serde_json::from_value::<CountParams>(asked).unwrap(),
            ordinary
        );
        assert_eq!(wire(&ordinary.summarized())["summary"], json!(true));

        let page = CountReport::new(
            Page::new(
                vec![Tally::new([GroupEntry::value("draft")], 3)],
                None,
                vec![],
            ),
            Snapshot::new("epoch", 1, None, None),
        );
        assert_eq!(
            serde_json::to_string(&page).unwrap(),
            r#"{"rows":[{"group":[{"kind":"value","value":"draft"}],"count":3}],"next":null,"moved":[],"counted_at":{"epoch":"epoch","generation":1,"schema_fingerprint":null,"sidecar_revision":null}}"#
        );
        let read: CountReport = serde_json::from_value(wire(&page)).unwrap();
        assert_eq!(read, page);
        assert!(read.page().is_some() && read.summary().is_none());
    }

    /// **A summary says its shape and every count of each key**, the zeros
    /// and the absent range among them, and reads back as itself.
    #[test]
    fn a_summary_spells_every_count_of_each_key() {
        let summary = CountReport::Summary(CountSummary::new(
            3,
            [
                KeySummary::new(
                    GroupKey::field("due"),
                    1,
                    0,
                    [Tally::new([GroupEntry::value("2026-01-09")], 2)],
                    4,
                )
                .with_dates(DateSummary::new(
                    Some("2026-01-09".into()),
                    Some("2026-12-31".into()),
                    0,
                )),
                KeySummary::new(GroupKey::tag(), 3, 0, [], 0),
            ],
        ));
        let spelled = json!({"shape":"summary", "total":3, "keys":[
            {"by":{"by":"field","key":"due"}, "missing":1, "no_usable_value":0,
                "groups":[{"group":[{"kind":"value","value":"2026-01-09"}],"count":2}],
                "groups_omitted":4,
                "dates":{"earliest":"2026-01-09","latest":"2026-12-31","not_a_date":0}},
            {"by":{"by":"tag"}, "missing":3, "no_usable_value":0, "groups":[],
                "groups_omitted":0, "dates":null},
        ]});
        assert_eq!(wire(&summary), spelled);
        let read: CountReport = serde_json::from_value(spelled).unwrap();
        assert_eq!(read, summary);
        assert!(read.page().is_none() && read.summary().is_some());
    }
}

/// `get` of one target and of several: what each request and answer is on
/// the wire.
mod several_targets {
    use norn_wire::{
        AnswerShape, BlockRow, BodyText, Candidate, CandidateHead, Column, DocumentPath,
        DocumentRow, ErrorDetail, GetParams, GetReport, GetResult, GetTarget, HeadingRow, Hint,
        RequestBound, RequestPart, ResolutionTarget, SectionResult, Span, Unsatisfied,
        VaultAddress, VaultName,
    };
    use serde_json::json;

    fn vault() -> VaultAddress {
        VaultAddress::name(VaultName::new("notes").unwrap())
    }

    fn target(text: &str) -> ResolutionTarget {
        ResolutionTarget::new(text).unwrap()
    }

    fn path(text: &str) -> DocumentPath {
        DocumentPath::new(text).unwrap()
    }

    /// **A request of one target writes the bytes it always did**, and a list
    /// writes `targets` in the same place.
    #[test]
    fn a_request_writes_exactly_one_of_target_and_targets() {
        let one = GetParams::new(vault(), target("plan")).with_columns([Column::field("status")]);
        assert_eq!(
            serde_json::to_string(&one).unwrap(),
            r#"{"vault":{"by":"name","name":"notes"},"target":"plan","columns":[{"col":"field","key":"status"}],"collection":null,"limit":null,"after":null}"#
        );
        assert_eq!(one.target.as_slice(), [target("plan")]);

        let several = GetParams::several(vault(), [target("plan"), target("a/budget#Q1")]);
        let written = serde_json::to_string(&several).unwrap();
        assert_eq!(
            written,
            r#"{"vault":{"by":"name","name":"notes"},"targets":["plan","a/budget#Q1"],"columns":[],"collection":null,"limit":null,"after":null}"#
        );
        assert_eq!(
            serde_json::from_str::<GetParams>(&written).unwrap(),
            several
        );
        let listed_one = GetParams::several(vault(), [target("plan")]);
        assert!(matches!(&listed_one.target, GetTarget::Several(list) if list.len() == 1));
        assert_ne!(listed_one, GetParams::new(vault(), target("plan")));
    }

    #[test]
    fn a_request_naming_both_or_neither_is_refused_and_a_list_is_counted_by_the_host() {
        let request = |keys: serde_json::Value| {
            let mut body = json!({"vault":vault(),"columns":[]});
            body.as_object_mut()
                .unwrap()
                .extend(keys.as_object().unwrap().clone());
            serde_json::from_value::<GetParams>(body)
        };
        for (keys, word) in [
            (json!({"target":"a","targets":["b"]}), "not both"),
            (json!({"target":"a","targets":[]}), "not both"),
            (json!({}), "`target` or `targets`"),
            (json!({"targets":null}), "null"),
            (json!({"target":null}), "null"),
            (json!({"targets":["a", ""]}), ""),
        ] {
            let error = request(keys.clone()).unwrap_err().to_string();
            assert!(error.contains(word), "{keys}: {error}");
        }
        // The two bounds are the host's refusal, typed, so the reader keeps
        // the list it was given.
        assert!(request(json!({"targets":[]})).is_ok());
        assert!(request(json!({"targets":vec!["a"; 101]})).is_ok());
        assert_eq!(norn_wire::MAX_TARGETS, 100);
        let bound = ErrorDetail::out_of_bound(RequestBound::targets(101, norn_wire::MAX_TARGETS));
        assert_eq!(
            serde_json::to_value(bound).unwrap()["bound"],
            json!({"kind":"targets","given":101,"ceiling":100})
        );
        assert_eq!(
            serde_json::to_value(ErrorDetail::part_not_taken(
                RequestPart::Collection,
                Some(AnswerShape::Targets)
            ))
            .unwrap(),
            json!({"code":"request/part-not-taken","part":{"kind":"collection"},"answer":"targets"})
        );
    }

    #[test]
    fn the_schema_advertises_the_two_keys_exactly_one_required() {
        let schema = serde_json::to_value(schemars::schema_for!(GetParams)).unwrap();
        let targets = &schema["properties"]["targets"];
        assert_eq!(targets["minItems"], 1);
        assert_eq!(targets["maxItems"], 100);
        assert!(schema["properties"]["target"].is_object());
        assert_eq!(
            schema["oneOf"],
            json!([{"required":["target"]},{"required":["targets"]}])
        );
        let required = schema["required"].as_array().unwrap();
        assert!(
            !required
                .iter()
                .any(|key| key == "target" || key == "targets")
        );
    }

    #[test]
    fn a_result_carries_the_target_asked_for_and_what_it_named() {
        let head = CandidateHead::new(
            [
                Candidate::new(path("a/plan.md"), "a/plan"),
                Candidate::new(path("b/plan.md"), "b/plan"),
            ],
            2,
        )
        .unwrap();
        let report = GetReport::targets(
            [
                GetResult::record(target("budget"), DocumentRow::new(path("deep/budget.md"))),
                GetResult::section(
                    target("budget#Q1"),
                    path("deep/budget.md"),
                    HeadingRow::new(2, "Q1", "q1", Span::new(1, 1, 0)),
                    BodyText::new("", 9).unwrap(),
                ),
                GetResult::block(
                    target("budget#^b"),
                    path("deep/budget.md"),
                    BlockRow::new("b", None),
                    BodyText::new("x", 1).unwrap(),
                ),
                GetResult::missing(target("gone")),
                GetResult::ambiguous(target("plan"), head.clone(), Hint::resolves(target("plan"))),
            ],
            [],
        );
        let written = serde_json::to_value(&report).unwrap();
        assert_eq!(written["shape"], "targets");
        assert_eq!(written["rule_sets"], json!([]));
        let results = written["results"].as_array().unwrap();
        let tags: Vec<_> = results
            .iter()
            .map(|result| result["result"].as_str().unwrap())
            .collect();
        assert_eq!(tags, ["record", "section", "block", "missing", "ambiguous"]);
        assert_eq!(results[0]["target"], "budget");
        assert_eq!(results[0]["document"]["path"], "deep/budget.md");
        assert_eq!(results[1]["path"], "deep/budget.md");
        assert_eq!(results[3], json!({"result":"missing","target":"gone"}));
        assert_eq!(results[4]["head"], serde_json::to_value(head).unwrap());
        assert_eq!(
            serde_json::from_value::<GetReport>(written).unwrap(),
            report
        );
    }

    /// **`sections` is written only where named**, so a request without it
    /// keeps its bytes, and a request with it round-trips beside either key.
    #[test]
    fn sections_are_written_only_where_named_and_none_is_empty() {
        let none = GetParams::new(vault(), target("plan")).with_sections(Vec::<String>::new());
        assert_eq!(none, GetParams::new(vault(), target("plan")));
        assert!(!serde_json::to_string(&none).unwrap().contains("sections"));

        let named = GetParams::new(vault(), target("plan")).with_sections([
            "Risks, open",
            "Next steps",
            "Next steps",
        ]);
        let written = serde_json::to_string(&named).unwrap();
        assert_eq!(
            written,
            r#"{"vault":{"by":"name","name":"notes"},"target":"plan","columns":[],"sections":["Risks, open","Next steps","Next steps"],"collection":null,"limit":null,"after":null}"#
        );
        assert_eq!(serde_json::from_str::<GetParams>(&written).unwrap(), named);
        let several = GetParams::several(vault(), [target("a"), target("b")]).with_sections(["x"]);
        assert_eq!(
            serde_json::from_str::<GetParams>(&serde_json::to_string(&several).unwrap()).unwrap(),
            several
        );

        let request = |sections: serde_json::Value| {
            serde_json::from_value::<GetParams>(
                json!({"vault":vault(),"target":"a","columns":[],"sections":sections}),
            )
        };
        assert_eq!(request(json!([])).unwrap().sections, Vec::<String>::new());
        let error = request(json!(["a", ""])).unwrap_err().to_string();
        assert!(error.contains("empty section"), "{error}");
        assert!(request(json!(null)).is_err());
        // Past the bound is the host's typed refusal, so the list is read.
        assert_eq!(request(json!(vec!["a"; 21])).unwrap().sections.len(), 21);
        assert_eq!(norn_wire::MAX_SECTIONS, 20);

        let schema = serde_json::to_value(schemars::schema_for!(GetParams)).unwrap();
        let sections = &schema["properties"]["sections"];
        assert_eq!(sections["maxItems"], 20);
        assert_eq!(sections["items"]["minLength"], 1);
        assert!(
            !schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("sections"))
        );
    }

    #[test]
    fn a_record_carries_one_entry_for_each_section_named() {
        let document = || DocumentRow::new(path("a.md"));
        let entries = [
            SectionResult::section(
                "Q1",
                HeadingRow::new(2, "Q1", "q1", Span::new(1, 1, 0)),
                BodyText::new("x", 9).unwrap(),
            ),
            SectionResult::missing("Gone"),
            SectionResult::ambiguous("Day", 2),
        ];
        let single =
            serde_json::to_value(GetReport::record(document(), []).with_sections(entries.clone()))
                .unwrap();
        let listed =
            serde_json::to_value(GetResult::record(target("a"), document()).with_sections(entries))
                .unwrap();
        for written in [&single, &listed] {
            let sections = written["sections"].as_array().unwrap();
            assert_eq!(sections[0]["result"], "section");
            assert_eq!(sections[0]["section"], "Q1");
            assert_eq!(sections[0]["heading"]["state"], "known");
            assert_eq!(sections[0]["body"]["value"]["byte_length"], 9);
            assert_eq!(sections[1], json!({"result":"missing","section":"Gone"}));
            assert_eq!(
                sections[2],
                json!({"result":"ambiguous","section":"Day","total":2})
            );
        }
        assert_eq!(
            serde_json::from_value::<GetReport>(single.clone()).unwrap(),
            serde_json::from_value::<GetReport>(single).unwrap()
        );
        assert_eq!(
            serde_json::to_string(&GetReport::record(document(), [])).unwrap(),
            r#"{"shape":"record","document":{"path":"a.md"},"rule_sets":[]}"#
        );
        assert_eq!(
            serde_json::to_value(Unsatisfied::ambiguous_section("Day", 2)).unwrap(),
            json!({"part":"ambiguous_section","section":"Day","total":2})
        );
        assert_eq!(
            serde_json::to_value(Unsatisfied::ambiguous_section("Day", 2).of_target(target("a")))
                .unwrap(),
            json!({"part":"ambiguous_section","section":"Day","total":2,"target":"a"})
        );
    }

    /// **A part a single get reports keeps its bytes**; one of several
    /// targets says which target it was.
    #[test]
    fn a_missing_part_names_its_target_only_among_several() {
        assert_eq!(
            serde_json::to_value(Unsatisfied::missing_section("Q1")).unwrap(),
            json!({"part":"missing_section","section":"Q1"})
        );
        assert_eq!(
            serde_json::to_value(Unsatisfied::missing_section("Q1").of_target(target("a#Q1")))
                .unwrap(),
            json!({"part":"missing_section","section":"Q1","target":"a#Q1"})
        );
        assert_eq!(
            serde_json::to_value(Unsatisfied::missing_block("b")).unwrap(),
            json!({"part":"missing_block","id":"b"})
        );
        assert_eq!(
            serde_json::to_value(Unsatisfied::missing_block("b").of_target(target("a#^b")))
                .unwrap(),
            json!({"part":"missing_block","id":"b","target":"a#^b"})
        );
        assert_eq!(
            serde_json::to_value(Unsatisfied::missing_target(target("a"))).unwrap(),
            json!({"part":"missing_target","target":"a"})
        );
        assert_eq!(
            serde_json::to_value(Unsatisfied::ambiguous_target(target("a"))).unwrap(),
            json!({"part":"ambiguous_target","target":"a"})
        );
    }
}

/// Operations written in YAML: the same plan as the JSON spells, and a refusal
/// for what JSON cannot spell.
mod yaml_plans {
    use norn_wire::{PlanDocument, YamlPlanRefusal, read_yaml_plan};

    const JSON_HEAD: &str = r#""plan":"operations","vault":{"by":"name","name":"notes"}"#;
    const YAML_HEAD: &str = "plan: operations\nvault: {by: name, name: notes}\n";

    fn json_plan(operations: &str) -> PlanDocument {
        serde_json::from_str(&format!(r#"{{{JSON_HEAD},"operations":[{operations}]}}"#))
            .unwrap_or_else(|e| panic!("{operations}: {e}"))
    }

    fn yaml_plan(operations: &str) -> String {
        format!("{YAML_HEAD}operations:\n{operations}")
    }

    /// The JSON bytes of the plan `yaml` spells, which keep every map's order
    /// and every number's kind.
    fn read(yaml: &str) -> Result<String, YamlPlanRefusal> {
        read_yaml_plan(yaml.as_bytes())
            .map(|plan| serde_json::to_string(&PlanDocument::operations(plan)).unwrap())
    }

    fn set_value(value: &str) -> String {
        yaml_plan(&format!(
            "- kind: set_frontmatter\n  fields:\n    path: a.md\n    field: f\n    value: {value}\n"
        ))
    }

    fn json_set_value(value: &str) -> String {
        serde_json::to_string(&json_plan(&format!(
            r#"{{"kind":"set_frontmatter","fields":{{"path":"a.md","field":"f","value":{value}}}}}"#
        )))
        .unwrap()
    }

    #[test]
    fn a_value_written_in_yaml_is_the_value_json_spells() {
        for (yaml, json) in [
            ("null", "null"),
            ("~", "null"),
            ("Null", "null"),
            ("", "null"),
            ("true", "true"),
            ("FALSE", "false"),
            ("yes", r#""yes""#),
            ("no", r#""no""#),
            ("on", r#""on""#),
            ("off", r#""off""#),
            ("2026-12-25", r#""2026-12-25""#),
            ("2026-12-25T10:00:00Z", r#""2026-12-25T10:00:00Z""#),
            ("12:30", r#""12:30""#),
            ("007", r#""007""#),
            ("1_000", r#""1_000""#),
            ("nan", r#""nan""#),
            ("'null'", r#""null""#),
            (r#""true""#, r#""true""#),
            ("9223372036854775807", "9223372036854775807"),
            ("-9223372036854775808", "-9223372036854775808"),
            ("-0", "-0"),
            ("+5", "5"),
            ("0x1F", "31"),
            ("-0.0", "-0.0"),
            ("1.0", "1.0"),
            ("1e3", "1e3"),
            ("2.5e-7", "2.5e-7"),
            ("0.1000000000000000055511151231257827", "0.1"),
            ("18446744073709551616.0", "18446744073709551616.0"),
            ("1.5e300", "1.5e300"),
            ("'18446744073709551617'", r#""18446744073709551617""#),
            ("'1e400'", r#""1e400""#),
            (r#""1e400""#, r#""1e400""#),
            (
                "'999999999999999999999999999999999999999999'",
                r#""999999999999999999999999999999999999999999""#,
            ),
            ("[]", "[]"),
            ("{}", "{}"),
            ("[1, [2.0, three, null]]", r#"[1,[2.0,"three",null]]"#),
            (
                "{z: 1, a: {y: [], b: '2'}, m: null}",
                r#"{"z":1,"a":{"y":[],"b":"2"},"m":null}"#,
            ),
            (r#""a\tb\nc é \u0001""#, r#""a\tb\nc é \u0001""#),
            (
                "'[[Note]] # not a comment'",
                r##""[[Note]] # not a comment""##,
            ),
            ("plain # a comment", r#""plain""#),
            // A mark that starts no value is text.
            ("R&D * 2!", r#""R&D * 2!""#),
            ("'&a *b !c'", r#""&a *b !c""#),
            (r#""!a &b *c""#, r#""!a &b *c""#),
            ("a # &b *c !d", r#""a""#),
            ("a\n      &b *c\n      !d", r#""a &b *c !d""#),
            ("|\n      &a\n      *b\n      !!c", r#""&a\n*b\n!!c\n""#),
            (">\n      &a\n      !b *c", r#""&a !b *c\n""#),
            (r#"{a&b!: [c!, "*d"]}"#, r#"{"a&b!":["c!","*d"]}"#),
            // Escaped, a separator YAML would break a line at is kept.
            (
                r#""a \u0085 b \u2028 c \u2029 d""#,
                r#""a \u0085 b \u2028 c \u2029 d""#,
            ),
        ] {
            assert_eq!(read(&set_value(yaml)), Ok(json_set_value(json)), "`{yaml}`");
        }
    }

    #[test]
    fn a_yaml_plan_is_the_plan_json_spells() {
        let yaml = yaml_plan(concat!(
            "# A comment before an operation.\n",
            "- kind: create_document\n",
            "  id: first\n",
            "  footnote: >-\n",
            "    folded\n",
            "    words\n",
            "  fields:\n",
            "    path: a.md\n",
            "    content: |\n",
            "      # A heading\n",
            "\n",
            "      \tkept: [[literally]]\n",
            "- kind: str_replace\n",
            "  requires: [first]\n",
            "  fields: {path: b.md, old_str: 'yes', new_str: ''}\n",
            "- kind: set_frontmatter\n",
            "  fields:\n",
            "    where: [{op: eq, key: status, value: draft}]\n",
            "    field: status\n",
            "    value: done\n",
            "  conditions:\n",
            "  - {condition: expected_value, path: c.md, field: a, expect: {state: absent}}\n",
            "  - {condition: expected_value, path: c.md, field: b, expect: {state: present, value: null}}\n",
            "  - condition: match_set\n",
            "    match: {by: stem, stem: c}\n",
            "    expected: [c.md]\n",
        ));
        let json = json_plan(concat!(
            r##"{"kind":"create_document","id":"first","footnote":"folded words","##,
            r##""fields":{"path":"a.md","content":"# A heading\n\n\tkept: [[literally]]\n"}},"##,
            r#"{"kind":"str_replace","requires":["first"],"#,
            r#""fields":{"path":"b.md","old_str":"yes","new_str":""}},"#,
            r#"{"kind":"set_frontmatter","fields":{"where":[{"op":"eq","key":"status","value":"draft"}],"#,
            r#""field":"status","value":"done"},"conditions":["#,
            r#"{"condition":"expected_value","path":"c.md","field":"a","expect":{"state":"absent"}},"#,
            r#"{"condition":"expected_value","path":"c.md","field":"b","expect":{"state":"present","value":null}},"#,
            r#"{"condition":"match_set","match":{"by":"stem","stem":"c"},"expected":["c.md"]}]}"#,
        ));
        for written in [
            yaml.clone(),
            format!("\u{feff}---\n{yaml}...\n"),
            yaml.replace('\n', "\r\n"),
        ] {
            let plan = read_yaml_plan(written.as_bytes()).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(PlanDocument::operations(plan), json, "{written:?}");
        }
    }

    /// **Input that is already a JSON plan is read as JSON**, so what YAML
    /// spells otherwise or not at all is kept.
    #[test]
    fn a_json_plan_is_read_as_json() {
        let deep = format!("{}1{}", "[".repeat(50), "]".repeat(50));
        for value in [
            r#""plain""#,
            r#""\ud83d\ude00""#,
            "\"one\u{2028}  two \u{2029} three\u{85}four\"",
            "\"a\u{7f}b\"",
            r#"{"<<":{"a":1}}"#,
            &deep,
        ] {
            let written = format!(
                r#"{{{JSON_HEAD},"operations":[{{"kind":"set_frontmatter","fields":{{"path":"a.md","field":"f","value":{value}}}}}]}}"#
            );
            for written in [format!("\u{feff}{written}"), format!("\n{written}\n")] {
                assert_eq!(read(&written), Ok(json_set_value(value)), "{written:?}");
            }
        }
    }

    /// **An anchor, an alias or a tag is refused wherever it stands**, a
    /// standard tag and an anchor nothing uses included: an alias puts a value
    /// where the plan does not spell it, and the YAML library drops some tags.
    #[test]
    fn an_anchor_an_alias_or_a_tag_is_refused_anywhere() {
        let fine = yaml_plan("- {kind: delete_document, fields: {path: a.md}}\n");
        let mut written = vec![
            format!("%TAG !e! tag:example.com,2000:\n---\n{fine}"),
            // The alias names `two.md`, the latest node with a reused name.
            yaml_plan(concat!(
                "- kind: str_replace\n",
                "  fields: {path: a.md, old_str: &old a, new_str: &note one.md}\n",
                "- {kind: set_frontmatter, fields: {path: a.md, field: f, value: &note two.md}}\n",
                "- {kind: delete_document, fields: {path: *note}}\n",
                "- {kind: set_frontmatter, fields: {path: a.md, field: g, value: &next three.md}}\n",
            )),
            set_value("[&a {k: 1}, *a]"),
            set_value("{&a k: 1, *a : 2}"),
            set_value("&a [*a]"),
        ];
        for mark in [
            "&a",
            "!",
            "!x",
            "!!str",
            "!!binary",
            "!!python/tuple",
            "!<tag:example.com,2000:x>",
        ] {
            written.extend([
                format!("--- {mark}\n{fine}"),
                format!("{mark} {fine}"),
                yaml_plan(&format!(
                    "- {mark}\n  kind: delete_document\n  fields: {{path: a.md}}\n"
                )),
                yaml_plan(&format!(
                    "- kind: delete_document\n  {mark} fields: {{path: a.md}}\n"
                )),
                set_value(&format!("{mark} 5")),
                set_value(mark),
                set_value(&format!("{mark} |\n      text")),
                set_value(&format!("{mark}\n      'text'")),
                set_value(&format!("[1, {mark} 5]")),
                set_value(&format!("[{mark} [1]]")),
                set_value(&format!("{{k: {mark} {{a: 1}}}}")),
                set_value(&format!("{{{mark} k: 1}}")),
            ]);
        }
        for yaml in written {
            match read(&yaml) {
                Err(YamlPlanRefusal::Unreadable(reason)) => {
                    assert!(reason.contains("an anchor (`&name`)"), "{yaml}: {reason}");
                }
                other => panic!("{yaml}: {other:?}"),
            }
        }
        let refusal = read(&set_value("[1, !x 5]")).unwrap_err().to_string();
        assert!(refusal.contains("Line 8 holds"), "{refusal}");
    }

    /// **A raw separator YAML breaks a line at is refused anywhere**, since
    /// the text around one would change, and a comment would end at it.
    #[test]
    fn a_raw_line_separator_is_refused_anywhere() {
        for (separator, named) in [
            ('\u{85}', "U+0085"),
            ('\u{2028}', "U+2028"),
            ('\u{2029}', "U+2029"),
        ] {
            for value in [
                format!("one{separator}  two"),
                format!("'one{separator}two'"),
                format!("\"one{separator}two\""),
                format!("|\n      # One{separator}# Two"),
                format!("{{a{separator}b: 1}}"),
                format!("1 # was: x{separator}    path: b.md"),
            ] {
                let refusal = read(&set_value(&value)).expect_err(&value).to_string();
                assert!(refusal.contains(named), "{value:?}: {refusal}");
                assert!(refusal.contains("line "), "{value:?}: {refusal}");
            }
        }
    }

    #[test]
    fn input_that_is_not_one_plan_is_refused() {
        let fine = yaml_plan("- {kind: delete_document, fields: {path: a.md}}\n");
        assert!(read(&fine).is_ok());
        let bomb = (1..30).fold(
            "a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n".to_string(),
            |s, n| {
                let alias = format!("*a{}", n - 1);
                s + &format!("a{n}: &a{n} [{}]\n", [alias.as_str(); 10].join(", "))
            },
        );
        for (yaml, said) in [
            (String::new(), "no document"),
            ("# only a comment\n".to_string(), "no document"),
            ("- kind: delete_document\n".to_string(), "mapping"),
            (format!("{fine}---\n"), "more than one document"),
            (format!("{fine}---\n{fine}"), "more than one document"),
            (format!("{fine}footnote: [\n"), "did not find"),
            (
                format!("{YAML_HEAD}operations:\n\t- x\n"),
                "cannot start any token",
            ),
            (
                format!("{fine}footnote: a\nfootnote: b\n"),
                "`footnote` is written twice",
            ),
            (set_value("{a: 1, b: {c: 1, c: 2}}"), "`c` is written twice"),
            (set_value("[{a: 1, 'a': 2}]"), "`a` is written twice"),
            (set_value("{1: a}"), "a key that is text"),
            (set_value("{true: a}"), "a key that is text"),
            (set_value("{null: a}"), "a key that is text"),
            (set_value("{[a]: 1}"), "a key that is text"),
            (set_value("{<<: {a: 1}}"), "merge key"),
            (set_value(".nan"), "finite"),
            (set_value("[.inf]"), "finite"),
            (set_value("-.Inf"), "finite"),
            (set_value("1e400"), "past every number"),
            (set_value(&"9".repeat(400)), "past every number"),
            (set_value("*missing"), "unknown anchor"),
            (bomb, "an anchor"),
            (format!("{fine}extra: 1\n"), "unknown field `extra`"),
            (
                yaml_plan("- {kind: create_document, fields: {path: a.md, content: 123}}\n"),
                "operations[0]: invalid type: integer `123`, expected a string",
            ),
            (
                yaml_plan(concat!(
                    "- {kind: delete_document, fields: {path: a.md}}\n",
                    "- kind: str_replace\n  fields:\n    path: a.md\n    old_str: a\n    new_str:\n",
                )),
                "operations[1]: invalid type: null, expected a string",
            ),
            (
                yaml_plan("- {kind: set_frontmatter, fields: {path: a.md, field: f}}\n"),
                "operations[0]: a `set_frontmatter` operation's fields name `value`",
            ),
        ] {
            match read(&yaml) {
                Err(YamlPlanRefusal::Unreadable(reason)) => {
                    assert!(reason.contains(said), "{said}: {reason}");
                    // A position in the JSON the reader made is never shown.
                    if said.starts_with("operations[") {
                        assert!(reason.ends_with(said), "{reason}");
                    }
                }
                other => panic!("{said}: {other:?}"),
            }
        }
    }

    /// An integer that would lose a digit is refused at every size, as its
    /// JSON spelling is.
    #[test]
    fn a_yaml_integer_past_64_bits_is_refused() {
        for digits in [
            "9223372036854775808",
            "-9223372036854775809",
            "18446744073709551616",
            "340282366920938463463374607431768211456",
            "+340282366920938463463374607431768211456",
            "-170141183460469231731687303715884105729",
            "1000000000000000000000000000000000000000000000",
        ] {
            for value in [digits.to_string(), format!("{{k: [0, {digits}]}}")] {
                for yaml in [
                    set_value(&value),
                    set_value(&format!("[1.5e300, {value}, {value}]")),
                ] {
                    let refusal = read(&yaml).expect_err(&yaml).to_string();
                    assert!(refusal.contains("signed 64-bit"), "{yaml}: {refusal}");
                }
            }
        }
    }

    #[test]
    fn a_resolved_plan_is_not_read_as_yaml() {
        let resolved = serde_json::to_string(&crate::round_trip::a_bare_resolved_plan()).unwrap();
        for written in [
            resolved.clone(),
            serde_yaml::to_string(&crate::round_trip::a_bare_resolved_plan()).unwrap(),
            "plan: resolved\n".to_string(),
        ] {
            assert_eq!(
                read_yaml_plan(written.as_bytes()),
                Err(YamlPlanRefusal::Resolved),
                "{written}"
            );
        }
        // Its JSON bytes read back as they were written, each field value
        // keeping its kind, its digits and its map order.
        let valued = crate::round_trip::spliced(
            &resolved,
            r#""operations":["#,
            concat!(
                r#""operations":[{"kind":"set_frontmatter","fields":{"path":"a.md","field":"f","#,
                r#""value":{"z":[9223372036854775807,-9223372036854775808,-0.0,1.0,null],"#,
                r#""a":"18446744073709551617"}}},"#,
            ),
        );
        let read: PlanDocument = serde_json::from_str(&valued).unwrap();
        assert_eq!(serde_json::to_string(&read).unwrap(), valued);
    }

    /// A value written in YAML nests as deep as one written in JSON, and a
    /// deeper one is refused in the same words however deep it is.
    #[test]
    fn a_yaml_value_nests_to_a_fixed_depth() {
        let nested = |depth: usize| format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
        assert_eq!(
            read(&set_value(&nested(50))),
            Ok(json_set_value(&nested(50)))
        );
        for depth in [51, 96, 97, 125, 5_000] {
            let refusal = read(&set_value(&nested(depth))).expect_err("too deep");
            let refusal = refusal.to_string();
            assert!(
                refusal.contains("nests at most 50 lists and maps"),
                "{refusal}"
            );
        }
    }
}
