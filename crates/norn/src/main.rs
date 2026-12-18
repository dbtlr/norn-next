//! The composition root: the one shipped artifact.
//!
//! Its whole job is to wire the serving side and the client side together —
//! see the crate map in `docs/architecture.md`. `norn-client` parses argv; a
//! `serve` command is handed to `norn-serve`'s entry, which runs the host
//! process in this process. The two crates share no edge, so the parsed
//! arguments cross here, field by field. The build facts the build script
//! captured are handed to the sides that report them.

use std::process::ExitCode;

/// What `build.rs` recorded about this binary: the hello's identity, and the
/// version, source and target `norn --version` reports.
const BUILD: norn_client::Build = norn_client::Build {
    identity: env!("NORN_BUILD_IDENTITY"),
    version: env!("NORN_BUILD_VERSION"),
    commit: env!("NORN_SOURCE_COMMIT"),
    dirty: matches!(env!("NORN_SOURCE_DIRTY").as_bytes(), b"true"),
    target: env!("NORN_BUILD_TARGET"),
};

fn main() -> ExitCode {
    norn_serve::run(BUILD.identity, |restore| {
        // The check entry: `serve --check` runs the serving side's startup
        // validation in this process and renders the typed report it returns.
        let check: norn_client::CheckEntry =
            std::sync::Arc::new(|args: &norn_client::CheckArgs| {
                norn_serve::check(
                    BUILD.identity,
                    &norn_serve::Serve {
                        port: args.port,
                        config: args.config.clone(),
                        launch: norn_serve::Launch::Explicit,
                    },
                )
            });
        let serve = norn_client::run(BUILD, restore, check)?;
        Ok(norn_serve::Serve {
            port: serve.port,
            config: serve.config,
            launch: if serve.auto_launched {
                norn_serve::Launch::Auto
            } else {
                norn_serve::Launch::Explicit
            },
        })
    })
}
