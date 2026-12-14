//! The name a host suggests registering under: one rule behind both an
//! unregistered directory's resolution and a registration refused because its
//! name is taken, judged against the set the host serves, so a suggestion a
//! racer took first is refused carrying the next one rather than written over.

use super::*;
use norn_wire::{Directory, RegisterParams, ResolveParams, ResolveReport};

fn name(text: &str) -> VaultName {
    VaultName::new(text).unwrap()
}

fn register(
    host: &Host<Arc<FakeOps>>,
    name: &VaultName,
    root: &std::path::Path,
) -> Result<(), ErrorEnvelope> {
    host.vault_register(&RegisterParams::new(RegistryEntry::new(
        name.clone(),
        VaultRoot::new(root).unwrap(),
    )))
    .map(drop)
}

fn resolve(host: &Host<Arc<FakeOps>>, directory: &std::path::Path) -> ResolveReport {
    host.vault_resolve(&ResolveParams::new(Directory::new(directory).unwrap()))
        .expect("a directory outside every root resolves")
}

fn suggested_for(host: &Host<Arc<FakeOps>>, directory: &std::path::Path) -> VaultName {
    match resolve(host, directory) {
        ResolveReport::None { suggested_name, .. } => suggested_name,
        other => panic!("`{}` resolved to {other:?}", directory.display()),
    }
}

/// The suggestion a refusal of `name` carries, none for an exact repeat, which
/// must be the taken-name refusal echoing `name`.
fn suggestion_of(refusal: &ErrorEnvelope, refused: &VaultName) -> Option<VaultName> {
    match refusal.detail() {
        ErrorDetail::AlreadyServed {
            name,
            suggested_name,
            ..
        } if name == refused => suggested_name.clone(),
        other => panic!("`{refused}` was refused with {other:?}"),
    }
}

fn refused_with(refusal: &ErrorEnvelope, refused: &VaultName) -> VaultName {
    suggestion_of(refusal, refused).expect("a different root keeps its suggestion")
}

/// The same name over the same directory, spelled two ways, is a repeat and
/// carries no suggestion; the same name over another root keeps one. The file
/// recording the name without the set serving it follows the same rule.
#[test]
fn an_exact_repeat_carries_no_suggestion_and_a_different_root_keeps_one() {
    let ops = Arc::new(FakeOps::default());
    let scratch = temp_base("registration-names-repeat");
    let dir = |relative: &str| {
        let path = scratch.root().join(relative);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let host = host_without_ambient_polling(Arc::clone(&ops), Roots::Created(&[]), 2);
    let root = dir("notes");
    register(&host, &name("notes"), &root).unwrap();

    let repeat = register(&host, &name("notes"), &root).expect_err("a repeat");
    assert_eq!(suggestion_of(&repeat, &name("notes")), None);
    let respelled =
        register(&host, &name("notes"), &root.join("../notes/.")).expect_err("a repeat");
    assert_eq!(
        suggestion_of(&respelled, &name("notes")),
        None,
        "identity, not spelling"
    );
    let other = register(&host, &name("notes"), &dir("other")).expect_err("another root");
    assert_eq!(suggestion_of(&other, &name("notes")), Some(name("notes-2")));

    // Recorded by another writer, not served: the file's root decides.
    let recorded = dir("recorded");
    ops.registry.lock().unwrap().insert(
        name("filed"),
        RegistryEntry::new(name("filed"), VaultRoot::new(&recorded).unwrap()),
    );
    let repeat = register(&host, &name("filed"), &recorded).expect_err("recorded repeat");
    assert_eq!(suggestion_of(&repeat, &name("filed")), None);
    let other = register(&host, &name("filed"), &dir("elsewhere")).expect_err("recorded other");
    assert!(suggestion_of(&other, &name("filed")).is_some());
}

/// An unregistered `My Notes` and a register refused over `my-notes` suggest
/// the same name; a suggestion another registration took first is refused
/// carrying the next one; and a name another writer recorded in the file is
/// refused, never written over, carrying one past it too.
#[test]
fn resolve_and_a_taken_name_suggest_by_one_rule_and_a_stale_suggestion_moves_on() {
    let ops = Arc::new(FakeOps::default());
    let scratch = temp_base("registration-names");
    let dir = |relative: &str| {
        let path = scratch.root().join(relative);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let host = host_without_ambient_polling(Arc::clone(&ops), Roots::Created(&[]), 2);
    let mine = dir("My Notes");

    assert_eq!(suggested_for(&host, &mine), name("my-notes"));
    register(&host, &name("my-notes"), &dir("first")).unwrap();

    let offered = suggested_for(&host, &mine);
    assert_eq!(offered, name("my-notes-2"));
    let refusal = register(&host, &name("my-notes"), &mine).expect_err("a taken name");
    assert_eq!(
        refused_with(&refusal, &name("my-notes")),
        offered,
        "the register conflict and the resolution suggest by one rule"
    );

    // A racer takes the offered name before the directory registers under it.
    register(&host, &offered, &dir("racer")).unwrap();
    let refusal = register(&host, &offered, &mine).expect_err("a suggestion taken first");
    let next = refused_with(&refusal, &offered);
    assert_eq!(next, name("my-notes-3"), "the count moves on, not `-2-2`");
    assert_eq!(suggested_for(&host, &mine), next);

    // Another writer records the next name in the file after startup.
    let theirs = RegistryEntry::new(next.clone(), VaultRoot::new(dir("theirs")).unwrap());
    ops.registry
        .lock()
        .unwrap()
        .insert(next.clone(), theirs.clone());
    // Two consecutive file-only names must not send a caller back and
    // forth between suggestions that the same registry would refuse.
    let another = RegistryEntry::new(name("my-notes-4"), VaultRoot::new(dir("another")).unwrap());
    ops.registry
        .lock()
        .unwrap()
        .insert(another.name.clone(), another);
    let refusal = register(&host, &next, &mine).expect_err("a recorded name");
    let available = refused_with(&refusal, &next);
    assert_eq!(available, name("my-notes-5"));
    assert_eq!(
        ops.registry.lock().unwrap().get(&next),
        Some(&theirs),
        "nothing is written over the other writer's registration"
    );

    register(&host, &available, &mine).unwrap();
    assert!(matches!(
        resolve(&host, &mine.join("deeper")),
        ResolveReport::Registered { registration, .. } if registration.name == available
    ));
}

/// Two registrations racing for one suggestion are serialized: one is
/// admitted, and the other is refused carrying a free name that is neither.
#[test]
fn racers_for_one_suggestion_admit_one_and_refuse_the_other_with_a_free_name() {
    let ops = Arc::new(FakeOps::default());
    let scratch = temp_base("registration-names-race");
    let host = Arc::new(host_without_ambient_polling(
        Arc::clone(&ops),
        Roots::Created(&[]),
        2,
    ));
    let offered = suggested_for(&host, &scratch.root().join("Shared Notes"));
    assert_eq!(offered, name("shared-notes"));

    let barrier = Arc::new(std::sync::Barrier::new(2));
    let racers: Vec<_> = ["one", "two"]
        .into_iter()
        .map(|label| {
            let root = scratch.root().join(label);
            std::fs::create_dir_all(&root).unwrap();
            let (host, barrier, offered) =
                (Arc::clone(&host), Arc::clone(&barrier), offered.clone());
            std::thread::spawn(move || {
                barrier.wait();
                register(&host, &offered, &root)
            })
        })
        .collect();
    let answers: Vec<_> = racers
        .into_iter()
        .map(|racer| racer.join().unwrap())
        .collect();
    let refusals: Vec<&ErrorEnvelope> = answers
        .iter()
        .filter_map(|answer| answer.as_ref().err())
        .collect();
    assert_eq!(refusals.len(), 1, "{answers:?}");
    let next = refused_with(refusals[0], &offered);
    assert_eq!(next, name("shared-notes-2"));
    assert!(
        host.shared.entries.get(&next).is_none(),
        "the suggestion is free"
    );
}

/// A directory spelled with no last component of its own is named by what it
/// resolves to, and the filesystem root suggests the fallback stem.
#[test]
fn a_directory_with_no_last_component_is_named_by_what_it_resolves_to() {
    let scratch = temp_base("registration-names-spelling");
    let inner = scratch.root().join("Field Notes/inner");
    std::fs::create_dir_all(&inner).unwrap();
    let host = host_without_ambient_polling(Arc::new(FakeOps::default()), Roots::Created(&[]), 2);

    assert_eq!(suggested_for(&host, &inner.join("..")), name("field-notes"));
    assert_eq!(suggested_for(&host, &inner.join(".")), name("inner"));
    assert_eq!(
        suggested_for(&host, std::path::Path::new("/")),
        name("vault")
    );
}
