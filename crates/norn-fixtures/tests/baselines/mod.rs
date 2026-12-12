//! The authored baselines the memory suite asserts against.
//!
//! **Every value here is authored, and it moves only by a reviewed edit.**
//! That is the same discipline `probe::CALIBRATION` holds for tree shape,
//! applied to runtime cost: the file is the trend's whole memory, so a
//! measurement that drifts fails rather than quietly redefining what normal
//! is. There is no history to fetch and no store to consult — a number moves
//! when somebody changes it in a diff, with the grounds beside it.
//!
//! # Where the readings come from
//!
//! Every band below is the pinned toolchain's unoptimized build, peak resident
//! set as the kernel accounted it to the generator process. Repeated local
//! readings cover **linux-arm64** under docker and **macos-arm64** natively;
//! the first `ubuntu-latest` **x86_64-glibc** run measured the `realistic`
//! profile at 3.50–3.62 MiB with a 1.20 flatness ratio. Later,
//! on `ubuntu-latest` **x86_64-glibc**, `full memory invariant` runs 41323116407,
//! 41324737076 and 41329840687 at PR #423 head 5dd80988b read the gate peak
//! at 3.77, 3.54 and 3.60 MiB, and the pair at 3.00 against 3.76 MiB (1.25),
//! 2.80 against 3.54 (1.26), and 2.89 against 3.53 (1.21), respectively.
//!
//! # Platform scope
//!
//! **Every band below gates on `ubuntu-latest` x86_64-glibc, and nowhere else.**

use std::time::Duration;

/// Peak resident set the `realistic` profile's generation must stay under.
///
/// Observed over 8 runs per architecture: **2.79–3.11 MiB on linux-arm64** and
/// **3.7–4.2 MiB on macos-arm64**. The ceiling sits at roughly twice the higher
/// band's top so the bar does not flake while still forbidding a generation
/// whose cost is the tree's total bytes.
pub const GATE_PEAK_RSS_CEILING_BYTES: u64 = 8 * 1024 * 1024;

/// How much of the `ambiguous` profile's peak the `realistic` profile's peak
/// may reach, per mille.
///
/// `ambiguous` emits 300 documents and 129 KiB of clutter; `realistic` emits
/// 2000 and 4.34 MiB — a 35x spread in the bytes a tree-shaped cost would be
/// a function of. Observed ratios are **1.18–1.40 on linux-arm64 and
/// 1.29–1.57 on macos-arm64**; the bar is 2.0.
pub const GATE_PAIR_PEAK_RSS_PER_MILLE: u64 = 2_000;

/// Child-process deadline for a single fixture generation run.
pub const GENERATION_DEADLINE: Duration = Duration::from_secs(180);

/// How a reading is rendered and where it is recorded is the harness's.
pub use norn_testkit::readings::{mebibytes, multiple, per_mille, record};
