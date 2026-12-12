//! Reproducibility, model identity, seam contract, and manifest isolation for
//! `norn-embed`.
//!
//! **A digest that no longer matches is not a test to update.** It says the
//! stub computes something different from what it computed before, and vectors
//! already stored under the model version above describe the old function. The
//! fix is a new model version, and the new digests belong to it.

use std::error::Error;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::thread;

use norn_embed::{EmbedError, Embedder, Embedding, Model, StubEmbedder};

/// A vector's bytes, hashed. Explicitly little-endian so the digest says
/// nothing about machine byte order.
fn digest(values: &[f32]) -> String {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut state = OFFSET_BASIS;
    for byte in values.iter().flat_map(|value| value.to_le_bytes()) {
        state = (state ^ u64::from(byte)).wrapping_mul(PRIME);
    }
    format!("{state:016x}")
}

fn embed(text: &str) -> Vec<f32> {
    StubEmbedder::new()
        .embed(text)
        .expect("the stub refuses nothing")
        .values()
        .to_vec()
}

fn stub(id: &str, version: &str) -> StubEmbedder {
    StubEmbedder::with_model(
        Model::new(id, version),
        NonZeroUsize::new(32).expect("32 is not zero"),
    )
    .expect("an id of its own is free at every width")
}

fn embed_with(embedder: &StubEmbedder, text: &str) -> Embedding {
    embedder.embed(text).expect("the stub refuses nothing")
}

/// The texts the digests below are pinned over, each with the digest of the
/// vector the pinned stub produces for it.
const PINNED: &[(&str, &str)] = &[
    ("", "f92825ee9aa66d88"),
    ("the quick brown fox", "07879a769f1a30b6"),
    ("The Quick Brown Fox", "07879a769f1a30b6"),
    (
        "# A heading\n\nA paragraph with [[a wikilink]] and a #tag.\n",
        "49c0a983f1ab85bd",
    ),
    ("naïve — с кириллицей 🌍", "b16dbad303cce1e1"),
];

/// Inputs chosen to break a tokenizer: nothing to tokenize, separators only,
/// bytes outside ASCII, a byte no text editor writes on purpose, and bodies
/// large enough that accumulation order or capacity limits would show.
fn adversarial_inputs() -> Vec<String> {
    vec![
        String::new(),
        " ".to_string(),
        "\u{0}\u{1}\u{7f}".to_string(),
        "-—·/\\|,.;:!?".to_string(),
        "\r\n\r\n".to_string(),
        "🌍🌎🌏".to_string(),
        "с кириллицей и с ударением: naïve".to_string(),
        "a".repeat(100_000),
        "word ".repeat(50_000),
        "x".repeat(1_000_000),
    ]
}

// § Determinism and stub properties.

#[test]
fn the_stub_pins_the_vector_it_produces_and_keeps_identity_and_repeatability() {
    let one = StubEmbedder::new();
    let another = StubEmbedder::new();
    assert_eq!(one.model(), &Model::new("stub", "2"));
    assert_eq!(one.dimensions().get(), 64);

    for (text, expected) in PINNED {
        let first = one.embed(text).expect("the stub refuses nothing");
        let second = one.embed(text).expect("the stub refuses nothing");
        let third = another.embed(text).expect("the stub refuses nothing");
        assert_eq!(first, second, "one embedder answered {text:?} two ways");
        assert_eq!(first, third, "two embedders answered {text:?} two ways");
        assert_eq!(first.values().len(), 64);
        assert_eq!(
            &digest(first.values()),
            expected,
            "the vector for {text:?} moved. Vectors already derived under \
             {}/{} describe the function this one replaced: the change needs a \
             new model version, not a new digest. Got {:?}",
            StubEmbedder::ID,
            StubEmbedder::VERSION,
            first.values(),
        );
    }
}

#[test]
fn bag_of_words_case_folding_and_low_bit_separation() {
    // ASCII case is folded.
    assert_eq!(
        embed("the quick brown fox"),
        embed("The Quick Brown Fox"),
        "ASCII case is folded, which is why two of the pins above agree"
    );
    // Word order does not matter; repetition does.
    assert_eq!(
        embed("alpha beta"),
        embed("beta alpha"),
        "a bag of words does not see order"
    );
    assert_ne!(
        embed("alpha beta"),
        embed("alpha beta beta"),
        "a bag of words does see how often a word appears"
    );
    // Reducing a hash by the width keeps only its low bits; without a finalizer,
    // digits and letters 0x40 above them would collide into one bucket.
    assert_ne!(
        embed("release 1 note 2 build 3"),
        embed("release q note r build s"),
        "digits and the letters 0x40 above them landed in one bucket, so the \
         stub read two unrelated texts as the same bag of words"
    );
}

#[test]
fn the_stub_is_total_and_every_vector_has_unit_length() {
    let stub = StubEmbedder::new();
    for text in adversarial_inputs() {
        let embedding = stub.embed(&text).unwrap_or_else(|e| {
            panic!("the stub refused a {}-byte input: {e}", text.len());
        });
        let length: f32 = embedding
            .values()
            .iter()
            .map(|value| value * value)
            .sum::<f32>()
            .sqrt();
        assert!(
            (length - 1.0).abs() < 1e-5,
            "the vector for a {}-byte input has length {length}, not 1",
            text.len()
        );
    }
}

#[test]
fn concurrent_callers_get_the_same_vector_through_the_trait_object() {
    let embedder: Arc<dyn Embedder> = Arc::new(StubEmbedder::new());
    let expected = embedder
        .embed("shared document")
        .expect("the stub refuses nothing");

    let workers: Vec<_> = (0..8)
        .map(|_| {
            let embedder = Arc::clone(&embedder);
            thread::spawn(move || {
                let embedding = embedder
                    .embed("shared document")
                    .expect("the stub refuses nothing");
                assert_eq!(embedding.model(), embedder.model());
                assert_eq!(embedding.dimensions(), embedder.dimensions().get());
                embedding
            })
        })
        .collect();

    for worker in workers {
        assert_eq!(
            worker.join().expect("a worker panicked"),
            expected,
            "a concurrent caller saw a different vector"
        );
    }
}

// § Model identity and widths.

#[test]
fn model_identity_is_attached_length_prefixed_and_selects_the_function() {
    const TEXT: &str = "the same words, whichever model reads them";

    let embedder = stub("some-model", "3");
    let embedding = embed_with(&embedder, TEXT);
    assert_eq!(embedding.model(), embedder.model());
    assert_eq!(embedding.model().id(), "some-model");
    assert_eq!(embedding.model().version(), "3");
    assert_eq!(Model::new("a-model", "2").to_string(), "a-model/2");

    // Version change, id change, and concatenation boundary all move the vector.
    assert_ne!(
        embed_with(&stub("a-model", "1"), TEXT).values(),
        embed_with(&stub("a-model", "2"), TEXT).values(),
        "a version change must move the vector"
    );
    assert_ne!(
        embed_with(&stub("one-model", "1"), TEXT).values(),
        embed_with(&stub("another-model", "1"), TEXT).values(),
        "an id change must move the vector"
    );
    assert_ne!(
        embed_with(&stub("a", "bc"), TEXT).values(),
        embed_with(&stub("ab", "c"), TEXT).values(),
        "identity parts are length-prefixed so concatenations cannot collide"
    );
}

#[test]
fn width_is_reflected_in_embeddings_and_pinned_id_is_held_to_one_width() {
    const TEXT: &str = "the same words, whichever model reads them";
    let width = |n: usize| NonZeroUsize::new(n).expect("the widths tested are not zero");

    for w in [1usize, 2, 7, 32, 384] {
        let embedder = StubEmbedder::with_model(Model::new("width", "1"), width(w))
            .expect("an id of its own is free at every width");
        let embedding = embed_with(&embedder, TEXT);
        assert_eq!(embedder.dimensions().get(), w);
        assert_eq!(embedding.dimensions(), w);
        assert_eq!(embedding.values().len(), w);
    }

    assert!(
        StubEmbedder::with_model(
            Model::new(StubEmbedder::ID, StubEmbedder::VERSION),
            width(8)
        )
        .is_none(),
        "two widths under one pinned `(model id, version)` key must be refused"
    );
    assert!(StubEmbedder::with_model(Model::new("a-model", "1"), width(8)).is_some());
}

// § Seam refusal shape.

#[test]
fn a_refusal_is_read_from_its_shape_and_not_from_its_message() {
    let model = Model::new("a-model", "7");
    let refusal = EmbedError::runtime(model.clone(), "the session did not return");

    assert_eq!(refusal.model(), &model);
    match &refusal {
        EmbedError::Runtime { model: named, .. } => assert_eq!(named, &model),
        _ => panic!("a refusal carried no model"),
    }

    let rendered = refusal.to_string();
    assert!(
        rendered.contains("a-model/7"),
        "a refusal renders the model it came from: {rendered}"
    );
    let as_error: &dyn Error = &refusal;
    assert_eq!(as_error.to_string(), rendered);
}

// § Heavy-dependency isolation, asserted against the crate manifest.

#[test]
fn manifest_isolates_default_build_from_third_party_and_local_dependencies() {
    let manifest: toml::Table = include_str!("../Cargo.toml")
        .parse()
        .expect("the manifest is TOML");

    let mut tables = Vec::new();
    for kind in ["dependencies", "build-dependencies"] {
        if let Some(table) = manifest.get(kind).and_then(toml::Value::as_table) {
            tables.push((format!("[{kind}]"), table.clone()));
        }
    }
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for (target, section) in targets {
            let Some(section) = section.as_table() else {
                continue;
            };
            for kind in ["dependencies", "build-dependencies"] {
                if let Some(table) = section.get(kind).and_then(toml::Value::as_table) {
                    tables.push((format!("[target.{target}.{kind}]"), table.clone()));
                }
            }
        }
    }

    for (where_it_sits, table) in &tables {
        for (name, spec) in table {
            let optional = spec
                .as_table()
                .and_then(|s| s.get("optional"))
                .and_then(toml::Value::as_bool)
                .unwrap_or(false);
            assert!(
                optional,
                "`{name}` in {where_it_sits} is not `optional = true`"
            );
            let local = spec.as_table().is_some_and(|s| s.contains_key("path"));
            assert!(
                !local,
                "`{name}` in {where_it_sits} names a local crate; norn-embed must remain blind"
            );
        }
    }

    if let Some(default) = manifest
        .get("features")
        .and_then(toml::Value::as_table)
        .and_then(|f| f.get("default"))
    {
        let enabled = default.as_array().expect("`default` is a list of features");
        assert!(
            enabled.is_empty(),
            "the default feature set turns on {enabled:?}"
        );
    }
}
