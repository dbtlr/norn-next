//! Route once without installing process-wide signal handlers. The caller owns
//! the signal mask until the selected command is known. Loom's default source
//! installs permanent handlers even for a run that only parses host arguments.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use loomcli_core::{
    Child, Env, ExitCode, InputStream, Libc, OutputStream, ProcessFields, ProcessHandle,
    ProcessSignal, ProcessTerminal, ReleaseFacts, RunOptions, SignalEvent, SignalListener,
    SignalSource, SpawnRequest, process_handle,
};

/// A bare invocation shows the same full help as an explicit request.
pub fn options() -> RunOptions {
    let mut fields = ProcessFields::new();
    if std::env::args_os().len() == 1 {
        fields = fields.argv(["--help"]);
    }
    RunOptions::new().process(Arc::new(Embedded(process_handle(fields))))
}

/// The real process with `argv` in place of its own words, for a run whose
/// words an earlier run of the same grammar arranged.
pub fn options_with_argv(argv: Vec<OsString>) -> RunOptions {
    RunOptions::new().process(Arc::new(Embedded(process_handle(
        ProcessFields::new().argv(argv),
    ))))
}

struct Embedded(Arc<dyn ProcessHandle>);
struct ExternalSignals;

impl SignalSource for ExternalSignals {
    fn on(&self, _: SignalEvent, _: SignalListener) -> u64 {
        0
    }
    fn off(&self, _: u64) {}
    fn raise(&self, _: ProcessSignal) {}
    fn terminal(&self) -> Option<Arc<dyn InputStream>> {
        None
    }
}

// ProcessFields can replace individual streams but cannot replace signals.
// Forward the real process facts unchanged, including native argument bytes.
macro_rules! forward {
    ($($name:ident -> $ty:ty),* $(,)?) => {
        $(fn $name(&self) -> $ty { self.0.$name() })*
    };
}

impl ProcessHandle for Embedded {
    forward!(
        argv -> Vec<OsString>,
        program -> Vec<String>,
        env -> Env,
        cwd -> io::Result<PathBuf>,
        home -> PathBuf,
        tmpdir -> PathBuf,
        platform -> String,
        arch -> String,
        libc -> Option<Libc>,
        uid -> Option<u32>,
        time_zone -> String,
        release -> ReleaseFacts,
        stdin -> Arc<dyn InputStream>,
        stdout -> Arc<dyn OutputStream>,
        stderr -> Arc<dyn OutputStream>,
        terminal -> Arc<dyn ProcessTerminal>,
    );

    fn signals(&self) -> Arc<dyn SignalSource> {
        Arc::new(ExternalSignals)
    }
    fn spawn(&self, request: SpawnRequest) -> Child {
        self.0.spawn(request)
    }
    fn set_exit_code(&self, code: ExitCode) {
        self.0.set_exit_code(code)
    }
}
