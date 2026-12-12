//! Fixture generator integration suite: calibration, determinism, knobs, and
//! target preconditions.
//!
//! This suite's scratch trees are backed by `norn_testkit::process::Sandbox`,
//! which is unix-only.
#![cfg(unix)]

mod scratch;

mod calibration {
    use std::fs;
    use std::path::{Path, PathBuf};

    use norn_fixtures::probe::{self, CALIBRATION, VaultStats};
    use norn_fixtures::{Manifest, Profile};

    use super::scratch::{generate_and_measure, with_tree};

    fn profile(name: &str) -> Profile {
        Profile::by_name(name).unwrap_or_else(|| panic!("no profile named `{name}`"))
    }

    fn assert_calibrated(label: &str, name: &str, seed: u64) {
        let (stats, _) = generate_and_measure(label, &profile(name), seed);
        let deviations = probe::check(&stats, CALIBRATION);
        assert!(
            deviations.is_empty(),
            "`{name}` at seed {seed} left the calibration envelope:\n{}",
            deviations
                .iter()
                .map(|d| format!("  {d}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn the_gate_profile_stays_inside_the_envelope() {
        // More than one seed, because a single one can flatter a distribution.
        for seed in [1, 7] {
            assert_calibrated(&format!("cal-realistic-{seed}"), "realistic", seed);
        }
    }

    #[test]
    fn the_body_distribution_is_long_tailed_rather_than_uniform() {
        // The defect this crate exists to have fixed, asserted as a property
        // rather than as a range: a bounded-uniform generator puts its mean next
        // to its median and has no upper tail worth the name.
        let (stats, _) = generate_and_measure("cal-tail", &profile("realistic"), 13);
        assert!(
            stats.document_bytes_mean > stats.document_bytes_median * 3 / 2,
            "mean {} is not meaningfully above median {}",
            stats.document_bytes_mean,
            stats.document_bytes_median
        );
        assert!(
            stats.document_bytes_max > stats.document_bytes_median * 10,
            "largest document {} is only {}x the median",
            stats.document_bytes_max,
            stats.document_bytes_max / stats.document_bytes_median.max(1)
        );
        // A bounded uniform of a few short paragraphs means about 230 bytes. The
        // mixture's arithmetic mean is about twenty times that; a single sample of
        // it lands a few percent either side, because a tail this heavy moves the
        // mean around. The bound here is the order-of-magnitude claim, which is
        // what "the bodies are not tiny" means — the narrow band belongs to the
        // calibration envelope, where a drift of a few percent is the point.
        assert!(
            stats.document_bytes_mean > 15 * 230,
            "mean body {} sits near the scale a few short paragraphs produce",
            stats.document_bytes_mean
        );
    }

    /// The probe reads the tree back off disk; the manifest records what the
    /// generator emitted. Agreement — including the exact Markdown byte total — is
    /// the check that every emitted byte actually landed.
    fn assert_agrees(name: &str, stats: &VaultStats, manifest: &Manifest) {
        assert_eq!(
            stats.documents as usize, manifest.documents,
            "{name}: documents"
        );
        assert_eq!(
            stats.directories as usize, manifest.directories,
            "{name}: directories"
        );
        assert_eq!(
            (stats.documents + stats.non_markdown_files) as usize,
            manifest.files,
            "{name}: files"
        );
        assert_eq!(stats.links as usize, manifest.links, "{name}: links");
        assert_eq!(
            stats.largest_stem_class as usize, manifest.largest_ambiguity_class,
            "{name}: largest stem class"
        );
        assert_eq!(
            stats.markdown_bytes as usize, manifest.markdown_bytes,
            "{name}: the Markdown bytes on disk must equal the bytes the generator emitted"
        );
        // Species by species, because the totals agreeing would let two species
        // swap: a dangling link written where an outbound one was planned keeps
        // the count and changes what the tree exercises.
        assert_eq!(
            [
                stats.in_vault_file_symlinks as usize,
                stats.in_vault_dir_symlinks as usize,
                stats.dangling_symlinks as usize,
                stats.outbound_symlinks as usize,
            ],
            [
                manifest.symlinks.in_vault_file,
                manifest.symlinks.in_vault_dir,
                manifest.symlinks.dangling,
                manifest.symlinks.outbound,
            ],
            "{name}: the links on disk must be the species the generator reported emitting"
        );
    }

    #[test]
    fn the_probe_and_the_manifest_agree_on_the_tree() {
        for (name, seed) in [
            ("tiny", 3),
            ("small", 17),
            ("ambiguous", 5),
            ("realistic", 7),
        ] {
            let label = format!("cal-agree-{name}");
            let (stats, manifest) = generate_and_measure(&label, &profile(name), seed);
            assert_agrees(name, &stats, &manifest);
        }
    }

    #[test]
    fn the_manifest_counts_only_outermost_dot_led_directory_roots() {
        for (empty_dirs, expected) in [(0, 0), (5, 0), (6, 1), (7, 2), (8, 2)] {
            let mut profile = profile("tiny");
            profile.clutter.empty_dirs = empty_dirs;
            with_tree(
                &format!("cal-dot-roots-{empty_dirs}"),
                &profile,
                7,
                |dir, manifest| {
                    assert_eq!(manifest.dot_led_directory_roots, expected);
                    let roots: std::collections::BTreeSet<_> = super::scratch::walk(dir)
                        .into_iter()
                        .filter(|entry| entry.kind == super::scratch::Kind::Dir)
                        .filter_map(|entry| {
                            let mut prefix = String::new();
                            for part in entry.rel.split('/') {
                                if !prefix.is_empty() {
                                    prefix.push('/');
                                }
                                prefix.push_str(part);
                                if part.starts_with('.') {
                                    return Some(prefix);
                                }
                            }
                            None
                        })
                        .collect();
                    assert_eq!(manifest.dot_led_directory_roots, roots.len());
                    assert!(super::scratch::walk(dir).iter().all(|entry| {
                        entry.kind == super::scratch::Kind::Dir
                            || entry.rel.rsplit_once('/').is_none_or(|(parent, _)| {
                                parent.split('/').all(|part| !part.starts_with('.'))
                            })
                    }));
                },
            );
        }
    }

    /// Every link a profile asks for lands, as the species it was asked for.
    ///
    /// This is the masking inversion the platform posture exists to prevent, put
    /// the other way round: a generation that quietly emitted fewer links than its
    /// profile declares — or the same number in the wrong species — would report
    /// success and leave every consumer measuring link handling measuring nothing.
    #[test]
    fn a_generation_emits_every_species_its_profile_declares() {
        for name in ["tiny", "small", "ambiguous", "realistic"] {
            let profile = profile(name);
            with_tree(
                &format!("cal-symlinks-{name}"),
                &profile,
                23,
                |dir, manifest| {
                    assert_eq!(
                        manifest.symlinks, profile.symlinks,
                        "{name}: the manifest reports links the profile did not ask for"
                    );
                    let links = super::scratch::symlinks(dir);
                    assert_eq!(
                        links.len(),
                        profile.symlinks.total(),
                        "{name}: the tree holds {} links against a declared {}",
                        links.len(),
                        profile.symlinks.total()
                    );
                },
            );
        }
    }

    /// A link is never a document, whatever it is named or resolves to.
    ///
    /// A `.md` link naming a document is the case: counted as a document it adds
    /// one that was never generated, and the count on disk stops being the count
    /// the profile declares.
    #[test]
    fn a_markdown_named_link_is_not_counted_as_a_document() {
        let profile = profile("small");
        with_tree("cal-link-not-document", &profile, 29, |dir, manifest| {
            let markdown_links = super::scratch::symlinks(dir)
                .iter()
                .filter(|(entry, _)| entry.rel.ends_with(".md"))
                .count();
            assert!(
                markdown_links > 0,
                "the profile emitted no `.md`-named link, so this case proves nothing"
            );
            assert_eq!(
                super::scratch::documents(dir).len(),
                manifest.documents,
                "the tree holds a different number of documents than the generator emitted"
            );
        });
    }

    /// The first directory link in the tree at `root` that a walk re-enters, named
    /// by its relative path.
    ///
    /// Every path here is canonical, so the question is put to the filesystem
    /// rather than to the generator's own spelling of a target: a link's target is
    /// a directory when `canonicalize` says so, and a directory is inside another
    /// when its canonical path starts with the other's. A dangling or outbound
    /// link canonicalizes to nothing and takes no part.
    #[allow(clippy::disallowed_methods)] // Resolves the links of the tree the case walks.
    fn re_entered_link(root: &Path) -> Option<String> {
        // Each directory link as (the directory holding it, the directory it
        // names, its relative path).
        let links: Vec<(PathBuf, PathBuf, String)> = super::scratch::symlinks(root)
            .into_iter()
            .filter_map(|(entry, _)| {
                let target = fs::canonicalize(&entry.path).ok()?;
                let holder = fs::canonicalize(entry.path.parent()?).ok()?;
                target.is_dir().then_some((holder, target, entry.rel))
            })
            .collect();

        links.iter().find_map(|(holder, target, rel)| {
            let mut reached = vec![target.clone()];
            let mut next = 0;
            while next < reached.len() {
                let here = reached[next].clone();
                next += 1;
                if holder.starts_with(&here) {
                    return Some(rel.clone());
                }
                for (other_holder, other_target, _) in &links {
                    if other_holder.starts_with(&here) && !reached.contains(other_target) {
                        reached.push(other_target.clone());
                    }
                }
            }
            None
        })
    }

    /// No walk of a generated tree loops.
    ///
    /// Two directory links naming each other's subtrees make a path of unbounded
    /// length — the kernel answers `ELOOP` after about thirty hops, and every
    /// consumer that follows links fails on a tree it was handed as well-formed.
    /// Neither link sits inside the directory it names, so the pair passes any
    /// check that looks at one link at a time. Seed 365 is a pair the generator
    /// emitted while its check did.
    #[test]
    fn no_walk_of_a_generated_tree_loops() {
        with_tree("cal-loops", &profile("realistic"), 365, |dir, manifest| {
            assert!(
                manifest.symlinks.in_vault_dir > 1,
                "the profile carries one directory link, so this case proves nothing"
            );
            assert_eq!(
                re_entered_link(dir),
                None,
                "a walk of this tree descends the same link without end"
            );
        });
    }

    #[test]
    fn the_dangling_share_lands_where_the_knob_puts_it() {
        // The generator reports how many links it made dangle; the tree names
        // those targets in a form nothing else emits, so the claim is checkable.
        let profile = profile("small");
        with_tree("cal-dangling", &profile, 19, |dir, manifest| {
            let counted: usize = super::scratch::document_texts(dir)
                .iter()
                .map(|text| text.matches("absent-").count())
                .sum();
            assert_eq!(
                counted, manifest.dangling_links,
                "the tree holds {counted} absent targets against a reported {}",
                manifest.dangling_links
            );
            let per_mille = manifest.dangling_links * 1000 / manifest.links.max(1);
            let declared = profile.links.dangling_per_mille as usize;
            assert!(
                per_mille >= declared / 3 && per_mille <= declared * 3,
                "{per_mille} per mille dangling against a declared {declared}"
            );
        });
    }
}

mod determinism {
    use std::fs;
    use std::path::{Path, PathBuf};

    use norn_fixtures::{Manifest, Profile, Symlinks, digest, generate};

    use super::scratch::generate_and_digest;

    /// The profiles whose determinism is asserted on every pull request.
    const PER_PR_PROFILES: &[&str] = &["tiny", "small", "ambiguous", "realistic"];

    /// The contract digest each named `(profile, seed)` produces, pinned.
    ///
    /// Two generations agreeing catches a generator that is unstable inside one
    /// run. It cannot catch one that moved every tree consistently, and this table
    /// is what does: a value here is **read from a reviewed diff, never derived**,
    /// so a revision that changes what a pair produces arrives as an edit somebody
    /// made and a reviewer read rather than as a silent change of subject. The
    /// identity it holds is scoped to a build, per [ADR 0002][identity] — the
    /// table says what this generator produces today, not what any build of it
    /// must produce.
    ///
    /// [identity]: https://github.com/dbtlr/norn/blob/main/docs/decisions/0002-fixture-determinism-and-calibration.md
    const PINNED_TREE_DIGESTS: &[(&str, u64, &str)] = &[
        (
            "tiny",
            7,
            "9a2a61028bdf73140c6607a6961c332b537d87b63f1e6ad75f33efdaf8c80d1b",
        ),
        (
            "small",
            7,
            "77c985a7fb3530da37a3b8193b022d6a50a70346b6a14c0777c281a3aa99d818",
        ),
        (
            "ambiguous",
            7,
            "dec7aa1017d9067a308386f82a374fb32aecfe48652198b1c359dd8a23d1f3e5",
        ),
        (
            "realistic",
            7,
            "de5bbcdc1a3f2fcc7dcaba4dcaad1fb7a65d01b606242d4767ba47017d8c2398",
        ),
    ];

    fn profile(name: &str) -> Profile {
        Profile::by_name(name).unwrap_or_else(|| panic!("no profile named `{name}`"))
    }

    /// The pinned digest for one pair. A pair with no entry is an error rather
    /// than a skip: a case that asks for a pin and quietly compares nothing is the
    /// failure the table exists to prevent.
    fn pinned(name: &str, seed: u64) -> &'static str {
        PINNED_TREE_DIGESTS
            .iter()
            .find(|(profile, at, _)| *profile == name && *at == seed)
            .map(|(_, _, hex)| *hex)
            .unwrap_or_else(|| panic!("no pinned digest for `{name}` at seed {seed}"))
    }

    #[test]
    fn every_per_pr_profile_reproduces_its_tree() {
        for name in PER_PR_PROFILES {
            let profile = profile(name);
            let (first_digest, first) = generate_and_digest(&format!("det-{name}-a"), &profile, 7);
            let (second_digest, second) =
                generate_and_digest(&format!("det-{name}-b"), &profile, 7);
            assert_eq!(
                digest::hex(&first_digest),
                digest::hex(&second_digest),
                "`{name}` at seed 7 produced two different trees"
            );
            assert_eq!(first, second, "`{name}` at seed 7 reported two manifests");
        }
    }

    /// Each per-PR pair produces the tree the pinned table says it produces.
    ///
    /// The failure this catches is the one two agreeing generations cannot: a
    /// generator change that moves every tree consistently. Updating the constant
    /// is the act that turns such a change from an accident into a decision
    /// somebody made and a reviewer read.
    #[test]
    fn every_per_pr_profile_produces_its_pinned_tree() {
        for name in PER_PR_PROFILES {
            let (tree, _) = generate_and_digest(&format!("pin-{name}"), &profile(name), 7);
            assert_eq!(
                digest::hex(&tree),
                pinned(name, 7),
                "`{name}` at seed 7 no longer produces its pinned tree"
            );
        }
    }

    /// The symbolic links are inside the contract digest, and each setting of the
    /// knob reproduces itself.
    ///
    /// Turning the knob off changes nothing else: the links are planned after
    /// every document and clutter file is drawn, and a knob at zero draws nothing,
    /// so the two trees hold the same directories and the same bytes at the same
    /// paths and differ only by the links. A digest that skipped the links would
    /// therefore report the two trees as one, and a generation could lose every
    /// link it was asked for without moving a single hash.
    #[test]
    fn the_symlink_knob_is_inside_the_contract_digest() {
        let with_links = profile("small");
        assert!(
            with_links.symlinks.total() > 0,
            "the sample profile asks for no link, so this case proves nothing"
        );
        let mut without_links = with_links;
        without_links.symlinks = Symlinks::NONE;

        let (on_first, on) = generate_and_digest("knob-symlinks-on-a", &with_links, 13);
        let (on_second, _) = generate_and_digest("knob-symlinks-on-b", &with_links, 13);
        let (off_first, off) = generate_and_digest("knob-symlinks-off-a", &without_links, 13);
        let (off_second, _) = generate_and_digest("knob-symlinks-off-b", &without_links, 13);

        assert_eq!(
            digest::hex(&on_first),
            digest::hex(&on_second),
            "the knob on produced two different trees at one seed"
        );
        assert_eq!(
            digest::hex(&off_first),
            digest::hex(&off_second),
            "the knob off produced two different trees at one seed"
        );
        assert_ne!(
            digest::hex(&on_first),
            digest::hex(&off_first),
            "the same tree with and without its symbolic links shares a contract \
             digest, so the digest cannot see them"
        );
        assert_eq!(on.symlinks, with_links.symlinks);
        assert_eq!(off.symlinks, Symlinks::NONE);
        assert_eq!(
            (on.documents, on.files, on.markdown_bytes),
            (off.documents, off.files, off.markdown_bytes),
            "turning the knob moved something other than the links, so the two \
             trees differ for a second reason"
        );
    }

    /// A symbolic link contributes the target it names, and the walk digest never
    /// reads through one.
    ///
    /// Three trees hold the same one document. Two add a link to it under one
    /// name, spelled two ways that resolve to the same file with the same bytes;
    /// the third puts a regular file of that name holding the target string as its
    /// contents. A digest that followed the links would report the first two as
    /// one tree, and a digest that dropped the node kind would report the third as
    /// one of them.
    #[test]
    #[allow(clippy::disallowed_methods)] // The case builds the three trees it digests.
    fn the_walk_digest_reads_a_links_target_and_never_through_it() {
        const DOCUMENT: &[u8] = b"---\ntitle: Target\n---\n";

        let plain = link_case("walk-digest-plain", |dir| {
            fs::write(dir.join("alias.md"), b"doc.md").expect("writing a regular file")
        });
        let direct = link_case("walk-digest-direct", |dir| {
            std::os::unix::fs::symlink("doc.md", dir.join("alias.md")).expect("creating a link")
        });
        let dotted = link_case("walk-digest-dotted", |dir| {
            std::os::unix::fs::symlink("./doc.md", dir.join("alias.md")).expect("creating a link")
        });

        assert_ne!(
            direct, dotted,
            "two spellings of one target share a digest, so the target is outside it"
        );
        assert_ne!(
            direct, plain,
            "a link and a regular file holding the same bytes share a digest, so \
             the node kind is outside it"
        );

        // Nothing is at the far end of this one, so a digest that read through a
        // link could not produce a value at all.
        let dangling = link_case("walk-digest-dangling", |dir| {
            std::os::unix::fs::symlink("removed-000.md", dir.join("alias.md"))
                .expect("creating a link")
        });
        assert_ne!(dangling, direct);

        /// Build a tree holding one document plus whatever `add` puts in it, and
        /// return its walk digest.
        #[allow(clippy::disallowed_methods)] // Builds its own scratch tree.
        fn link_case(label: &str, add: impl FnOnce(&Path)) -> String {
            let dir = super::scratch::fresh(label);
            fs::create_dir_all(&dir).expect("creating a scratch directory");
            fs::write(dir.join("doc.md"), DOCUMENT).expect("writing the document");
            add(&dir);
            digest::tree_hex(&dir).expect("digesting a scratch tree")
        }
    }

    #[test]
    fn a_different_seed_produces_a_different_tree() {
        let profile = profile("small");
        let (one, _) = generate_and_digest("seed-one", &profile, 1);
        let (two, _) = generate_and_digest("seed-two", &profile, 2);
        assert_ne!(
            digest::hex(&one),
            digest::hex(&two),
            "two seeds produced identical trees, so the seed does nothing"
        );
    }

    #[test]
    fn one_seed_produces_unrelated_trees_across_profiles() {
        let mut digests: Vec<String> = Vec::new();
        for name in ["tiny", "small", "ambiguous"] {
            let (tree, _) = generate_and_digest(&format!("cross-{name}"), &profile(name), 5);
            digests.push(digest::hex(&tree));
        }
        digests.sort();
        let total = digests.len();
        digests.dedup();
        assert_eq!(total, digests.len(), "two profiles produced the same tree");
    }

    #[test]
    fn a_manifest_counts_what_the_tree_holds() {
        let profile = profile("small");
        let (_, manifest) = generate_and_digest("counts", &profile, 11);
        let Manifest {
            documents,
            files,
            directories,
            links,
            dangling_links,
            largest_ambiguity_class,
            ..
        } = manifest;
        assert_eq!(documents, profile.docs);
        assert!(files > documents, "no clutter or sentinel was written");
        assert!(directories > 0, "no directory was created");
        assert!(links > 0, "no link was emitted");
        assert!(dangling_links > 0, "no link was made to dangle");
        assert_eq!(largest_ambiguity_class, profile.ambiguity.k);
    }

    /// Renaming a generated file to the other spelling of its own name moves the
    /// walk-based digest and cannot move the contract digest.
    ///
    /// This is the whole hazard on one axis. Nothing is added, removed or edited:
    /// one file keeps its bytes and changes only how its name is spelled, from a
    /// precomposed character to the combining sequence that means the same thing.
    /// A digest keyed on what `readdir` reports has to move; a digest keyed on the
    /// strings the generator emitted has nothing to move it, and the contract is
    /// stated over the second.
    ///
    /// Whether the rename changes what the directory reports is the filesystem's
    /// decision — one that stores names in a fixed normalization form will have
    /// stored the same spelling before and after — so the walk assertion runs only
    /// when the directory actually reports something new. The contract assertion
    /// runs either way, because it is the one that must not depend on the answer.
    #[test]
    #[allow(clippy::disallowed_methods)] // The case renames and re-reads the tree it generated.
    fn respelling_a_name_moves_the_walk_digest_and_not_the_contract_digest() {
        let profile = profile("small");
        let dir = super::scratch::fresh("respelling");
        let manifest = generate(&profile, 5, &dir).expect("generating a scratch tree");

        // Not every non-ASCII name has a second spelling this test can produce —
        // the decomposition table covers the Latin precomposed characters only —
        // so the target is the first document whose name it actually changes.
        let (target, respelled) = non_ascii_documents(&dir)
            .into_iter()
            .find_map(|path| {
                let name = path.file_name()?.to_string_lossy().into_owned();
                let other = decompose(&name);
                if other == name {
                    return None;
                }
                let respelled = path.parent()?.join(other);
                Some((path, respelled))
            })
            .expect("the profile emitted no name the decomposition table can respell");

        let contents = fs::read(&target).expect("reading the document about to be renamed");
        let walked_before = digest::tree(&dir).expect("digesting a scratch tree");
        let names_before = reported_names(&dir);

        fs::rename(&target, &respelled).expect("renaming to the other spelling");

        let names_after = reported_names(&dir);
        let walked_after = digest::tree(&dir).expect("digesting a scratch tree");
        let fresh = generate(&profile, 5, &super::scratch::fresh("respelling-again"))
            .expect("generating a scratch tree");

        assert_eq!(
            fs::read(&respelled).expect("reading the renamed document"),
            contents,
            "the rename changed the file's bytes, so this case is measuring the wrong thing"
        );
        assert_eq!(
            digest::hex(&manifest.tree_digest),
            digest::hex(&fresh.tree_digest),
            "the contract digest disagreed with an untouched generation of the same pair"
        );
        if names_before == names_after {
            // The filesystem folded both spellings onto one stored name, so the
            // walk has nothing to notice. The contract assertion above is the one
            // that mattered, and it held.
            eprintln!("this filesystem reports one spelling for both forms; walk check skipped");
        } else {
            assert_ne!(
                digest::hex(&walked_before),
                digest::hex(&walked_after),
                "the directory reports a different name and the walk digest did not move"
            );
        }
    }

    /// The decomposed spelling of the precomposed characters this crate's name
    /// pool emits. Deliberately a table of exactly those characters rather than a
    /// general normalizer: the crate holds no Unicode tables, and the test needs
    /// only the letters it actually writes.
    fn decompose(name: &str) -> String {
        name.chars()
            .flat_map(|c| match c {
                '\u{fc}' => vec!['u', '\u{308}'],
                '\u{e9}' => vec!['e', '\u{301}'],
                '\u{ef}' => vec!['i', '\u{308}'],
                '\u{f1}' => vec!['n', '\u{303}'],
                '\u{f3}' => vec!['o', '\u{301}'],
                other => vec![other],
            })
            .collect()
    }

    /// Every name the directory tree reports, sorted.
    fn reported_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = super::scratch::walk(dir)
            .iter()
            .map(|entry| entry.name().to_string())
            .collect();
        names.sort();
        names
    }

    /// Generated documents whose file name is not pure ASCII.
    fn non_ascii_documents(dir: &Path) -> Vec<PathBuf> {
        super::scratch::documents(dir)
            .into_iter()
            .filter(|entry| !entry.name().is_ascii())
            .map(|entry| entry.path)
            .collect()
    }

    /// "cafe" followed by U+0301 COMBINING ACUTE ACCENT — the decomposed spelling
    /// of a name a collection would ordinarily write as "café.md".
    const NFD_NAME: &str = "cafe\u{301}.md";
    /// The same name precomposed: a single U+00E9. Character for character equal
    /// to [`NFD_NAME`], byte for byte different.
    const NFC_NAME: &str = "caf\u{e9}.md";
    const NFD_BODY: &[u8] = b"---\ntitle: Decomposed\n---\n";
    const NFC_BODY: &[u8] = b"---\ntitle: Composed\n---\n";

    /// How a name written in one normalization form comes back is the
    /// filesystem's business, and this case records that it is.
    ///
    /// Both spellings of one name are written into an empty directory. Whether the
    /// directory then holds one file or two depends on whether the filesystem
    /// treats the two spellings as one name — and that is a separate question from
    /// whether it stores the bytes it was given, which is why the two cannot be
    /// read off each other. **Neither outcome is asserted** here: the platform
    /// decides, and that is exactly the point. A determinism contract stated over
    /// what a walk reports would inherit that decision, so this crate's contract
    /// is stated over what it emits instead.
    ///
    /// What is asserted is that the phenomenon is real here: the walk reports
    /// names, and reading a name back gives whichever body last landed under it.
    #[test]
    #[allow(clippy::disallowed_methods)] // The case writes both spellings itself and reads them back.
    fn a_name_written_in_one_normalization_form_is_the_filesystems_business() {
        let dir = super::scratch::fresh("normalization-forms");
        fs::create_dir_all(&dir).expect("creating a scratch directory");
        fs::write(dir.join(NFD_NAME), NFD_BODY).expect("writing the decomposed spelling");
        fs::write(dir.join(NFC_NAME), NFC_BODY).expect("writing the composed spelling");

        let names: Vec<String> = fs::read_dir(&dir)
            .expect("reading the scratch directory")
            .map(|entry| {
                entry
                    .expect("reading a directory entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();

        assert!(
            names.len() == 1 || names.len() == 2,
            "expected the filesystem to hold one or two spellings, found {names:?}"
        );
        for name in &names {
            assert!(
                name.starts_with("caf"),
                "an unrelated entry appeared: {name}"
            );
            let bytes = fs::read(dir.join(name)).expect("reading back a written name");
            assert!(
                bytes == NFD_BODY || bytes == NFC_BODY,
                "a written name came back holding something else"
            );
        }
        if names.len() == 1 {
            // The filesystem treated the two spellings as one name, so the second
            // write landed on the first. Which spelling it stored is its own
            // business and is not asserted — only that one write won. This is the
            // case that would break a walk-keyed digest across machines.
            assert_eq!(
                fs::read(dir.join(NFD_NAME)).expect("reading the surviving name"),
                NFC_BODY
            );
        }
    }
}

mod knobs {
    use std::collections::BTreeMap;
    use std::path::Path;

    use norn_fixtures::Profile;

    use super::scratch::with_tree;

    fn profile(name: &str) -> Profile {
        Profile::by_name(name).unwrap_or_else(|| panic!("no profile named `{name}`"))
    }

    /// Occurrences of the inline link lead-in across the whole tree.
    fn inline_link_lead_ins(dir: &Path) -> usize {
        super::scratch::document_texts(dir)
            .iter()
            .map(|text| text.matches("\nRelated: ").count())
            .sum()
    }

    /// The largest number of documents any single directory holds.
    fn fullest_directory(dir: &Path) -> usize {
        let mut per_directory: BTreeMap<String, usize> = BTreeMap::new();
        for document in super::scratch::documents(dir) {
            *per_directory
                .entry(document.parent().to_string())
                .or_insert(0) += 1;
        }
        per_directory.values().copied().max().unwrap_or(0)
    }

    /// Where a document's links sit is what this knob decides, and a probe reading
    /// raw bytes cannot name the difference without learning the generator's own
    /// heading text. Turned directly: at zero every document places its links
    /// inline, at a thousand none does.
    #[test]
    fn the_trailing_list_share_decides_where_links_sit() {
        let base = profile("small");

        let mut always = base;
        always.links.trailing_list_per_mille = 1000;
        let gathered = with_tree("knob-trailing-all", &always, 3, |dir, manifest| {
            assert!(manifest.links > 0, "the sample emitted no links");
            inline_link_lead_ins(dir)
        });

        let mut never = base;
        never.links.trailing_list_per_mille = 0;
        let inline = with_tree("knob-trailing-none", &never, 3, |dir, _| {
            inline_link_lead_ins(dir)
        });

        assert_eq!(
            gathered, 0,
            "every link should be gathered into a trailing list at 1000 per mille"
        );
        assert!(
            inline > 0,
            "no link was placed inline at 0 per mille, so the knob is not being read"
        );
    }

    /// Directories holding no documents are the walk cost a graph gains nothing
    /// from. They are indistinguishable in a probe statistic from directories that
    /// merely ended up empty, so the knob is turned directly: each requested entry
    /// creates at least one directory that would not otherwise exist.
    #[test]
    fn document_free_directories_are_created_because_the_knob_asks() {
        let base = profile("small");
        let requested = base.clutter.empty_dirs;
        assert!(requested > 0, "the sample profile asks for none");

        let with = with_tree("knob-empty-dirs-on", &base, 5, |_, manifest| {
            manifest.directories
        });

        let mut without = base;
        without.clutter.empty_dirs = 0;
        let bare = with_tree("knob-empty-dirs-off", &without, 5, |_, manifest| {
            manifest.directories
        });

        assert!(
            with >= bare + requested,
            "asking for {requested} document-free directories added {} of them",
            with.saturating_sub(bare)
        );
    }

    /// Placement skew crowds the earlier directories. The envelope constrains how
    /// many documents a directory holds on average; the crowding itself is a
    /// property of the distribution's tail, which an average cannot see.
    #[test]
    fn placement_skew_crowds_the_fullest_directory() {
        let base = profile("small");

        let mut uniform = base;
        uniform.dirs.placement_skew = 0;
        let spread = with_tree("knob-skew-none", &uniform, 7, |dir, _| {
            fullest_directory(dir)
        });

        let mut crowded = base;
        crowded.dirs.placement_skew = 4;
        let concentrated = with_tree("knob-skew-high", &crowded, 7, |dir, _| {
            fullest_directory(dir)
        });

        assert!(
            concentrated > spread,
            "skew 4 filled its fullest directory with {concentrated} documents \
             against {spread} at skew 0, so the knob is not being read"
        );
    }
}

mod preconditions {
    use std::fs;

    use norn_fixtures::{Profile, SENTINEL_CONTENT, SENTINEL_FILE, generate};

    use super::scratch::fresh;

    fn tiny() -> Profile {
        Profile::by_name("tiny").expect("tiny profile")
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Builds and inspects targets handed to the generator.
    fn absent_and_empty_targets_succeed_and_write_the_declared_sentinel() {
        let absent = fresh("pre-absent");
        generate(&tiny(), 1, &absent).expect("generating into an absent directory");
        assert!(absent.join(SENTINEL_FILE).is_file());
        let bytes = fs::read(absent.join(SENTINEL_FILE)).expect("reading the sentinel");
        assert_eq!(bytes, SENTINEL_CONTENT.as_bytes());

        let empty = fresh("pre-empty");
        fs::create_dir_all(&empty).expect("creating an empty target");
        generate(&tiny(), 1, &empty).expect("generating into an empty directory");
        assert!(empty.join(SENTINEL_FILE).is_file());
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Seeds targets handed to the generator.
    fn populated_directory_and_file_targets_are_refused_untouched() {
        let populated = fresh("pre-populated");
        fs::create_dir_all(&populated).expect("creating a target");
        fs::write(
            populated.join("already-here.md"),
            b"---\ntitle: Prior\n---\n",
        )
        .expect("seeding a target");
        let error =
            generate(&tiny(), 1, &populated).expect_err("a populated target must be refused");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(
            populated.join("already-here.md").is_file(),
            "the refusal removed a file it did not write"
        );

        let file = fresh("pre-file");
        fs::write(&file, b"not a directory").expect("creating a file target");
        let error = generate(&tiny(), 1, &file).expect_err("a file target must be refused");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    }
}
