//! The documents one filename stem names.

use norn_store::{ReadStatement, Snapshot, Store};

use crate::common::{Scratch, document, write_documents};

fn snapshot(store: &Store) -> Snapshot {
    std::sync::Arc::new(store.open_reader().reader.expect("a reader"))
        .try_take()
        .expect("an idle reader")
        .establish()
        .expect("a snapshot")
}

/// A stem names every document of that filename in any folder and letter
/// case, with or without `.md`, and no document it only begins or ends.
#[test]
fn a_stem_names_its_documents_in_every_folder_and_case() {
    let scratch = Scratch::new("named-stem");
    let mut store = scratch.open();
    write_documents(
        &mut store.begin_request(),
        &[
            document("tasks/T-41.md", "one", "body\n"),
            document("archive/t-41.md", "two", "body\n"),
            document("T-410.md", "three", "body\n"),
            document("AT-41.md", "four", "body\n"),
            document("T-41/notes.md", "five", "body\n"),
        ],
    );
    let read = snapshot(&store);
    let named = |stem: &str| -> Vec<String> {
        read.documents_named(stem)
            .expect("a stem")
            .into_iter()
            .map(|found| found.path.as_str().to_owned())
            .collect()
    };
    for stem in ["T-41", "t-41", "T-41.md"] {
        assert_eq!(named(stem), ["archive/t-41.md", "tasks/T-41.md"], "{stem}");
    }
    assert!(named("T-4").is_empty());
    assert_eq!(
        read.documents_named("T-410").unwrap()[0]
            .content_hash
            .as_deref(),
        Some("three")
    );
    for refused in ["", "tasks/T-41", ".."] {
        assert!(read.documents_named(refused).is_err(), "`{refused}`");
    }
}

/// The read seeks the suffix key and walks nothing, and what it steps through
/// follows the documents of the name, not the documents the store holds.
#[test]
fn a_stem_read_costs_the_documents_it_names() {
    let steps = |others: usize| {
        let scratch = Scratch::new("named-cost");
        let mut store = scratch.open();
        let paths: Vec<String> = (0..others).map(|at| format!("n/{at:05}.md")).collect();
        let mut documents: Vec<_> = paths.iter().map(|at| document(at, "h", "b\n")).collect();
        documents.push(document("tasks/T-41.md", "one", "body\n"));
        write_documents(&mut store.begin_request(), &documents);
        let read = snapshot(&store);
        for explained in read.documents_named_plans("T-41").expect("a plan") {
            assert_eq!(explained.statement, ReadStatement::DocumentsNamed);
            let plan = format!("{:?}", explained.plan);
            assert!(plan.contains("documents_suffix_key"), "{plan}");
            assert!(!plan.contains("SCAN"), "{plan}");
        }
        let before = read.counters();
        assert_eq!(read.documents_named("T-41").expect("a read").len(), 1);
        let after = read.counters();
        assert_eq!(after.full_scan_steps(), before.full_scan_steps());
        after.vm_steps() - before.vm_steps()
    };
    assert_eq!(steps(20), steps(400));
}
