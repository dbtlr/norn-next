//! `-V` and `--version`: what this binary is, read from the binary alone.
//!
//! The report names the version, the full source commit and whether its tree
//! was dirty, the target, the compiled channel with the app directory and
//! default port it selects, and the identity the hello carries. Every fact is
//! fixed at compile time, so the report reads no settings, no machine-local
//! state and no host: an installation too broken to reach a host still says
//! which bytes it holds, and the release driver checks a candidate's receipt
//! against it.
//!
//! It is a Loom control option, like `--help`: its middleware renders the
//! report and returns without running the rest of the chain, so no command
//! action, and no dial, follows.

use loomcli_core::{Activation, Inputs, MiddlewareContext, Next, Plugin, View};
use norn_config::Channel;
use norn_config::machine::default_endpoint;
use norn_console::{literal, record};
use serde::Serialize;

/// What the bin's build script recorded about this binary (`crates/norn/build.rs`).
#[derive(Clone, Copy, Debug)]
pub struct Build {
    /// `<version>+<short commit>[-dirty]` or `<version>+unknown`: the v1
    /// hello's build identity.
    pub identity: &'static str,
    /// The release version, or the development `0.0.0`.
    pub version: &'static str,
    /// The full source commit, or `unknown`.
    pub commit: &'static str,
    /// Whether the work tree had changes when the binary was built.
    pub dirty: bool,
    /// The target triple the binary was compiled for.
    pub target: &'static str,
}

/// The variable a `test-roots` build takes its hello identity from.
#[cfg(feature = "test-roots")]
pub const TEST_BUILD_IDENTITY: &str = "NORN_TEST_BUILD_IDENTITY";

impl Build {
    /// The facts this process runs as: the compiled ones.
    ///
    /// A build with the `test-roots` feature, which only test builds turn on
    /// and the release driver refuses, takes its identity from
    /// `NORN_TEST_BUILD_IDENTITY` where that is set. The installer suite's
    /// disposable releases carry a small script that runs the test build as
    /// the release their manifest names, so `norn install` can be shown to
    /// check and prepare with the staged release rather than with itself.
    #[must_use]
    pub fn reported(self) -> Build {
        #[cfg(feature = "test-roots")]
        if let Some(identity) = std::env::var_os(TEST_BUILD_IDENTITY) {
            // Leaked once per process: every side holds the identity for the
            // process's whole life, as it holds the compiled one.
            let identity: &'static str =
                Box::leak(identity.to_string_lossy().into_owned().into_boxed_str());
            return Build { identity, ..self };
        }
        self
    }
}

/// The report, in the field order its JSON form keeps.
#[derive(Clone, Debug, Serialize)]
struct Report {
    name: &'static str,
    version: &'static str,
    commit: &'static str,
    dirty: bool,
    target: &'static str,
    channel: &'static str,
    app_directory: &'static str,
    default_port: u16,
    identity: &'static str,
}

impl Report {
    fn of(build: Build) -> Report {
        let channel = Channel::COMPILED;
        Report {
            name: "norn",
            version: build.version,
            commit: build.commit,
            dirty: build.dirty,
            target: build.target,
            channel: match channel {
                Channel::Dev => "dev",
                Channel::Live => "live",
            },
            app_directory: channel.app_directory(),
            default_port: default_endpoint().port(),
            identity: build.identity,
        }
    }
}

#[derive(Inputs)]
pub(crate) struct VersionOptions {
    /// Print this binary's version, commit, target and channel.
    #[option(short = 'V', control)]
    version: bool,
}

/// The plugin that answers `-V` and `--version` before any command runs.
pub(crate) fn plugin(build: Build) -> Plugin<VersionOptions> {
    Plugin::new("norn/version")
        .options::<VersionOptions>()
        .middleware(
            Activation::options(["version"]),
            move |context: MiddlewareContext<VersionOptions>, _next: Next| {
                let report = Report::of(build);
                async move {
                    match context.media_type().as_deref() {
                        Some("application/json") => {
                            context.out.render(&report, &machine(true)).await
                        }
                        Some("application/jsonl") => {
                            context.out.render(&report, &machine(false)).await
                        }
                        _ => context.out.render(&report, &human()).await,
                    }
                }
            },
        )
}

/// The report as one JSON document, indented when `pretty`, or one line.
fn machine(pretty: bool) -> View<Report> {
    let media_type = if pretty {
        "application/json"
    } else {
        "application/jsonl"
    };
    View::new(move |report: &Report, context| {
        let text = if pretty {
            serde_json::to_string_pretty(report)
        } else {
            serde_json::to_string(report)
        }
        .expect("the version report serializes");
        // JSON escapes every control character inside a string, so only
        // markup needs quoting; the pretty form's own line breaks stay.
        format!("{}\n", context.style.escape(&text))
    })
    .media_type(media_type)
}

/// `norn <version>` on its own line, then one labelled row per fact.
fn human() -> View<Report> {
    View::new(|report: &Report, context| {
        let commit = if report.dirty {
            format!("{} (dirty)", report.commit)
        } else {
            report.commit.to_owned()
        };
        let rows = [
            ("commit", literal(&commit)),
            ("target", literal(report.target)),
            ("channel", literal(report.channel)),
            ("app directory", literal(report.app_directory)),
            ("default port", report.default_port.to_string()),
            ("identity", literal(report.identity)),
        ];
        let line = format!(
            "{} {}\n",
            context.style.highlight().bold().apply(report.name),
            context.style.primary().apply(&literal(report.version)),
        );
        Ok::<_, loomcli_core::Error>(line + &record("commit", &rows, context)?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_states_the_compiled_channel_and_its_defaults() {
        let report = Report::of(Build {
            identity: "1.2.3+0123abcd",
            version: "1.2.3",
            commit: "0123abcd0123abcd0123abcd0123abcd0123abcd",
            dirty: false,
            target: "x86_64-unknown-linux-musl",
        });
        assert_eq!(report.app_directory, Channel::COMPILED.app_directory());
        assert_eq!(report.default_port, default_endpoint().port());
        // The channel is `norn-config`'s compiled one, never a second reading.
        assert_eq!(
            report.channel,
            match Channel::COMPILED {
                Channel::Dev => "dev",
                Channel::Live => "live",
            }
        );
        let json = serde_json::to_value(&report).unwrap();
        let keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys.len(),
            9,
            "name, version, commit, dirty, target, channel, app_directory, default_port, identity"
        );
    }
}
