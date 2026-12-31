//! The SQLite substrate contract: open ceremony, damage typing, read-only
//! authorizer sealing, and temporary/disposable store lifecycle safety.

mod ceremony {
    use std::cell::Cell;
    use std::path::{Path, PathBuf};

    use norn_db::rusqlite::Connection;
    use norn_db::{Adoption, Client, DbError, OpenOutcome, RebuildReason, Schema, meta};
    use norn_testkit::scratch::Scratch as TestkitScratch;

    /// A database under a directory that lasts one test.
    ///
    /// The naming and the removal are [`norn_testkit::scratch::Scratch`]'s; what
    /// this adds is where the database sits inside the tree.
    struct Scratch {
        root: TestkitScratch,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            Scratch {
                root: TestkitScratch::new(&format!("norn-db-ceremony-{label}")),
            }
        }

        /// The database a case opens. Its parent does not exist until an open
        /// prepares it, which is the state a first open meets.
        fn database(&self) -> PathBuf {
            self.root.join("derived").join("trial.sqlite3")
        }
    }

    /// The pinned scalar the trial client writes inside the create transaction.
    const TRIAL_LABEL: &str = "trial_label";

    /// What the trial client answers when the mechanics call the database usable.
    #[derive(Clone, Copy, Eq, PartialEq)]
    enum Answer {
        Keep,
        Rebuild,
        Refuse,
    }

    /// A client of the ceremony: one table of its own, one pinned scalar, and an
    /// adoption answer a case sets.
    struct TrialClient {
        label: &'static str,
        answer: Answer,
        /// How many times the ceremony asked this client to adopt a database.
        adoptions: Cell<usize>,
    }

    impl TrialClient {
        fn new(answer: Answer) -> Self {
            TrialClient {
                label: "first",
                answer,
                adoptions: Cell::new(0),
            }
        }
    }

    /// What the trial client refuses with, and the substrate refusal it carries.
    #[derive(Debug)]
    enum TrialError {
        Db(DbError),
        Refused,
    }

    impl From<DbError> for TrialError {
        fn from(error: DbError) -> Self {
            TrialError::Db(error)
        }
    }

    impl Client for TrialClient {
        type Error = TrialError;

        fn record(&self, transaction: &Connection) -> Result<(), TrialError> {
            meta::put_meta(transaction, TRIAL_LABEL, self.label)?;
            Ok(())
        }

        fn adopt(&self, _connection: &Connection, _path: &Path) -> Result<Adoption, TrialError> {
            self.adoptions.set(self.adoptions.get() + 1);
            match self.answer {
                Answer::Keep => Ok(Adoption::Keep),
                Answer::Rebuild => Ok(Adoption::Rebuild {
                    detail: "the trial client wants a fresh database".to_string(),
                }),
                Answer::Refuse => Err(TrialError::Refused),
            }
        }
    }

    /// The trial schema: the `meta` table every database carries, and one table of
    /// the client's own.
    fn schema() -> Schema {
        schema_at(1, "CREATE TABLE notes (path TEXT PRIMARY KEY)")
    }

    /// The trial schema at another version, or over another statement list. The
    /// ceremony takes the DDL fingerprint over the list, so an edited statement is
    /// the only way to move it.
    fn schema_at(version: i64, notes: &str) -> Schema {
        let mut statements = meta::statements();
        statements.push(notes.to_string());
        Schema {
            operations: norn_db::schema_operations!("trial schema"),
            version,
            statements,
        }
    }

    /// The fingerprint a `schema` records, taken the way the ceremony takes it.
    fn fingerprint_of(schema: &Schema) -> String {
        norn_db::digest(schema.statements.iter().map(String::as_str))
    }

    /// Open the trial schema at `path`, answering `answer` where the mechanics ask
    /// the client to adopt.
    fn open(path: &Path, answer: Answer) -> Result<(Connection, OpenOutcome), TrialError> {
        norn_db::open(path, &schema(), &TrialClient::new(answer))
    }

    fn label(connection: &Connection) -> Option<String> {
        meta::get_meta(connection, TRIAL_LABEL).expect("reading the client's own key")
    }

    fn epoch(connection: &Connection) -> String {
        meta::get_meta::<String>(connection, meta::STORE_EPOCH)
            .expect("reading the epoch")
            .expect("a created database mints an epoch")
    }

    /// A path with nothing at it is created: the statement list runs, the
    /// mechanics keys and the client's own key are recorded, and an epoch is
    /// minted. The parent directory is prepared on the way.
    #[test]
    fn a_fresh_path_is_created_with_the_client_s_own_keys() {
        let scratch = Scratch::new("fresh");
        let (connection, outcome) = open(&scratch.database(), Answer::Keep).expect("a first open");

        assert_eq!(outcome, OpenOutcome::Created);
        assert_eq!(label(&connection).as_deref(), Some("first"));
        assert!(!epoch(&connection).is_empty());
        assert_eq!(
            meta::get_meta::<i64>(&connection, meta::STORE_SCHEMA_VERSION).expect("the version"),
            Some(1)
        );
        assert_eq!(
            meta::get_meta::<String>(&connection, meta::DDL_FINGERPRINT).expect("the fingerprint"),
            Some(fingerprint_of(&schema())),
            "a create recorded a fingerprint the statements it ran do not produce"
        );
        // Deleting a pinned scalar removes it, and deleting an absent key is a no-op.
        meta::delete_meta(&connection, TRIAL_LABEL).expect("deleting a key that is set");
        assert_eq!(label(&connection), None);
        meta::delete_meta(&connection, TRIAL_LABEL).expect("deleting a key that is absent");
    }

    /// A database this build wrote, whose client keeps it, is adopted as it
    /// stands — same epoch, same rows.
    #[test]
    fn a_database_the_client_keeps_is_reused() {
        let scratch = Scratch::new("reuse");
        let database = scratch.database();
        let (connection, _) = open(&database, Answer::Keep).expect("a first open");
        let minted = epoch(&connection);
        connection
            .execute("INSERT INTO notes (path) VALUES ('a.md')", [])
            .expect("a row of the client's own");
        drop(connection);

        let (connection, outcome) = open(&database, Answer::Keep).expect("a second open");
        assert_eq!(outcome, OpenOutcome::Reused);
        assert_eq!(epoch(&connection), minted);
        let rows: i64 = connection
            .query_row("SELECT count(*) FROM notes", [], |row| row.get(0))
            .expect("counting the rows");
        assert_eq!(rows, 1, "the reuse discarded rows it was handed");
    }

    /// The client's verdict over its own keys is the one the mechanics cannot
    /// take: a client that asks for a rebuild gets one, and the reason carries the
    /// detail it named.
    #[test]
    fn a_rebuild_the_client_asks_for_carries_the_client_s_detail() {
        let scratch = Scratch::new("client-rebuild");
        let database = scratch.database();
        let (connection, _) = open(&database, Answer::Keep).expect("a first open");
        let minted = epoch(&connection);
        connection
            .execute("INSERT INTO notes (path) VALUES ('a.md')", [])
            .expect("a row of the client's own");
        drop(connection);

        let (connection, outcome) = open(&database, Answer::Rebuild).expect("a second open");
        match &outcome {
            OpenOutcome::RebuiltFromZero(reason @ RebuildReason::Client { detail }) => {
                assert_eq!(detail, "the trial client wants a fresh database");
                assert_eq!(
                    reason.to_string(),
                    *detail,
                    "the reason displays its detail"
                );
            }
            other => panic!("the open ended as {other:?} rather than rebuilding"),
        }
        assert_ne!(epoch(&connection), minted, "a rebuild mints a new epoch");
        let rows: i64 = connection
            .query_row("SELECT count(*) FROM notes", [], |row| row.get(0))
            .expect("counting the rows");
        assert_eq!(rows, 0, "the rebuilt database holds what it was handed");
    }

    /// A client that refuses the database it is offered is reported, and nothing
    /// is discarded: a refusal is not a verdict that the stored state is wrong.
    #[test]
    fn a_client_that_refuses_the_database_is_reported() {
        let scratch = Scratch::new("client-refusal");
        let database = scratch.database();
        let (connection, _) = open(&database, Answer::Keep).expect("a first open");
        let minted = epoch(&connection);
        drop(connection);

        let error = open(&database, Answer::Refuse).expect_err("a client that refuses");
        assert!(matches!(error, TrialError::Refused), "{error:?}");

        let (connection, outcome) =
            open(&database, Answer::Keep).expect("the database is still there");
        assert_eq!(outcome, OpenOutcome::Reused);
        assert_eq!(
            epoch(&connection),
            minted,
            "the refusal discarded a database"
        );
    }

    /// The client is asked only where the mechanics reach a usable database: a
    /// create has no recorded keys to judge.
    #[test]
    fn the_client_is_asked_to_adopt_only_what_the_mechanics_call_usable() {
        let scratch = Scratch::new("asked-once");
        let database = scratch.database();
        let client = TrialClient::new(Answer::Keep);

        let (connection, _) = norn_db::open(&database, &schema(), &client).expect("a first open");
        assert_eq!(
            client.adoptions.get(),
            0,
            "a create asked the client to adopt"
        );
        drop(connection);

        norn_db::open(&database, &schema(), &client).expect("a second open");
        assert_eq!(client.adoptions.get(), 1);
    }

    /// A file that is not a database at all is removed and created from zero.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging a foreign file out of band.
    fn a_file_that_is_not_a_database_is_rebuilt_from_zero() {
        let scratch = Scratch::new("foreign");
        let database = scratch.database();
        norn_db::prepare_parent(&database).expect("the parent directory");
        std::fs::write(&database, b"not a database at all").expect("a foreign file");

        let (connection, outcome) =
            open(&database, Answer::Keep).expect("an open over a foreign file");
        match &outcome {
            OpenOutcome::RebuiltFromZero(RebuildReason::Damaged { detail }) => {
                assert!(!detail.is_empty(), "the damage was not named");
            }
            other => panic!("the open ended as {other:?} rather than rebuilding"),
        }
        assert_eq!(label(&connection).as_deref(), Some("first"));
    }

    /// A database holding tables and no `meta` table carries nothing to ask, which
    /// is damage rather than a disagreement.
    #[test]
    fn a_database_with_no_meta_table_is_rebuilt_from_zero() {
        let scratch = Scratch::new("no-meta");
        let database = scratch.database();
        norn_db::prepare_parent(&database).expect("the parent directory");
        match norn_db::connect(&database).expect("connecting") {
            norn_db::Attempt::Connected(connection) => connection
                .execute_batch("CREATE TABLE notes (path TEXT PRIMARY KEY)")
                .expect("a table this build did not write"),
            norn_db::Attempt::Unreadable { detail } => panic!("the file is unreadable: {detail}"),
        }

        let (_, outcome) = open(&database, Answer::Keep).expect("an open over a foreign schema");
        match &outcome {
            OpenOutcome::RebuiltFromZero(RebuildReason::Damaged { detail }) => {
                assert!(detail.contains("`meta` table"), "{detail}");
            }
            other => panic!("the open ended as {other:?} rather than rebuilding"),
        }
    }

    /// A statement list that moved is a shape this build does not write, and the
    /// reason names both fingerprints.
    #[test]
    fn a_moved_fingerprint_is_rebuilt_from_zero() {
        let scratch = Scratch::new("fingerprint");
        let database = scratch.database();
        let first = fingerprint_of(&schema());
        drop(open(&database, Answer::Keep).expect("a first open"));

        let moved = schema_at(1, "CREATE TABLE notes (path TEXT PRIMARY KEY, body TEXT)");
        let (_, outcome) = norn_db::open(&database, &moved, &TrialClient::new(Answer::Keep))
            .expect("an open under an edited statement list");
        match &outcome {
            OpenOutcome::RebuiltFromZero(RebuildReason::DdlFingerprint { expected, found }) => {
                assert_eq!(*expected, fingerprint_of(&moved));
                assert_eq!(found.as_deref(), Some(first.as_str()));
            }
            other => panic!("the open ended as {other:?} rather than rebuilding"),
        }
    }

    /// A pinned version that is not this build's is the typed reason it is, and
    /// the mechanics never ask the client about it.
    #[test]
    fn a_moved_version_is_rebuilt_from_zero() {
        let scratch = Scratch::new("version");
        let database = scratch.database();
        drop(open(&database, Answer::Keep).expect("a first open"));

        let moved = schema_at(7, "CREATE TABLE notes (path TEXT PRIMARY KEY)");
        let client = TrialClient::new(Answer::Keep);
        let (_, outcome) =
            norn_db::open(&database, &moved, &client).expect("an open under a moved version");
        match &outcome {
            OpenOutcome::RebuiltFromZero(RebuildReason::StoreSchemaVersion { expected, found }) => {
                assert_eq!(*expected, 7);
                assert_eq!(*found, Some(1));
            }
            other => panic!("the open ended as {other:?} rather than rebuilding"),
        }
        assert_eq!(client.adoptions.get(), 0);
    }

    /// The rebuild entry point, reached deliberately rather than through a
    /// verdict: the file goes, and what comes back is what a create produces.
    #[test]
    fn a_deliberate_rebuild_starts_the_database_over() {
        let scratch = Scratch::new("deliberate");
        let database = scratch.database();
        let (connection, _) = open(&database, Answer::Keep).expect("a first open");
        let minted = epoch(&connection);
        connection
            .execute("INSERT INTO notes (path) VALUES ('a.md')", [])
            .expect("a row of the client's own");
        drop(connection);

        let connection = norn_db::rebuild(&database, &schema(), &TrialClient::new(Answer::Keep))
            .expect("a deliberate rebuild");
        assert_ne!(epoch(&connection), minted, "a rebuild mints a new epoch");
        let rows: i64 = connection
            .query_row("SELECT count(*) FROM notes", [], |row| row.get(0))
            .expect("counting the rows");
        assert_eq!(rows, 0);
    }

    /// A hostile environment is refused rather than resolved, and the refusal
    /// crosses into the client's own error: a name SQLite reads as something other
    /// than a file is nothing to rebuild.
    #[test]
    fn an_environment_that_holds_no_database_is_refused_through_the_client_s_error() {
        let error =
            open(Path::new(":memory:"), Answer::Keep).expect_err("a name that is not a file");
        let TrialError::Db(DbError::Lifecycle { operation, .. }) = &error else {
            panic!("the name was refused as {error:?} rather than as a lifecycle refusal");
        };
        assert!(operation.contains("opening"), "{operation}");
    }

    /// A read-only handle answers from the database the writer wrote, and refuses
    /// every write. **The open flag is the refusal**: SQLite reports the database
    /// read-only on this connection, which is a property of the open that no
    /// statement run on it can withdraw.
    #[test]
    fn a_read_only_connection_answers_reads_and_refuses_writes() {
        let scratch = Scratch::new("read-only");
        let database = scratch.database();
        let (writer, _) = open(&database, Answer::Keep).expect("a first open");
        meta::put_meta(&writer, meta::WRITE_GENERATION, 7_i64).expect("a writer writes");

        let reader = norn_db::connect_read_only(&database).expect("a read-only handle");
        assert!(
            reader
                .is_readonly(norn_db::rusqlite::MAIN_DB)
                .expect("SQLite reports the mode the database is open in"),
            "the read-only open left the database writable"
        );
        assert_eq!(
            meta::get_meta::<i64>(&reader, meta::WRITE_GENERATION).expect("a pinned scalar"),
            Some(7),
            "the read-only handle answers from another database"
        );
        let refused = meta::put_meta(&reader, meta::WRITE_GENERATION, 8_i64)
            .expect_err("a read-only handle refuses a write");
        assert!(
            matches!(refused, DbError::Sql { .. }),
            "a refused write is reported as the statement it was: {refused:?}"
        );
        assert_eq!(
            meta::get_meta::<i64>(&writer, meta::WRITE_GENERATION).expect("a pinned scalar"),
            Some(7),
            "the refused write reached the database"
        );
    }

    /// A read-only open creates nothing. Without it a reader over a path whose
    /// database is gone would answer every read with no rows instead of saying the
    /// file is not there.
    #[test]
    fn a_read_only_open_of_a_path_with_no_database_refuses() {
        let scratch = Scratch::new("read-only-absent");
        let error = norn_db::connect_read_only(&scratch.database())
            .expect_err("a read-only open of a path with no database refuses");
        assert!(
            matches!(error, DbError::Lifecycle { .. }),
            "an absent database is reported as the open it refused: {error:?}"
        );
        assert!(
            norn_db::connect_read_only(&scratch.database()).is_err(),
            "the refused open left a database behind for the next one to adopt"
        );
    }

    /// **A read-only open reports what it ran against the database**, so a caller
    /// that holds a lock across the open can account for what that lock paid for.
    ///
    /// Three opens, three counts, because a count that stood at the same number
    /// for all of them would attest nothing: an open that adopted ran the
    /// journal-mode read and the store-epoch read; an open refused on the journal
    /// mode ran the journal-mode read alone and never reached the epoch; and an
    /// open of a path with no database reached neither.
    #[test]
    fn a_read_only_open_reports_the_statements_it_ran_against_the_database() {
        let scratch = Scratch::new("read-only-statements");
        let database = scratch.database();
        let (writer, _) = open(&database, Answer::Keep).expect("a first open");
        meta::put_meta(&writer, meta::WRITE_GENERATION, 1_i64).expect("a writer writes");

        let adopted = norn_db::open_read_only(&database);
        adopted
            .adopted
            .expect("a read-only open of a live database binds to its file");
        assert_eq!(
            adopted.statements, 2,
            "an open that adopted ran something other than the journal-mode read and the epoch read"
        );

        let absent = Scratch::new("read-only-statements-absent");
        let nothing = norn_db::open_read_only(&absent.database());
        assert!(
            nothing.adopted.is_err(),
            "a read-only open of a path with no database adopted one"
        );
        assert_eq!(
            nothing.statements, 0,
            "an open that never opened a connection ran statements against a database"
        );

        writer
            .pragma_update(None, "journal_mode", "delete")
            .expect("a writer sets its own journal mode");
        drop(writer);
        let refused = norn_db::open_read_only(&database);
        assert!(
            refused.adopted.is_err(),
            "a read-only open adopted a database that is not in write-ahead logging"
        );
        assert_eq!(
            refused.statements, 1,
            "an open refused on the journal mode reported a count other than the read that refused it"
        );
    }

    /// The snapshot spelling holds one transaction open past the call that opened
    /// it, and refuses a second over the same handle: a handle in a snapshot is a
    /// handle nothing else begins a transaction on.
    #[test]
    fn a_snapshot_is_one_transaction_and_ends_where_it_is_closed() {
        let scratch = Scratch::new("snapshot");
        let database = scratch.database();
        let (writer, _) = open(&database, Answer::Keep).expect("a first open");
        meta::put_meta(&writer, meta::WRITE_GENERATION, 1_i64).expect("a writer writes");

        let mut reader = norn_db::Database::adopt(
            norn_db::connect_read_only(&database).expect("a read-only handle"),
            &database,
        )
        .expect("a read-only handle binds to its file");
        reader.open_snapshot().expect("a snapshot opens");
        // The statement that makes the snapshot real, and the reading it takes.
        assert_eq!(
            meta::get_meta::<i64>(reader.connection(), meta::WRITE_GENERATION).expect("a reading"),
            Some(1)
        );
        let refused = reader
            .open_snapshot()
            .expect_err("a second snapshot over one handle refuses");
        assert!(matches!(refused, DbError::Lifecycle { .. }), "{refused:?}");

        // The writer moves on, and the snapshot still answers at the reading it
        // was established at.
        meta::put_meta(&writer, meta::WRITE_GENERATION, 2_i64).expect("a writer writes");
        assert_eq!(
            meta::get_meta::<i64>(reader.connection(), meta::WRITE_GENERATION).expect("a reading"),
            Some(1),
            "the snapshot read a write that landed after it was established"
        );

        reader.close_snapshot().expect("a snapshot ends");
        reader
            .close_snapshot()
            .expect("ending an ended snapshot is no act");
        assert_eq!(
            meta::get_meta::<i64>(reader.connection(), meta::WRITE_GENERATION).expect("a reading"),
            Some(2),
            "the handle is still inside the snapshot it closed"
        );
    }

    /// **A snapshot is ended by the handle that opened it and by nothing else.**
    /// A request is answered from one snapshot, and transaction control composed
    /// over the snapshot's connection is what would break that: a `ROLLBACK` or a
    /// `COMMIT` run there ends the snapshot and leaves every later statement
    /// reading whatever is committed by then, while the reading the request
    /// carries still names the generation its snapshot was established at. The
    /// authorizer denies both, and admits the handle's own `BEGIN` and `ROLLBACK`
    /// for the length of the one statement each runs.
    #[test]
    fn a_snapshot_refuses_the_transaction_control_that_would_end_it() {
        let scratch = Scratch::new("snapshot-control");
        let database = scratch.database();
        let (writer, _) = open(&database, Answer::Keep).expect("a first open");
        meta::put_meta(&writer, meta::WRITE_GENERATION, 1_i64).expect("a writer writes");

        let mut reader = norn_db::Database::adopt(
            norn_db::connect_read_only(&database).expect("a read-only handle"),
            &database,
        )
        .expect("a read-only handle binds to its file");
        reader.open_snapshot().expect("a snapshot opens");
        assert_eq!(
            meta::get_meta::<i64>(reader.connection(), meta::WRITE_GENERATION).expect("a reading"),
            Some(1),
            "the statement that establishes the snapshot read another database"
        );

        // The writer moves on, so a snapshot that ended here would start reading
        // the new generation and say nothing about it.
        meta::put_meta(&writer, meta::WRITE_GENERATION, 2_i64).expect("a writer writes");
        for control in ["ROLLBACK", "COMMIT", "BEGIN"] {
            let refused = reader
                .connection()
                .execute_batch(control)
                .expect_err("a statement composed over the snapshot controlled its transaction");
            assert!(
                refused.to_string().contains("not authorized"),
                "`{control}` was refused as something other than an authorization: {refused}"
            );
        }
        assert_eq!(
            meta::get_meta::<i64>(reader.connection(), meta::WRITE_GENERATION).expect("a reading"),
            Some(1),
            "the snapshot ended under the refused transaction control"
        );

        // The handle's own control still runs: the snapshot ends where it is
        // closed, and the connection reads the writer's new generation after it.
        reader.close_snapshot().expect("a snapshot ends");
        assert_eq!(
            meta::get_meta::<i64>(reader.connection(), meta::WRITE_GENERATION).expect("a reading"),
            Some(2),
            "the handle is still inside the snapshot it closed"
        );
        reader.open_snapshot().expect("a second snapshot opens");
        reader.close_snapshot().expect("a second snapshot ends");
    }

    /// **A read-only connection cannot disarm itself.** The open flag is what
    /// refuses a write, and the authorizer is what keeps the connection from
    /// reaching around it: the pragma that would relax `query_only`, the attach
    /// that would reach a writable database, the temporary table that would be
    /// writable inside the connection, and the table-valued pragma form that
    /// spells a pragma as a table are each refused at statement preparation.
    ///
    /// One pragma stands apart and is asserted here too: `data_version` is read
    /// with no value, sets nothing, and is what FTS5 runs on the connection for
    /// itself, so it passes while every setting pragma beside it refuses.
    #[test]
    fn a_read_only_connection_refuses_to_relax_its_own_settings() {
        let scratch = Scratch::new("read-only-sealed");
        let database = scratch.database();
        let (writer, _) = open(&database, Answer::Keep).expect("a first open");
        meta::put_meta(&writer, meta::WRITE_GENERATION, 3_i64).expect("a writer writes");

        let elsewhere = scratch.root.join("derived").join("elsewhere.sqlite3");
        let (second, _) = open(&elsewhere, Answer::Keep).expect("a second database");
        drop(second);

        let reader = norn_db::connect_read_only(&database).expect("a read-only handle");
        for statement in [
            "PRAGMA query_only = 0",
            "PRAGMA foreign_keys = OFF",
            "CREATE TEMP TABLE probe (value INTEGER)",
            "SELECT name FROM pragma_table_info('meta')",
        ] {
            assert!(
                reader.execute_batch(statement).is_err(),
                "a read-only connection ran `{statement}`"
            );
        }

        // The one pragma the connection answers, and it reports rather than sets.
        reader
            .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .expect("a read-only connection refused the pragma its full-text reads run");
        reader
            .execute_batch(&format!(
                "ATTACH DATABASE '{}' AS writable",
                elsewhere.display()
            ))
            .expect_err("a read-only connection attached a writable database");

        // The refusals above are refusals of those statements alone: the
        // connection still reads.
        assert_eq!(
            meta::get_meta::<i64>(&reader, meta::WRITE_GENERATION).expect("a pinned scalar"),
            Some(3),
            "a sealed connection stopped answering reads"
        );
    }

    /// **A plan carries every column its statement reads, and taking it leaves the
    /// connection as it was.** The reads are SQLite's own report at preparation,
    /// so they name what the statement reads wherever in it the read is — a
    /// subquery's included. On a sealed connection the seal judges the statement
    /// while its plan is taken, so a statement the seal refuses has no plan, and
    /// afterwards the seal and the handle's own transaction control stand as they
    /// were; a writable connection writes afterwards as it did before.
    #[test]
    fn an_emitted_plan_carries_the_columns_its_statement_reads() {
        let scratch = Scratch::new("emitted-reads");
        let database = scratch.database();
        let (writer, _) = open(&database, Answer::Keep).expect("a first open");
        meta::put_meta(&writer, meta::WRITE_GENERATION, 1_i64).expect("a writer writes");
        let read = |table: &str, column: &str| norn_db::ColumnRead {
            table: table.to_string(),
            column: column.to_string(),
        };

        let mut reader = norn_db::Database::adopt(
            norn_db::connect_read_only(&database).expect("a read-only handle"),
            &database,
        )
        .expect("a read-only handle binds to its file");
        let plan = reader
            .emitted_plan(meta::META_READ_SQL, [meta::WRITE_GENERATION])
            .expect("the plan of a pinned-scalar read");
        assert_eq!(
            plan.reads,
            [read("meta", "key"), read("meta", "value")]
                .into_iter()
                .collect(),
            "{plan:?}"
        );
        let nested = reader
            .emitted_plan(
                "SELECT 1 WHERE EXISTS (SELECT 1 FROM meta AS m WHERE length(m.value) >= 0)",
                [],
            )
            .expect("the plan of a probe");
        assert_eq!(
            nested.reads,
            [read("meta", "value")].into_iter().collect(),
            "a read inside a subquery went unreported: {nested:?}"
        );
        reader
            .emitted_plan("CREATE TEMP TABLE probe (value INTEGER)", [])
            .expect_err("a statement the seal refuses was explained");

        for statement in ["PRAGMA query_only = 0", "ROLLBACK"] {
            assert!(
                reader.connection().execute_batch(statement).is_err(),
                "taking a plan unsealed the connection: it ran `{statement}`"
            );
        }
        reader
            .open_snapshot()
            .expect("taking a plan disarmed the handle's own transaction control");
        reader.close_snapshot().expect("a snapshot ends");

        let writing =
            norn_db::Database::adopt(writer, &database).expect("a writer binds to its file");
        let plan = writing
            .emitted_plan(meta::META_READ_SQL, [meta::WRITE_GENERATION])
            .expect("the plan of a pinned-scalar read on a writer");
        assert_eq!(
            plan.reads,
            [read("meta", "key"), read("meta", "value")]
                .into_iter()
                .collect()
        );
        meta::put_meta(writing.connection(), meta::WRITE_GENERATION, 2_i64)
            .expect("taking a plan left the writer unable to write");
    }

    /// A database that is not in write-ahead logging is refused as an environment
    /// fact rather than as damage. The journal mode says how the file is being
    /// used, not what its pages hold, and discarding a sound database over it
    /// would destroy work to fix nothing.
    #[test]
    fn a_read_only_open_of_a_database_that_is_not_in_wal_refuses_without_authorizing_a_rebuild() {
        let scratch = Scratch::new("read-only-journal");
        let database = scratch.database();
        let (writer, _) = open(&database, Answer::Keep).expect("a first open");
        writer
            .pragma_update(None, "journal_mode", "delete")
            .expect("a writer sets its own journal mode");
        drop(writer);

        let error = norn_db::connect_read_only(&database)
            .expect_err("a read-only handle opened a database that is not in write-ahead logging");
        let DbError::Lifecycle { message, .. } = &error else {
            panic!("the journal mode was typed as something a rebuild answers: {error:?}");
        };
        assert!(
            message.contains("write-ahead logging"),
            "the refusal names something other than the journal mode: {message}"
        );
    }

    #[test]
    fn an_unfinished_build_is_adopted_before_digest_but_keep_still_checks_damage() {
        struct Building(TrialClient);
        impl Client for Building {
            type Error = TrialError;
            fn record(&self, connection: &Connection) -> Result<(), TrialError> {
                self.0.record(connection)?;
                meta::put_meta(connection, "building", 1_i64)?;
                Ok(())
            }
            fn adopt(&self, connection: &Connection, path: &Path) -> Result<Adoption, TrialError> {
                self.0.adopt(connection, path)
            }
            fn unfinished_build_key(&self) -> Option<&'static str> {
                Some("building")
            }
        }
        for answer in [Answer::Keep, Answer::Rebuild, Answer::Refuse] {
            let scratch = Scratch::new("unfinished-before-digest");
            let client = Building(TrialClient::new(answer));
            let (connection, _) = norn_db::open(&scratch.database(), &schema(), &client).unwrap();
            connection.execute_batch("DROP TABLE notes").unwrap();
            drop(connection);
            let result = norn_db::open(&scratch.database(), &schema(), &client);
            assert_eq!(client.0.adoptions.get(), 1);
            match answer {
                Answer::Refuse => assert!(matches!(result, Err(TrialError::Refused))),
                Answer::Rebuild => assert!(matches!(
                    result.unwrap().1,
                    OpenOutcome::RebuiltFromZero(RebuildReason::Client { .. })
                )),
                Answer::Keep => assert!(matches!(
                    result.unwrap().1,
                    OpenOutcome::RebuiltFromZero(RebuildReason::Damaged { .. })
                )),
            }
        }
    }

    /// The bytes at the database's name and at each file SQLite keeps beside
    /// it, `None` where nothing stands.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: observing the files a check must leave alone.
    fn files_at(database: &Path) -> Vec<Option<Vec<u8>>> {
        ["", "-wal", "-shm", "-journal"]
            .iter()
            .map(|suffix| {
                let mut name = database.as_os_str().to_os_string();
                name.push(suffix);
                std::fs::read(PathBuf::from(name)).ok()
            })
            .collect()
    }

    /// The at-rest inspection reaches the verdict an open would, and changes
    /// nothing: a database the client keeps is `Kept`, one at another version
    /// or one the client would rebuild is `Rebuilt` with the open's reason, an
    /// absent name is `Absent` and stays absent, and no write-ahead log or
    /// shared-memory file appears beside a database at rest.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: whether the inspection made a file.
    fn an_at_rest_inspection_judges_as_an_open_would_and_writes_nothing() {
        let scratch = Scratch::new("at-rest");
        let database = scratch.database();
        let absent =
            norn_db::inspect_at_rest(&database, &schema(), &TrialClient::new(Answer::Keep));
        assert_eq!(
            absent.expect("an absent name inspects"),
            norn_db::AtRest::Absent
        );
        assert!(!database.exists(), "an inspection created the database");

        let (connection, _) = open(&database, Answer::Keep).expect("a first open");
        drop(connection);
        let before = files_at(&database);
        assert!(before[0].is_some() && before[1].is_none() && before[2].is_none());

        let keep = TrialClient::new(Answer::Keep);
        assert_eq!(
            norn_db::inspect_at_rest(&database, &schema(), &keep).expect("a kept database"),
            norn_db::AtRest::Kept
        );
        assert_eq!(
            keep.adoptions.get(),
            1,
            "the client's verdict was not asked"
        );
        assert_eq!(
            norn_db::inspect_at_rest(&database, &schema(), &TrialClient::new(Answer::Rebuild))
                .expect("a client rebuild"),
            norn_db::AtRest::Rebuilt(RebuildReason::Client {
                detail: "the trial client wants a fresh database".to_string()
            })
        );
        // A later build's schema version is discarded by an open, so it is a
        // rebuild here too, naming what the file records.
        assert_eq!(
            norn_db::inspect_at_rest(
                &database,
                &schema_at(2, "CREATE TABLE notes (path TEXT PRIMARY KEY)"),
                &TrialClient::new(Answer::Keep)
            )
            .expect("another version"),
            norn_db::AtRest::Rebuilt(RebuildReason::StoreSchemaVersion {
                expected: 2,
                found: Some(1)
            })
        );
        assert_eq!(
            files_at(&database),
            before,
            "an inspection changed the files"
        );
    }

    #[allow(clippy::disallowed_methods)] // Harness scaffolding: copy selected files while the writer holds them.
    fn copy_files(source: &Path, database: &Path, suffixes: &[&str]) {
        std::fs::create_dir_all(database.parent().unwrap()).unwrap();
        for suffix in suffixes {
            let mut from = source.as_os_str().to_os_string();
            from.push(suffix);
            let mut to = database.as_os_str().to_os_string();
            to.push(suffix);
            std::fs::copy(PathBuf::from(from), PathBuf::from(to)).expect("a live writer's file");
        }
    }

    /// The files a crashed writer leaves (a write-ahead log and a
    /// shared-memory file no connection holds) are read where they stand:
    /// the inspection judges the database and leaves every byte, the
    /// shared-memory file's included, as it found them.
    #[test]
    fn an_at_rest_inspection_leaves_a_crashed_writers_files_unchanged() {
        let live = Scratch::new("at-rest-live");
        let crashed = Scratch::new("at-rest-crashed");
        let source = live.database();
        let database = crashed.database();
        let (connection, _) = open(&source, Answer::Keep).expect("a first open");
        copy_files(&source, &database, &["", "-wal", "-shm"]);
        drop(connection);
        let before = files_at(&database);
        assert!(
            before[1].is_some() && before[2].is_some(),
            "the copy is not a crash remnant"
        );
        assert_eq!(
            norn_db::inspect_at_rest(&database, &schema(), &TrialClient::new(Answer::Keep))
                .expect("a crash remnant inspects"),
            norn_db::AtRest::Kept
        );
        assert_eq!(
            files_at(&database),
            before,
            "an inspection rewrote a crashed writer's files"
        );
    }

    #[test]
    fn an_at_rest_inspection_accepts_an_empty_log_with_or_without_shared_memory() {
        let live = Scratch::new("at-rest-empty-log");
        let source = live.database();
        let (connection, _) = open(&source, Answer::Keep).unwrap();
        connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        let inspect = |path: &Path| {
            norn_db::inspect_at_rest(path, &schema(), &TrialClient::new(Answer::Keep)).unwrap()
        };
        assert_eq!(inspect(&source), norn_db::AtRest::Kept);
        for suffixes in [&["", "-wal", "-shm"][..], &["", "-wal"]] {
            let copy = Scratch::new("at-rest-empty-copy");
            let database = copy.database();
            copy_files(&source, &database, suffixes);
            let before = files_at(&database);
            assert_eq!(before[1].as_deref(), Some(&[][..]));
            assert_eq!(inspect(&database), norn_db::AtRest::Kept);
            assert_eq!(files_at(&database), before);
        }
    }

    /// An inspection must not let SQLite create a missing write-ahead log,
    /// even when the main file holds the entire schema.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: check for an unexpected log.
    fn an_at_rest_inspection_refuses_shared_memory_without_a_log() {
        let live = Scratch::new("at-rest-live");
        let copy = Scratch::new("at-rest-missing-log");
        let source = live.database();
        let database = copy.database();
        let (connection, _) = open(&source, Answer::Keep).unwrap();
        connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        copy_files(&source, &database, &["", "-shm"]);
        drop(connection);

        let before = files_at(&database);
        assert!(before[0].is_some() && before[1].is_none() && before[2].is_some());
        for _ in 0..2 {
            let result =
                norn_db::inspect_at_rest(&database, &schema(), &TrialClient::new(Answer::Keep));
            assert!(
                !database.with_extension("sqlite3-wal").exists(),
                "{result:?}"
            );
            assert_eq!(files_at(&database), before);
            let Err(TrialError::Db(DbError::Lifecycle { path, message, .. })) = result else {
                panic!("expected an incomplete pair to block inspection: {result:?}");
            };
            assert_eq!(path, database);
            assert!(
                message.contains("shared-memory file") && message.contains("no write-ahead log"),
                "{message}"
            );
            assert!(message.contains("restore a complete copy"), "{message}");
        }
        assert_eq!(
            open(&database, Answer::Keep).unwrap().1,
            OpenOutcome::Reused
        );
    }

    /// SQLite deletes a write-ahead log it finds beside an empty main file, so
    /// an inspection refuses that arrangement, however often it is asked.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging files no open leaves.
    fn an_at_rest_inspection_refuses_an_empty_database_beside_its_companions() {
        for log in [&b"wal-bytes"[..], b""] {
            let scratch = Scratch::new("at-rest-empty-main");
            let database = scratch.database();
            std::fs::create_dir_all(database.parent().unwrap()).unwrap();
            for (suffix, bytes) in [("", &b""[..]), ("-wal", log), ("-shm", b"")] {
                let mut name = database.as_os_str().to_os_string();
                name.push(suffix);
                std::fs::write(PathBuf::from(name), bytes).unwrap();
            }
            let before = files_at(&database);
            for _ in 0..2 {
                let result =
                    norn_db::inspect_at_rest(&database, &schema(), &TrialClient::new(Answer::Keep));
                assert_eq!(files_at(&database), before, "{result:?}");
                let Err(TrialError::Db(DbError::Lifecycle { path, message, .. })) = result else {
                    panic!("an empty database beside its companions was judged: {result:?}");
                };
                assert_eq!(path, database);
                assert!(message.contains("main file is empty"), "{message}");
                assert!(message.contains("restore a complete copy"), "{message}");
            }
        }
    }

    /// The last writer closes after the inspection saw both companion files.
    /// The writer holds the lock its own close takes, so the inspection waits
    /// for it with that look behind it; the close then removes both files, and
    /// the inspection judges the closed database without making either again.
    #[test]
    fn an_at_rest_inspection_recreates_nothing_a_closing_writer_removed() {
        let scratch = Scratch::new("at-rest-closing");
        let database = scratch.database();
        let (writer, _) = open(&database, Answer::Keep).unwrap();
        writer
            .execute_batch(
                "PRAGMA locking_mode = EXCLUSIVE;
                 INSERT INTO notes (path) VALUES ('unsaved.md');",
            )
            .unwrap();
        let held = files_at(&database);
        assert!(held[1].is_some() && held[2].is_some());

        let judged = std::thread::scope(|scope| {
            let inspection = scope.spawn(|| {
                norn_db::inspect_at_rest(&database, &schema(), &TrialClient::new(Answer::Keep))
            });
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert!(
                !inspection.is_finished(),
                "the inspection did not wait for the writer"
            );
            drop(writer);
            inspection.join().unwrap()
        });
        let after = files_at(&database);
        assert!(
            after[1].is_none() && after[2].is_none(),
            "a companion file outlived the writer: {judged:?}"
        );
        assert_eq!(judged.unwrap(), norn_db::AtRest::Kept);
        assert_eq!(
            norn_db::inspect_at_rest(&database, &schema(), &TrialClient::new(Answer::Keep))
                .unwrap(),
            norn_db::AtRest::Kept
        );
        assert_eq!(files_at(&database), after);
    }

    /// A writer that closes while an inspection is reading finds a reader
    /// there, so it leaves its complete pair for the next open, as it would
    /// for any reader. The inspection leaves the database and its log as they
    /// were, and a later one leaves shared memory too.
    #[test]
    fn an_at_rest_inspection_leaves_the_pair_of_a_writer_that_closed_beside_it() {
        struct Closing {
            writer: Cell<Option<Connection>>,
        }
        impl Client for Closing {
            type Error = TrialError;

            fn record(&self, _transaction: &Connection) -> Result<(), TrialError> {
                unreachable!("an inspection creates nothing")
            }

            fn adopt(
                &self,
                _connection: &Connection,
                _path: &Path,
            ) -> Result<Adoption, TrialError> {
                drop(self.writer.take());
                Ok(Adoption::Keep)
            }
        }

        let scratch = Scratch::new("at-rest-closed-beside");
        let database = scratch.database();
        let (writer, _) = open(&database, Answer::Keep).unwrap();
        let held = files_at(&database);
        assert!(held[1].as_ref().is_some_and(|log| !log.is_empty()));
        let client = Closing {
            writer: Cell::new(Some(writer)),
        };
        assert_eq!(
            norn_db::inspect_at_rest(&database, &schema(), &client).unwrap(),
            norn_db::AtRest::Kept
        );
        let left = files_at(&database);
        assert_eq!(left[..2], held[..2], "the database or its log moved");
        assert!(left[2].is_some());
        for _ in 0..2 {
            assert_eq!(
                norn_db::inspect_at_rest(&database, &schema(), &TrialClient::new(Answer::Keep))
                    .unwrap(),
                norn_db::AtRest::Kept
            );
            assert_eq!(files_at(&database), left);
        }
        assert_eq!(
            open(&database, Answer::Keep).unwrap().1,
            OpenOutcome::Reused
        );
    }

    /// A file that is not a database is the damage an open would rebuild over,
    /// and the inspection says so without rebuilding it; a write-ahead log
    /// with content and no shared-memory file is refused rather than read
    /// without the log.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging a foreign file out of band.
    fn an_at_rest_inspection_names_damage_and_refuses_an_unrecovered_log() {
        let scratch = Scratch::new("at-rest-damage");
        let database = scratch.database();
        std::fs::create_dir_all(database.parent().unwrap()).unwrap();
        std::fs::write(
            &database,
            b"not a database, and long enough to be read as one",
        )
        .unwrap();
        let before = files_at(&database);
        let judged =
            norn_db::inspect_at_rest(&database, &schema(), &TrialClient::new(Answer::Keep));
        assert!(
            matches!(
                judged,
                Ok(norn_db::AtRest::Rebuilt(RebuildReason::Damaged { .. }))
            ),
            "{judged:?}"
        );
        assert_eq!(files_at(&database), before);

        let (connection, _) = {
            std::fs::remove_file(&database).unwrap();
            open(&database, Answer::Keep).expect("a database")
        };
        drop(connection);
        let mut log = database.as_os_str().to_os_string();
        log.push("-wal");
        std::fs::write(PathBuf::from(&log), b"an unrecovered log").unwrap();
        let refused =
            norn_db::inspect_at_rest(&database, &schema(), &TrialClient::new(Answer::Keep));
        match refused {
            Err(TrialError::Db(DbError::Lifecycle { message, .. })) => assert_eq!(
                message,
                "the database has a write-ahead log and no shared-memory file, which only a \
                 writable open recovers"
            ),
            other => panic!("an unrecovered log was read past: {other:?}"),
        }
    }
}

mod temporary {
    use norn_db::{TemporaryDatabase, connect, sweep_temporary_directory};

    #[test]
    #[cfg(feature = "induced-failure")]
    #[allow(clippy::disallowed_methods)] // Observe disposable-file lifetime at SQLite's close boundary.
    fn a_snapshot_keeps_its_file_until_its_connection_closes() {
        use norn_db::rusqlite::trace::{TraceEvent, TraceEventCodes};
        std::thread_local! {
            static FILE_AT_CLOSE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
        }
        fn closing(event: TraceEvent<'_>) {
            if let TraceEvent::Close(connection) = event {
                FILE_AT_CLOSE.set(Some(
                    std::path::Path::new(connection.db_filename().unwrap()).exists(),
                ));
            }
        }

        let scratch = norn_testkit::scratch::Scratch::new("snapshot-file-owner");
        let path = scratch.join("snapshot.sqlite3");
        let writer = TemporaryDatabase::create(&path, 64, None).unwrap();
        for statement in norn_db::meta::statements() {
            writer.connection().execute_batch(&statement).unwrap();
        }
        norn_db::meta::put_meta(writer.connection(), norn_db::meta::STORE_EPOCH, "trial").unwrap();
        let file = writer.shared_file().unwrap();
        drop(writer);
        let mut snapshot = file.open_snapshot().unwrap();
        snapshot
            .trace_for_test(TraceEventCodes::SQLITE_TRACE_CLOSE, closing)
            .unwrap();
        drop(file);

        assert!(
            path.exists(),
            "an open snapshot retains its file without a caller owner"
        );
        snapshot.open_snapshot().unwrap();
        assert_eq!(snapshot.epoch(), "trial");
        snapshot.close_snapshot().unwrap();
        drop(snapshot);
        assert_eq!(
            FILE_AT_CLOSE.get(),
            Some(true),
            "the file still exists when SQLite closes"
        );
        assert!(
            !path.exists(),
            "closing the final connection releases its file"
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // The substrate suite arranges an external SQLite writer.
    fn an_immutable_result_reader_refuses_external_lock_contention_without_waiting() {
        let scratch = norn_testkit::scratch::Scratch::new("locked-result-reader");
        let path = scratch.join("result.sqlite3");
        let writer = TemporaryDatabase::create(&path, 64, None).unwrap();
        writer
            .connection()
            .execute_batch("CREATE TABLE result(value); INSERT INTO result VALUES(42)")
            .unwrap();
        let file = writer.shared_file().unwrap();
        drop(writer);
        let external = norn_db::rusqlite::Connection::open(&path).unwrap();
        external.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let (answer_tx, answer_rx) = std::sync::mpsc::channel();
        let read = std::thread::spawn(move || {
            let answer = file.open_reader().map(|reader| {
                reader
                    .connection()
                    .query_row("SELECT value FROM result", [], |row| row.get::<_, i64>(0))
            });
            answer_tx.send(answer).unwrap();
        });
        let answer = answer_rx.recv_timeout(std::time::Duration::from_secs(1));
        external.execute_batch("ROLLBACK").unwrap();
        read.join().unwrap();
        let answer = answer.expect("immutable result access does not wait on an external writer");
        assert!(
            !matches!(answer, Ok(Ok(_))),
            "the result refuses transient contention"
        );
    }

    #[test]
    fn a_process_exit_without_drop_leaves_only_sweepable_disposable_residue() {
        const STORAGE: &str = "NORN_TEST_DISPOSABLE_RESIDUE";
        if let Some(directory) = std::env::var_os(STORAGE) {
            let writer =
                TemporaryDatabase::create_in(std::path::Path::new(&directory), 64, None).unwrap();
            writer
                .connection()
                .execute_batch("CREATE TABLE result(value)")
                .unwrap();
            // End without running Rust destructors, as on process interruption.
            std::process::exit(0);
        }
        let scratch = norn_testkit::scratch::Scratch::new("interrupted-result");
        let directory = scratch.join("results");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "temporary::a_process_exit_without_drop_leaves_only_sweepable_disposable_residue",
            ])
            .env(STORAGE, &directory)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(sweep_temporary_directory(&directory).unwrap(), 1);
        assert_eq!(sweep_temporary_directory(&directory).unwrap(), 0);
    }

    #[test]
    fn a_sweep_can_unlink_retired_storage_while_an_open_reader_finishes() {
        let scratch = norn_testkit::scratch::Scratch::new("retired-result-sweep");
        let directory = scratch.join("results");
        let writer = TemporaryDatabase::create_in(&directory, 64, None).unwrap();
        writer
            .connection()
            .execute_batch("CREATE TABLE result(value); INSERT INTO result VALUES(42)")
            .unwrap();
        let file = writer.shared_file().unwrap();
        let reader = file.open_reader().unwrap();
        drop(writer);
        assert_eq!(sweep_temporary_directory(&directory).unwrap(), 1);
        assert!(file.open_reader().is_err(), "a retired name cannot reopen");
        let value: i64 = reader
            .connection()
            .query_row("SELECT value FROM result", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, 42, "an existing handle finishes after unlink");
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Arrange replacement of private derived storage.
    fn a_replaced_result_is_neither_reopened_nor_deleted_by_the_old_owner() {
        let scratch = norn_testkit::scratch::Scratch::new("replaced-result");
        let path = scratch.join("results.sqlite3");
        let writer = TemporaryDatabase::create(&path, 64, None).unwrap();
        let file = writer.shared_file().unwrap();
        drop(writer);
        std::fs::rename(&path, scratch.join("retired.sqlite3")).unwrap();
        std::fs::write(&path, b"a different file at the same name").unwrap();
        assert!(file.open_reader().is_err());
        drop(file);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"a different file at the same name"
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Observe this fixture's disposable-file lifetime.
    fn a_completed_disposable_file_has_independent_readers_and_outlives_its_writer() {
        let scratch = norn_testkit::scratch::Scratch::new("shared-result-readers");
        let path = scratch.join("results").join("result.sqlite3");
        let writer = TemporaryDatabase::create(&path, 64, None).expect("private result file");
        writer
            .connection()
            .execute_batch(
                "CREATE TABLE result (key INTEGER PRIMARY KEY, value TEXT); \
             INSERT INTO result VALUES (1, 'first'), (2, 'second')",
            )
            .expect("complete result");
        let file = writer.shared_file().expect("reopenable storage");
        drop(writer);
        let first = file.open_reader().expect("first independent reader");
        let second = file.open_reader().expect("second independent reader");
        drop(file);
        for reader in [&first, &second] {
            let value: String = reader
                .connection()
                .query_row("SELECT value FROM result WHERE key = 2", [], |row| {
                    row.get(0)
                })
                .expect("completed result survives writer close");
            assert_eq!(value, "second");
            assert!(
                reader
                    .connection()
                    .execute("DELETE FROM result", [])
                    .is_err()
            );
            assert!(
                reader
                    .connection()
                    .execute_batch("CREATE TEMP TABLE escape(x)")
                    .is_err()
            );
        }
        drop(first);
        assert!(path.exists(), "the last reader keeps the file");
        drop(second);
        assert!(!path.exists(), "the last reader removes disposable storage");
    }

    #[test]
    fn a_disposable_reader_records_the_same_columns_as_its_writer_and_stays_sealed() {
        let scratch = norn_testkit::scratch::Scratch::new("result-plans");
        let writer = TemporaryDatabase::create(&scratch.join("result.sqlite3"), 64, None).unwrap();
        writer
            .connection()
            .execute_batch("CREATE TABLE result(value TEXT)")
            .unwrap();
        let sql = "SELECT value FROM result";
        let expected = std::collections::BTreeSet::from([norn_db::ColumnRead {
            table: "result".into(),
            column: "value".into(),
        }]);
        assert_eq!(writer.emitted_plan(sql, []).unwrap().reads, expected);
        let file = writer.shared_file().unwrap();
        drop(writer);
        let reader = file.open_reader().unwrap();
        assert_eq!(reader.emitted_plan(sql, []).unwrap().reads, expected);
        assert!(reader.emitted_plan("PRAGMA query_only = 0", []).is_err());
        assert!(
            reader
                .connection()
                .prepare("PRAGMA query_only = 0")
                .is_err()
        );
    }

    #[test]
    fn a_temporary_results_capacity_refuses_without_affecting_another_result() {
        let small =
            TemporaryDatabase::open(64, Some(16 * 1024)).expect("a bounded scratch database");
        let other =
            TemporaryDatabase::open(64, Some(16 * 1024)).expect("an independent scratch database");
        for database in [&small, &other] {
            database
                .connection()
                .execute_batch("CREATE TABLE result (key INTEGER PRIMARY KEY, payload BLOB)")
                .expect("a result table");
        }
        other
            .connection()
            .execute("INSERT INTO result VALUES (1, x'01')", [])
            .expect("another result");
        let failure = small
            .connection()
            .execute("INSERT INTO result VALUES (1, zeroblob(32768))", [])
            .expect_err("the scratch page quota must refuse a larger result");
        assert_eq!(
            failure.sqlite_error_code(),
            Some(norn_db::rusqlite::ErrorCode::DiskFull)
        );
        let count: u64 = other
            .connection()
            .query_row("SELECT count(*) FROM result", [], |row| row.get(0))
            .expect("the independent result remains readable");
        assert_eq!(count, 1);
        drop(small);
        let reopened =
            TemporaryDatabase::open(64, Some(16 * 1024)).expect("a new temporary database");
        assert!(
            reopened
                .connection()
                .prepare("SELECT * FROM result")
                .is_err()
        );
        assert!(
            connect(std::path::Path::new("")).is_err(),
            "durable opens still require a named file"
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Arrange a replacement at the actual cleanup seam.
    fn last_owner_cleanup_reports_failure_without_retaining_the_file() {
        use norn_db::TemporaryCleanupStatus;
        let scratch = norn_testkit::scratch::Scratch::new("temporary-cleanup-receipt");
        let path = scratch.join("result.sqlite3");
        let writer = TemporaryDatabase::create(&path, 64, None).unwrap();
        let receipt = writer.shared_file().unwrap().cleanup_receipt();
        assert!(matches!(receipt.status(), TemporaryCleanupStatus::Pending));
        std::fs::rename(&path, scratch.join("original.sqlite3")).unwrap();
        std::fs::write(&path, "replacement must survive").unwrap();
        drop(writer);
        assert!(matches!(
            receipt.status(),
            TemporaryCleanupStatus::Failed(_)
        ));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "replacement must survive"
        );
        let clean = TemporaryDatabase::create(&scratch.join("clean.sqlite3"), 64, None).unwrap();
        let receipt = clean.shared_file().unwrap().cleanup_receipt();
        drop(clean);
        assert!(matches!(receipt.status(), TemporaryCleanupStatus::Removed));
        assert!(!scratch.join("clean.sqlite3").exists());
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Recognized orphan names are arranged at the filesystem seam.
    fn a_sweep_removes_only_exclusive_names_and_their_necessary_sidecars() {
        let scratch = norn_testkit::scratch::Scratch::new("loading-sidecar-sweep");
        let directory = scratch.join("loading");
        std::fs::create_dir(&directory).unwrap();
        let stem = "result-0123456789abcdef0123456789abcdef.sqlite3";
        for suffix in ["", "-wal", "-shm", "-journal", "-unrecognized"] {
            std::fs::write(directory.join(format!("{stem}{suffix}")), "orphan").unwrap();
        }
        std::fs::write(directory.join("result-short.sqlite3-wal"), "keep").unwrap();
        std::fs::create_dir(directory.join("result-ffffffffffffffffffffffffffffffff.sqlite3"))
            .unwrap();
        assert_eq!(sweep_temporary_directory(&directory).unwrap(), 4);
        assert!(directory.join(format!("{stem}-unrecognized")).exists());
        assert!(directory.join("result-short.sqlite3-wal").exists());
        assert!(
            directory
                .join("result-ffffffffffffffffffffffffffffffff.sqlite3")
                .is_dir()
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Force cleanup failure after exclusive creation, before setup returns.
    fn failed_construction_preserves_both_the_operation_error_and_cleanup_evidence() {
        let scratch = norn_testkit::scratch::Scratch::new("failed-temporary-construction");
        let mut receipt = None;
        let failed =
            TemporaryDatabase::create_in_observed(&scratch.join("loading"), 0, None, |created| {
                std::fs::create_dir(&created.paths()[1]).unwrap();
                receipt = Some(created.clone());
            });
        assert!(
            matches!(failed, Err(norn_db::DbError::Sql { .. })),
            "original setup failure keeps its type"
        );
        let receipt = receipt.expect("receipt published at exclusive creation");
        assert!(matches!(
            receipt.status(),
            norn_db::TemporaryCleanupStatus::Failed(norn_db::DbError::Lifecycle { .. })
        ));
        assert!(
            receipt.paths()[0].exists(),
            "failed cleanup cannot claim removal"
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // External main-file loss must not hide remaining sidecars.
    fn missing_base_with_remaining_sidecars_is_not_successful_cleanup() {
        let scratch = norn_testkit::scratch::Scratch::new("missing-disposable-base");
        let path = scratch.join("result.sqlite3");
        let writer = TemporaryDatabase::create(&path, 64, None).unwrap();
        let receipt = writer.shared_file().unwrap().cleanup_receipt();
        std::fs::write(&receipt.paths()[1], "residue").unwrap();
        std::fs::remove_file(&path).unwrap();
        drop(writer);
        assert!(
            matches!(receipt.status(), norn_db::TemporaryCleanupStatus::Failed(_)),
            "removing only the main name is not evidence of complete cleanup"
        );
    }

    #[test]
    #[cfg(unix)]
    #[allow(clippy::disallowed_methods)] // Arrange links wholly within this test's scratch tree.
    fn temporary_sweeps_never_follow_namespace_or_recognized_file_links() {
        let scratch = norn_testkit::scratch::Scratch::new("temporary-sweep-links");
        let outside = scratch.join("outside");
        let namespace = scratch.join("loading");
        std::fs::create_dir(&outside).unwrap();
        std::fs::create_dir(&namespace).unwrap();
        let name = "result-0123456789abcdef0123456789abcdef.sqlite3-wal";
        std::fs::write(outside.join(name), "keep").unwrap();
        std::os::unix::fs::symlink(outside.join(name), namespace.join(name)).unwrap();
        assert_eq!(sweep_temporary_directory(&namespace).unwrap(), 0);
        let alias = scratch.join("linked-loading");
        std::os::unix::fs::symlink(&outside, &alias).unwrap();
        assert!(sweep_temporary_directory(&alias).is_err());
        assert_eq!(std::fs::read_to_string(outside.join(name)).unwrap(), "keep");
    }
}
