//! What the secret sweeps share (M4 spec §9, M5 spec §10): canary values every command gets, and
//! that nothing Escadre prints or keeps may show.

use assert_cmd::Command;

use super::Fleet;

/// A command's exit code, stdout and stderr.
pub type Outcome = (Option<i32>, String, String);

/// Fails the test if `text`, which `what` names, shows the value of one of `canaries`.
pub fn assert_no_canary(canaries: &[(&str, &str)], what: &str, text: &str) {
    for (_, value) in canaries {
        assert!(!text.contains(value), "{what} shows {value}:\n{text}");
    }
}

/// The messages of a `--json` document's errors.
pub fn errors(document: &serde_json::Value) -> Vec<&str> {
    document["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["severity"] == "error")
        .map(|d| d["message"].as_str().unwrap())
        .collect()
}

/// A sweep's canaries, from the environment or from the project's `.env`.
#[derive(Clone, Copy)]
pub struct Canaries {
    pub values: &'static [(&'static str, &'static str)],
    /// The values come from `.env` next to `escadre.yaml`, and none of their names is in the
    /// environment.
    pub through_dotenv: bool,
}

impl Canaries {
    /// `values` for the commands run in `f`, written to its `.env` when they come from there.
    pub fn new(
        f: &Fleet,
        values: &'static [(&'static str, &'static str)],
        through_dotenv: bool,
    ) -> Canaries {
        if through_dotenv {
            let lines: String = values.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
            std::fs::write(f.project.path(".env"), lines).unwrap();
        }
        Canaries {
            values,
            through_dotenv,
        }
    }

    /// `escadre <args>` in `f`: exit code, stdout and stderr, which show no canary. With
    /// `--json`, stdout is one document and stderr is empty.
    pub fn run(&self, f: &Fleet, args: &[&str]) -> Outcome {
        let mut cmd = f.escadre();
        if self.through_dotenv {
            for (name, _) in self.values {
                cmd.env_remove(name);
            }
        } else {
            cmd.envs(self.values.iter().copied());
        }
        self.check(&mut cmd, args)
    }

    /// Runs `cmd` with `args`, as `run` does with the command it builds: exit code, stdout and
    /// stderr, which show no canary. With `--json`, stdout is one document and stderr is empty.
    /// It never uses `assert()`, whose failure prints the command's environment.
    pub fn check(&self, cmd: &mut Command, args: &[&str]) -> Outcome {
        let out = cmd.args(args).output().unwrap();
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        assert_no_canary(self.values, &format!("{args:?} stdout"), &stdout);
        assert_no_canary(self.values, &format!("{args:?} stderr"), &stderr);
        if args.contains(&"--json") {
            assert_eq!(stderr, "", "{args:?}");
            serde_json::from_str::<serde_json::Value>(&stdout).unwrap();
        }
        (out.status.code(), stdout, stderr)
    }

    /// Neither state nor what `ssh` got in `f` holds a canary. With `remote`, `ssh` reached
    /// `ops-1.internal` with `HOME` in its environment; without it, `ssh` never ran.
    pub fn assert_nothing_kept(&self, f: &Fleet, remote: bool) {
        assert_no_canary(
            self.values,
            "state.json",
            &f.project.read(".escadre/state.json"),
        );
        assert_no_canary(self.values, "args.log", &f.args_log());
        assert_no_canary(self.values, "env.log", &f.env_log());
        if remote {
            assert!(f.args_log().contains("ops-1.internal"));
            assert!(f.ssh_env().iter().any(|name| name == "HOME"));
        } else {
            assert_eq!(f.calls(), Vec::<String>::new());
        }
    }
}

/// `plan` and `drift`, each run with `run`, read the files that hold the values and find what
/// apply wrote: `plan` with every value set, `drift` with every resource checked.
pub fn match_the_last_apply(run: &dyn Fn(&[&str]) -> Outcome) {
    let (code, stdout, stderr) = run(&["plan"]);
    assert_eq!(code, Some(0));
    assert_eq!(stdout, "\n  No changes. Your agents match escadre.yaml.\n");
    assert!(!stderr.contains("isn't set"), "{stderr}");
    let (code, stdout, _) = run(&["plan", "--json"]);
    assert_eq!(code, Some(0));
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["changes"], serde_json::json!([]));
    assert!(!stdout.contains("secret/unresolved"), "{stdout}");
    let (code, stdout, _) = run(&["drift"]);
    assert_eq!(
        (code, stdout.as_str()),
        (
            Some(0),
            "\n  No drift. Everything matches the last apply.\n"
        )
    );
    let (code, stdout, _) = run(&["drift", "--json"]);
    assert_eq!(code, Some(0));
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["drift"], serde_json::json!([]));
}
