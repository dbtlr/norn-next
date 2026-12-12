//! Workflow step reader for `scripts/gate.sh` (`norn-gate-steps`).
//!
//! Parses a GitHub Actions workflow YAML document and returns the `run:` steps
//! of its Linux (`ubuntu-*`) jobs in file order with layered `env` maps and
//! each job's `timeout-minutes` as the guard its steps share.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_yaml::Value;

const RUNNER_FILES: [&str; 5] = [
    "GITHUB_ENV",
    "GITHUB_PATH",
    "GITHUB_OUTPUT",
    "GITHUB_STATE",
    "GITHUB_STEP_SUMMARY",
];

/// The `timeout-minutes` GitHub gives a job that sets none.
pub const DEFAULT_GUARD_MINUTES: u64 = 360;

/// One `run:` step of a Linux job, as a local gate executes it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GateStep {
    /// The job's key under `jobs`, which a caller selects a job by.
    pub job: String,
    /// The job's display `name`, or its key where it has none.
    pub job_name: String,
    /// The step's `name`, or the first line of its command where it has none.
    pub name: String,
    /// The workflow's, the job's and the step's `env`, the nearer winning.
    pub env: BTreeMap<String, String>,
    /// The job's `timeout-minutes` in whole seconds: how long all of the
    /// job's steps together may run before CI cancels the job.
    pub guard_seconds: u64,
    /// The parsed value of `run`, which may span several lines.
    pub command: String,
}

/// The guard of `job` in whole seconds, rounded up so a local run never stops
/// a job before CI would.
fn guard_seconds(job: &Value, key: &str) -> Result<u64, String> {
    let refused = || {
        format!(
            "job `{key}`'s `timeout-minutes` is not a positive number, so a local run \
             cannot hold the job to it"
        )
    };
    let seconds = match job.get("timeout-minutes") {
        None => return Ok(DEFAULT_GUARD_MINUTES * 60),
        Some(Value::Number(minutes)) => minutes.as_f64().map(|minutes| minutes * 60.0),
        Some(_) => None,
    };
    let guard = seconds
        .filter(|seconds| *seconds > 0.0)
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .ok_or_else(refused)?;
    Ok(guard.as_secs() + u64::from(guard.subsec_nanos() > 0))
}

fn layered(
    outer: Option<&BTreeMap<String, String>>,
    inner: Option<&Value>,
) -> Option<BTreeMap<String, String>> {
    let mut env = outer?.clone();
    let Some(inner) = inner else {
        return Some(env);
    };
    for (key, value) in inner.as_mapping()? {
        let value = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            _ => return None,
        };
        env.insert(key.as_str()?.to_string(), value);
    }
    Some(env)
}

/// The `run:` steps of every Linux job in `workflow`, in file order.
///
/// A job is Linux when its `runs-on` is a string beginning `ubuntu-`. A step
/// with no `run` (a `uses:` step) is skipped. Constructs a local runner cannot
/// honor (`if`, `continue-on-error`, `working-directory`, `shell`, `container`,
/// `services`, `strategy`, `needs`, `defaults.run`, `${{ }}` expressions,
/// runner files, a step's own `timeout-minutes`, or a job's that is not a
/// positive number) return an error rather than running differently from CI.
pub fn linux_run_steps(workflow: &str) -> Result<Vec<GateStep>, String> {
    let document: Value =
        serde_yaml::from_str(workflow).map_err(|e| format!("not a YAML document: {e}"))?;
    let workflow_env = layered(Some(&BTreeMap::new()), document.get("env"))
        .ok_or_else(|| "the workflow's `env` cannot be read whole".to_string())?;
    if document
        .get("defaults")
        .is_some_and(|d| d.get("run").is_some())
    {
        return Err(
            "the workflow's `defaults.run` sets a shell or directory a local run cannot honor"
                .to_string(),
        );
    }
    let Some(jobs) = document.get("jobs") else {
        return Ok(Vec::new());
    };
    let jobs = jobs
        .as_mapping()
        .ok_or_else(|| "`jobs` is not a mapping".to_string())?;
    let mut steps = Vec::new();
    for (key, job) in jobs {
        let key = key.as_str().unwrap_or("?");
        if !job.is_mapping() {
            return Err(format!("job `{key}` is not a mapping"));
        }
        let runner = match job.get("runs-on") {
            Some(Value::String(runner)) if !runner.contains("${{") => runner,
            Some(_) => return Err(format!("job `{key}`'s `runs-on` is not a plain string")),
            None => return Err(format!("job `{key}` names no `runs-on`")),
        };
        if !runner.starts_with("ubuntu-") {
            continue;
        }
        for unhonored in [
            "if",
            "continue-on-error",
            "container",
            "services",
            "strategy",
            "needs",
        ] {
            if job.get(unhonored).is_some() {
                return Err(format!(
                    "job `{key}` holds `{unhonored}`, which a local run cannot honor"
                ));
            }
        }
        if job.get("defaults").is_some_and(|d| d.get("run").is_some()) {
            return Err(format!(
                "job `{key}` holds `defaults.run`, which a local run cannot honor"
            ));
        }
        let job_name = job.get("name").and_then(Value::as_str).unwrap_or(key);
        let guard_seconds = guard_seconds(job, key)?;
        let job_env = layered(Some(&workflow_env), job.get("env"))
            .ok_or_else(|| format!("job `{key}`'s `env` cannot be read whole"))?;
        let Some(declared) = job.get("steps") else {
            continue;
        };
        let declared = declared
            .as_sequence()
            .ok_or_else(|| format!("job `{key}`'s `steps` is not a sequence"))?;
        for step in declared {
            if !step.is_mapping() {
                return Err(format!("a step of job `{key}` is not a mapping"));
            }
            let command = match step.get("run") {
                None => continue,
                Some(Value::String(command)) => command.as_str(),
                Some(_) => {
                    return Err(format!(
                        "a step of job `{key}` has a `run` that is not a string"
                    ));
                }
            };
            let name = step.get("name").and_then(Value::as_str).map_or_else(
                || command.lines().next().unwrap_or_default().to_string(),
                str::to_string,
            );
            let at = format!("step `{name}` of job `{key}`");
            for unhonored in [
                "if",
                "continue-on-error",
                "working-directory",
                "shell",
                "timeout-minutes",
            ] {
                if step.get(unhonored).is_some() {
                    return Err(format!(
                        "{at} holds `{unhonored}`, which a local run cannot honor"
                    ));
                }
            }
            let env = layered(Some(&job_env), step.get("env"))
                .ok_or_else(|| format!("{at} has an `env` that cannot be read whole"))?;
            if command.contains("${{") || env.values().any(|value| value.contains("${{")) {
                return Err(format!(
                    "{at} holds an expression, which a local run cannot expand"
                ));
            }
            if let Some(file) = RUNNER_FILES.iter().find(|file| command.contains(**file)) {
                return Err(format!(
                    "{at} names `{file}`, a runner file a local run cannot honor"
                ));
            }
            steps.push(GateStep {
                job: key.to_string(),
                job_name: job_name.to_string(),
                name,
                env,
                guard_seconds,
                command: command.to_string(),
            });
        }
    }
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_GUARD_MINUTES, GateStep, linux_run_steps};
    use std::collections::BTreeMap;

    #[test]
    fn linux_run_steps_reads_layered_env_and_skips_macos_and_uses() {
        let yaml = r#"
env:
  A: from-workflow
  B: from-workflow
jobs:
  mac:
    runs-on: macos-15
    steps:
      - run: echo mac
  linux:
    name: Build
    runs-on: ubuntu-latest
    env:
      B: from-job
    steps:
      - uses: actions/checkout@v7
      - name: Test
        env:
          C: from-step
        run: cargo test
"#;
        let steps = linux_run_steps(yaml).expect("valid workflow");
        assert_eq!(
            steps,
            vec![GateStep {
                job: "linux".into(),
                job_name: "Build".into(),
                name: "Test".into(),
                env: BTreeMap::from([
                    ("A".into(), "from-workflow".into()),
                    ("B".into(), "from-job".into()),
                    ("C".into(), "from-step".into()),
                ]),
                guard_seconds: DEFAULT_GUARD_MINUTES * 60,
                command: "cargo test".into(),
            }]
        );
    }

    fn job_with(lines: &str) -> String {
        format!(
            "jobs:\n  j:\n    runs-on: ubuntu-latest\n{lines}    steps:\n      - run: echo hi\n"
        )
    }

    #[test]
    fn a_jobs_timeout_minutes_is_its_steps_guard_in_whole_seconds() {
        for (timeout, seconds) in [
            ("", 360 * 60),
            ("    timeout-minutes: 30\n", 1800),
            // A fraction of a second rounds up: the gate never stops a job
            // before CI would.
            ("    timeout-minutes: 0.01\n", 1),
            ("    timeout-minutes: 1.5\n", 90),
        ] {
            let steps = linux_run_steps(&job_with(timeout)).expect("a readable guard");
            assert_eq!(steps[0].guard_seconds, seconds, "for {timeout:?}");
        }
    }

    #[test]
    fn a_timeout_the_gate_cannot_hold_a_job_to_is_refused() {
        for timeout in [
            "    timeout-minutes: 0\n",
            "    timeout-minutes: -5\n",
            "    timeout-minutes: .nan\n",
            "    timeout-minutes: .inf\n",
            "    timeout-minutes: thirty\n",
            "    timeout-minutes: ${{ vars.GUARD }}\n",
        ] {
            let refused = linux_run_steps(&job_with(timeout)).expect_err("must refuse");
            assert!(
                refused.contains("timeout-minutes"),
                "{timeout:?}: {refused}"
            );
        }
        // A step's own timeout is a second deadline the gate does not hold.
        let step = "jobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n      - timeout-minutes: 5\n        run: echo hi\n";
        let refused = linux_run_steps(step).expect_err("must refuse");
        assert!(refused.contains("timeout-minutes"), "{refused}");
    }

    #[test]
    fn linux_run_steps_refuses_unhonored_constructs_and_reads_ci_yml() {
        for bad in [
            "jobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n      - if: always()\n        run: echo hi\n",
            "jobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n      - run: echo ${{ github.sha }}\n",
            "jobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n      - run: echo x >> $GITHUB_ENV\n",
        ] {
            assert!(linux_run_steps(bad).is_err(), "must refuse: {bad}");
        }
        let ci = include_str!("../../../.github/workflows/ci.yml");
        assert!(!linux_run_steps(ci).expect("ci.yml parses").is_empty());
    }
}
