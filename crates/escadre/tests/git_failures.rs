//! M9 spec §7.11 end to end, with the git backend: two applies at once, a killed apply, a save
//! refused at any point of M4's four phases, a state moved under the lock, an unreachable remote,
//! a state from a newer Escadre, another file's state, a state ref deleted or rolled back; and
//! git never sees a secret, your git context or your git configuration.

mod common;

use std::path::{Path, PathBuf};

use common::files_under;
use common::git::{ID, LOCK, STATE, Shared, wait_for};
use escadre_core::LockInfo;

const CONFIG: &str = "state:\n  backend: git\ntargets:\n  ci:\n    hosts: [ci-1.internal]\nagents:\n  reviewer:\n    provider: claude-code\n    owner: \"@alice\"\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    rights:\n      allow: [files.read]\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";
/// What a save `recording_git` fails prints: the URL's credentials hidden, §4.2's fix.
const SAVE_FAILED: &str = "can't save the state to origin: unable to access 'https://***@example.com/': Could not resolve host  escadre.yaml:1:1\n    → check that git ls-remote origin works in this directory\n";
const UNMANAGED: &str = "isn't managed by Escadre";

/// M5 §9.2's project with the git backend: `support` on `openclaw` on `ops-1.internal`.
const OPENCLAW: &str = "state:\n  backend: git\ntargets:\n  ops:\n    hosts: [ops-1.internal]\nchannels:\n  help:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n\nagents:\n  support:\n    provider: openclaw\n    owner: \"@acme/support\"\n    on: ops\n    workspace: ~/agents/support\n    role: ./roles/support.md\n    listens: [help]\n";
const HOST: &str = "ops-1.internal";
/// M4 §7.3's `openclaw.json` before Escadre.
const BEFORE: &str = "{\n  \"gateway\": {\n    \"port\": 18789\n  },\n  \"agents\": {\n    \"ownership\": \"explicit\",\n    \"entries\": {\n      \"main\": {\n        \"workspace\": \"/home/me/openclaw-main\"\n      }\n    }\n  }\n}\n";
const VALUES: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
];

/// §9.2's project on Hermes: the channel names its user, which Hermes requires.
fn hermes() -> String {
    OPENCLAW
        .replace("provider: openclaw", "provider: hermes")
        .replace(
            "    app_token: ${SLACK_APP_TOKEN}\n",
            "    app_token: ${SLACK_APP_TOKEN}\n    users: [U024BE7LH]\n",
        )
}

fn run(cmd: &mut assert_cmd::Command) -> (Option<i32>, String, String) {
    let out = cmd.output().unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// `escadre <args>` in `s` with the channel tokens set.
fn with_values(s: &Shared, args: &[&str]) -> (Option<i32>, String, String) {
    let mut cmd = s.escadre();
    cmd.args(args);
    for (name, value) in VALUES {
        cmd.env(name, value);
    }
    run(&mut cmd)
}

/// `CONFIG`, applied once with `--init-state`, then changed by `change` and committed.
fn applied_then(change: impl Fn(&str) -> String) -> Shared {
    let s = Shared::new(CONFIG);
    s.escadre()
        .args(["apply", "--yes", "--init-state"])
        .assert()
        .code(0);
    s.configure(&change(CONFIG));
    s
}

fn rewrite_role(s: &Shared) {
    std::fs::write(s.dir().join("reviewer.md"), "Review carefully.\n").unwrap();
    s.commit_all("Rewrite the role");
}

/// §9.2's project on `openclaw`, applied, with OpenClaw's config on the host.
fn openclaw_site() -> Shared {
    let s = Shared::new(OPENCLAW);
    let home = s.fleet.home(HOST);
    std::fs::create_dir_all(home.join(".openclaw")).unwrap();
    std::fs::write(home.join(".openclaw/openclaw.json"), BEFORE).unwrap();
    std::fs::create_dir_all(home.join(".hermes/profiles/support")).unwrap();
    std::fs::create_dir_all(s.dir().join("roles")).unwrap();
    std::fs::write(
        s.dir().join("roles/support.md"),
        "Answer support questions.\n",
    )
    .unwrap();
    s.commit_all("Add the support role");
    let (code, _, stderr) = with_values(&s, &["apply", "--yes", "--init-state"]);
    assert_eq!(code, Some(0), "{stderr}");
    s
}

/// The `ssh` calls and the `git push`es of the state since the start, `-O exit` (closing a
/// master connection, no host operation) left out.
fn operations(s: &Shared) -> Vec<String> {
    s.fleet
        .calls()
        .into_iter()
        .filter(|c| !c.contains("-O exit"))
        .collect()
}

/// The lock on `origin`, parsed.
fn lock_on_origin(s: &Shared) -> LockInfo {
    LockInfo::parse(s.lock_json().expect("a lock on origin").as_bytes()).unwrap()
}

fn paused(pause: &Path) -> PathBuf {
    PathBuf::from(format!("{}.paused", pause.display()))
}

#[test]
fn lets_exactly_one_of_two_applies_take_the_shared_lock() {
    let s = applied_then(|c| c.to_string());
    rewrite_role(&s);
    // A barrier: each lock-taking push (a new value that isn't all zeros) marks its arrival,
    // then waits (at most 30 s) until two have arrived, so both reach the hook before either
    // lands. A push that saw the other one marks `met`; a timeout doesn't.
    let arrivals = s.remote.path().join("arrivals");
    let met = s.remote.path().join("met");
    std::fs::create_dir(&arrivals).unwrap();
    std::fs::create_dir(&met).unwrap();
    s.hook(
        "pre-receive",
        &format!(
            "#!/bin/sh\nwhile read old new ref; do\n  case \"$ref:$new\" in\n    refs/escadre/lock:*[1-9a-f]*)\n      touch '{a}'/$$\n      n=0\n      while [ \"$(ls '{a}' | wc -l)\" -lt 2 ] && [ $n -lt 600 ]; do sleep 0.05; n=$((n + 1)); done\n      if [ \"$(ls '{a}' | wc -l)\" -ge 2 ]; then touch '{m}'/$$; fi;;\n  esac\ndone\nexit 0\n",
            a = arrivals.display(),
            m = met.display()
        ),
    );
    let first = s.spawn(&["apply", "--yes"], &[("ESCADRE_WHO", "first")]);
    let second = s.spawn(&["apply", "--yes"], &[("ESCADRE_WHO", "second")]);
    let outs = [
        first.wait_with_output().unwrap(),
        second.wait_with_output().unwrap(),
    ];
    let codes: Vec<Option<i32>> = outs.iter().map(|o| o.status.code()).collect();
    let winner = match codes.as_slice() {
        [Some(0), Some(1)] => 0,
        [Some(1), Some(0)] => 1,
        other => panic!("exactly one apply proceeds: {other:?}"),
    };
    let who = ["first", "second"][winner];
    let message = s.state_message().unwrap();
    let id = message
        .lines()
        .find_map(|l| l.strip_prefix("Lock: "))
        .unwrap();
    assert!(
        message.contains(&format!("\nWho: {who}\n")),
        "the winner saved: {message}"
    );
    let loser = String::from_utf8(outs[1 - winner].stderr.clone()).unwrap();
    assert!(
        loser.starts_with(&format!(
            "  ✕ escadre apply is using the state on origin, for {who} since "
        )),
        "{loser}"
    );
    assert!(
        loser.ends_with(&format!(
            " UTC (lock {id})  escadre.yaml:1:1\n    → wait for it to finish, or if that run was interrupted, rerun with --force-unlock {id}\n"
        )),
        "{loser}"
    );
    assert!(outs[1 - winner].stdout.is_empty());
    assert_eq!(s.on_origin(LOCK), None);
    // Exactly the two lock-taking pushes arrived (the winner's release isn't one), and each left
    // the wait because the other had arrived.
    let count = |dir: &Path| std::fs::read_dir(dir).unwrap().count();
    assert_eq!(
        (count(&arrivals), count(&met)),
        (2, 2),
        "both lock pushes waited in the hook for each other"
    );
}

/// Starts `apply --yes` with `ESCADRE_WHO=killed`, waits until it holds the lock right before its
/// first write (phase 1 has saved), and kills it. Returns the lock it left.
fn kill_an_apply(s: &Shared) -> LockInfo {
    s.pausing_hosts();
    let pause = s.remote.path().join("pause");
    std::fs::write(&pause, "").unwrap();
    let pause_env = pause.display().to_string();
    let mut child = s.spawn(
        &["apply", "--yes"],
        &[
            ("ESCADRE_TEST_PAUSE", pause_env.as_str()),
            ("ESCADRE_WHO", "killed"),
        ],
    );
    wait_for(&paused(&pause));
    child.kill().unwrap();
    child.wait().unwrap();
    std::fs::remove_file(&pause).unwrap();
    let lock = lock_on_origin(s);
    assert_eq!(lock.who.as_deref(), Some("killed"));
    lock
}

/// What the next locking command says about a lock a killed `apply` left, reaching no host.
fn assert_locked_by_the_killed_run(s: &Shared, lock: &LockInfo) {
    let id = lock.id.as_deref().unwrap();
    let calls = s.fleet.calls().len();
    let (code, stdout, stderr) = run(s.escadre().args(["apply", "--yes"]));
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(
        stderr.starts_with("  ✕ escadre apply is using the state on origin, for killed since "),
        "{stderr}"
    );
    assert!(
        stderr.ends_with(&format!(
            " UTC (lock {id})  escadre.yaml:1:1\n    → wait for it to finish, or if that run was interrupted, rerun with --force-unlock {id}\n"
        )),
        "{stderr}"
    );
    assert_eq!(s.fleet.calls().len(), calls, "no host reached");
}

/// The run after a crash: `plan` shows what's left to do without `resource/unmanaged`, `apply`
/// finishes it, and the next `plan` has nothing to do.
fn assert_recovers(s: &Shared) {
    let (code, stdout, stderr) = run(s.escadre().arg("plan"));
    assert_eq!(code, Some(0), "{stderr}");
    assert!(!stderr.contains(UNMANAGED), "{stderr}");
    assert!(
        stdout.contains("  ~ reviewer  claude-code  update  on ci"),
        "{stdout}"
    );
    assert_eq!(run(s.escadre().args(["apply", "--yes"])).0, Some(0));
    assert_eq!(
        run(s.escadre().arg("plan")),
        (Some(0), NO_CHANGES.to_string(), String::new())
    );
}

#[test]
fn leaves_a_killed_applys_lock_until_state_unlock_and_the_next_run_recovers() {
    let s = applied_then(|c| c.to_string());
    rewrite_role(&s);
    let lock = kill_an_apply(&s);
    assert_locked_by_the_killed_run(&s, &lock);
    let id = lock.id.as_deref().unwrap();
    assert_eq!(
        run(s.escadre().args(["state", "unlock", id])),
        (
            Some(0),
            format!("\n  ✓ Removed lock {id}, {}.\n", lock.taken()),
            String::new()
        )
    );
    assert_eq!(s.on_origin(LOCK), None);
    assert_recovers(&s);
}

#[test]
fn force_unlock_clears_a_killed_applys_lock_and_applies() {
    let s = applied_then(|c| c.to_string());
    rewrite_role(&s);
    let lock = kill_an_apply(&s);
    assert_locked_by_the_killed_run(&s, &lock);
    let id = lock.id.as_deref().unwrap();
    let (code, stdout, stderr) = run(s.escadre().args(["apply", "--yes", "--force-unlock", id]));
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stderr,
        format!(
            "  ! removed lock {id}, {}  escadre.yaml:1:1\n",
            lock.taken()
        )
    );
    assert!(stdout.ends_with("  Done. 1 updated.\n"), "{stdout}");
    assert_eq!(s.on_origin(LOCK), None);
    assert_eq!(
        run(s.escadre().arg("plan")),
        (Some(0), NO_CHANGES.to_string(), String::new())
    );
}

/// Fails every save of the apply `args` runs in turn, from the first until the apply makes no
/// more saves, each in a fresh checkout `prepare` makes: the run stops right after the failed
/// push, unlocks, never prints the URL's credentials, and the next run recovers. Returns how
/// many saves the apply makes.
fn fail_every_save(prepare: impl Fn() -> Shared, args: &[&str], values: bool) -> usize {
    for nth in 1..=40 {
        let s = prepare();
        s.record_git();
        s.fail_push(nth);
        let command = |args: &[&str]| match values {
            true => with_values(&s, args),
            false => run(s.escadre().args(args)),
        };
        let (code, _, stderr) = command(args);
        if code == Some(0) {
            assert!(s.pushes() < nth, "save {nth} was made and didn't fail");
            assert!(nth > 1, "{args:?} saved nothing");
            return nth - 1;
        }
        assert_eq!(code, Some(1), "save {nth}: {stderr}");
        assert!(stderr.contains(SAVE_FAILED), "save {nth}: {stderr}");
        assert!(!stderr.contains("SECRET"), "save {nth}: {stderr}");
        assert_eq!(
            operations(&s).last().map(String::as_str),
            Some("git push refs/escadre/state"),
            "save {nth}: no host operation after the failed save"
        );
        assert_eq!(s.on_origin(LOCK), None, "save {nth}: unlocked");
        std::fs::remove_file(s.fleet.root.path().join("fail-push")).unwrap();
        let (code, _, stderr) = command(&["plan"]);
        assert_eq!(code, Some(0), "save {nth}: {stderr}");
        assert!(!stderr.contains(UNMANAGED), "save {nth}: {stderr}");
        // The first save makes the state: without it, the next run starts it again.
        let mut again: Vec<&str> = args
            .iter()
            .copied()
            .filter(|a| *a != "--init-state")
            .collect();
        if s.on_origin(STATE).is_none() {
            again.push("--init-state");
        }
        let (code, _, stderr) = command(&again);
        assert_eq!(code, Some(0), "save {nth}: {stderr}");
        let (code, stdout, _) = command(&["plan"]);
        assert_eq!((code, stdout.as_str()), (Some(0), NO_CHANGES), "save {nth}");
    }
    panic!("an apply that never stops saving");
}

#[test]
fn stops_before_the_next_host_operation_when_any_save_of_a_create_an_update_or_a_switch_fails() {
    let create = fail_every_save(
        || Shared::new(CONFIG),
        &["apply", "--yes", "--init-state"],
        false,
    );
    let update = fail_every_save(
        || {
            let s = applied_then(|c| {
                c.replace("allow: [files.read]", "allow: [files.read, files.write]")
            });
            rewrite_role(&s);
            s
        },
        &["apply", "--yes"],
        false,
    );
    let switch = fail_every_save(
        || applied_then(|c| c.replace("provider: claude-code", "provider: codex")),
        &["apply", "--yes"],
        false,
    );
    // Phase 1 records what a create or an update writes before it writes it; a switch saves
    // again once the old provider's files are gone.
    assert_eq!((create, update, switch), (1, 1, 2));
}

#[test]
fn asks_for_the_handover_again_after_a_failed_save_of_a_channel_move() {
    let saves = fail_every_save(
        || {
            let s = openclaw_site();
            s.configure(&hermes());
            s
        },
        &["apply", "--yes", "--handover"],
        true,
    );
    // A switch that moves a bot saves in each of M4's four phases, and more than once in some.
    assert_eq!(saves, 6);
    // A save failed between phase 2 and phase 3 leaves the bot's tombstone: the next plan says
    // the handover is from a holder removed earlier, and `apply` asks for it again.
    for nth in 1..=saves {
        let s = openclaw_site();
        s.configure(&hermes());
        s.record_git();
        s.fail_push(nth);
        assert_eq!(
            with_values(&s, &["apply", "--yes", "--handover"]).0,
            Some(1)
        );
        let state: serde_json::Value = serde_json::from_str(&s.state_json().unwrap()).unwrap();
        if state.get("released").is_none() {
            continue;
        }
        std::fs::remove_file(s.fleet.root.path().join("fail-push")).unwrap();
        let removed = format!(
            "  ! the bot behind help (SLACK_BOT_TOKEN) is held by support on openclaw at {HOST}, removed earlier  "
        );
        let (code, _, stderr) = with_values(&s, &["plan"]);
        assert_eq!(code, Some(0), "{stderr}");
        assert!(stderr.contains(&removed), "{stderr}");
        let saved = s.on_origin(STATE);
        let (code, stdout, stderr) = with_values(&s, &["apply", "--yes"]);
        assert_eq!((code, stdout.as_str()), (Some(1), ""), "{stderr}");
        assert!(
            stderr.contains(&removed.replacen("  ! the bot", "  ✕ the bot", 1)),
            "the handover is asked for again: {stderr}"
        );
        assert_eq!(s.on_origin(STATE), saved, "nothing saved");
        assert_eq!(s.on_origin(LOCK), None, "unlocked");
        let (code, _, stderr) = with_values(&s, &["apply", "--yes", "--handover"]);
        assert_eq!(code, Some(0), "{stderr}");
        assert_eq!(with_values(&s, &["plan"]).1, NO_CHANGES);
        return;
    }
    panic!("no save between phase 2 and phase 3");
}

#[test]
fn refuses_a_handover_without_handover_under_the_lock_and_writes_nothing() {
    let s = openclaw_site();
    s.configure(&hermes());
    let saved = s.on_origin(STATE);
    let before = files_under(&s.fleet.home(HOST));
    let (code, stdout, stderr) = with_values(&s, &["apply", "--yes"]);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(
        stderr.contains(&format!(
            "  ✕ the bot behind help (SLACK_BOT_TOKEN) is held by support on openclaw at {HOST}  "
        )),
        "{stderr}"
    );
    assert_eq!(
        files_under(&s.fleet.home(HOST)),
        before,
        "nothing written on the host"
    );
    assert_eq!(s.on_origin(STATE), saved, "nothing saved");
    assert_eq!(s.on_origin(LOCK), None, "unlocked");
}

#[test]
fn stops_with_state_conflict_when_the_state_moved_after_a_force_unlock() {
    // A switch: after its first write, it still saves (M4's phases 3 and 4).
    let s = applied_then(|c| c.replace("provider: claude-code", "provider: codex"));
    s.pausing_hosts();
    let pause = s.remote.path().join("pause");
    std::fs::write(&pause, "").unwrap();
    let pause_env = pause.display().to_string();
    let first = s.spawn(
        &["apply", "--yes"],
        &[("ESCADRE_TEST_PAUSE", pause_env.as_str())],
    );
    wait_for(&paused(&pause));
    let id = lock_on_origin(&s).id.unwrap();
    assert_eq!(run(s.escadre().args(["state", "unlock", &id])).0, Some(0));
    assert_eq!(
        run(s.escadre().args(["apply", "--yes"])).0,
        Some(0),
        "another run saves"
    );
    std::fs::remove_file(&pause).unwrap();
    let out = first.wait_with_output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("the state on origin changed while this run held the lock  escadre.yaml:1:1\n    → someone removed the lock with --force-unlock: run escadre plan, then apply again\n"),
        "{stderr}"
    );
    assert!(
        stderr.ends_with(&format!(
            "  ! this run's lock ({id}) was removed while it ran  escadre.yaml:1:1\n    → run escadre plan to check the state\n"
        )),
        "{stderr}"
    );
    assert_eq!(s.on_origin(LOCK), None);
    // Codex's warning about shell commands aside, nothing to do.
    let (code, stdout, _) = run(s.escadre().arg("plan"));
    assert_eq!((code, stdout.as_str()), (Some(0), NO_CHANGES));
}

/// Every object of `repository`, as `git cat-file -p` prints it.
fn all_objects(s: &Shared, repository: &Path) -> String {
    let check = [
        "cat-file",
        "--batch-all-objects",
        "--batch-check=%(objectname)",
    ];
    let oids = s.git(repository, &check);
    oids.lines()
        .map(|oid| s.git(repository, &["cat-file", "-p", oid]))
        .collect()
}

#[test]
fn keeps_every_secret_and_your_git_context_away_from_git_and_the_repository() {
    let s = openclaw_site();
    s.record_git();
    let other = common::temp_dir();
    s.git(other.path(), &["init", "-q"]);
    let canary = "sk-ant-canary-0001";
    let escadre = |args: &[&str]| {
        let mut cmd = s.escadre();
        cmd.args(args)
            .env("ANTHROPIC_API_KEY", canary)
            .env("GIT_DIR", other.path().join(".git"))
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "core.hooksPath")
            .env("GIT_CONFIG_VALUE_0", "/tmp/never");
        for (name, value) in VALUES {
            cmd.env(name, value);
        }
        run(&mut cmd)
    };
    s.configure(&hermes());
    let (code, _, stderr) = escadre(&["apply", "--yes", "--handover"]);
    assert_eq!(code, Some(0), "{stderr}");
    let (code, _, stderr) = escadre(&["destroy", "--yes"]);
    assert_eq!(code, Some(0), "{stderr}");
    let values: Vec<&str> = VALUES.iter().map(|(_, v)| *v).chain([canary]).collect();
    for repository in [s.origin(), s.dir().to_path_buf()] {
        let objects = all_objects(&s, &repository);
        for value in &values {
            assert!(
                !objects.contains(value),
                "{value} in {}",
                repository.display()
            );
        }
    }
    let log = s.git_env();
    assert!(log.lines().filter(|l| *l == "--").count() > 0, "git ran");
    for value in &values {
        assert!(!log.contains(value), "{value} reached git");
    }
    for name in [
        "SLACK_BOT_TOKEN=",
        "SLACK_APP_TOKEN=",
        "ANTHROPIC_API_KEY=",
        "GIT_DIR=",
        "GIT_CONFIG_COUNT=",
        "GIT_CONFIG_KEY_0=",
        "GIT_CONFIG_VALUE_0=",
    ] {
        assert!(
            !log.lines().any(|l| l.starts_with(name)),
            "{name} reached git"
        );
    }
    assert_eq!(
        s.git(other.path(), &["for-each-ref"]),
        "",
        "not GIT_DIR's repository"
    );
}

#[test]
fn leaves_your_home_and_git_configuration_as_they_were() {
    let s = applied_then(|c| c.to_string());
    let before = files_under(s.home());
    rewrite_role(&s);
    assert_eq!(run(s.escadre().args(["apply", "--yes"])).0, Some(0));
    assert_eq!(run(s.escadre().args(["destroy", "--yes"])).0, Some(0));
    assert_eq!(files_under(s.home()), before, "the home is as it was");
    assert_eq!(
        std::fs::read_to_string(s.home().join(".gitconfig")).unwrap(),
        "",
        "the git configuration is the empty one"
    );
    let url = s.git(s.dir(), &["remote", "get-url", "origin"]);
    assert!(
        Path::new(url.trim_end()).is_dir(),
        "origin is a path: {url}"
    );
}

#[test]
fn fails_before_writing_anything_when_the_remote_is_unreachable() {
    let s = applied_then(|c| c.to_string());
    rewrite_role(&s);
    let saved = s.on_origin(STATE).unwrap();
    std::fs::rename(s.origin(), s.remote.path().join("moved.git")).unwrap();
    let calls = s.fleet.calls().len();
    let (code, stdout, stderr) = run(s.escadre().args(["apply", "--yes"]));
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(
        stderr.starts_with("  ✕ can't lock the state on origin: "),
        "{stderr}"
    );
    // The lock push failed without a word from origin, so it may have landed: the fix says how
    // to remove it (DECISIONS 143 (f)).
    let id = stderr
        .split_once("; if lock ")
        .map(|(_, rest)| rest.chars().take(12).collect::<String>())
        .unwrap_or_default();
    assert!(
        stderr.ends_with(&format!(
            "  escadre.yaml:1:1\n    → check that git ls-remote origin works in this directory; if lock {id} reached origin, remove it with escadre state unlock {id}\n"
        )),
        "{stderr}"
    );
    assert_eq!(stderr.lines().count(), 2, "{stderr}");
    assert_eq!(s.fleet.calls().len(), calls, "no host reached");
    let (code, _, stderr) = run(s.escadre().arg("plan"));
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with("  ✕ can't read the state from origin: "),
        "{stderr}"
    );
    // Back in place, the remote holds what it held: nothing was locked or written.
    std::fs::rename(s.remote.path().join("moved.git"), s.origin()).unwrap();
    assert_eq!(s.on_origin(STATE), Some(saved));
    assert_eq!(s.on_origin(LOCK), None);
}

/// Logs every ref update `origin` accepts, one `<old> <new> <ref>` line each, to the returned
/// file.
fn log_updates(s: &Shared) -> PathBuf {
    let log = s.remote.path().join("updates");
    s.hook(
        "post-receive",
        &format!("#!/bin/sh\ncat >> '{}'\n", log.display()),
    );
    log
}

/// The refs `origin` updated since `log_updates`, in order: `+` created, `-` deleted, `~` moved.
fn updates(log: &Path) -> Vec<String> {
    let zero = |oid: &str| oid.bytes().all(|b| b == b'0');
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let [old, new, name] = line.split(' ').collect::<Vec<_>>()[..] else {
                panic!("{line}");
            };
            let sign = match (zero(old), zero(new)) {
                (true, _) => '+',
                (_, true) => '-',
                _ => '~',
            };
            format!("{sign}{name}")
        })
        .collect()
}

#[test]
fn stops_on_a_state_saved_ahead_under_the_lock_before_any_host_call() {
    let s = applied_then(|c| c.to_string());
    let json = s.state_json().unwrap();
    // A state saved from a branch this checkout's main doesn't have.
    s.git(s.dir(), &["checkout", "-q", "-b", "feature"]);
    std::fs::write(s.dir().join("notes.md"), "a branch\n").unwrap();
    let branch = s.commit_all("Try a branch");
    s.git(s.dir(), &["checkout", "-q", "main"]);
    let saved = s.put(
        STATE,
        "state.json",
        json.as_bytes(),
        &format!(
            "escadre apply\n\nWho: alice@laptop\nLock: {ID}\nConfig: escadre.yaml\nSource: {branch}\n"
        ),
    );
    rewrite_role(&s);
    let log = log_updates(&s);
    let calls = s.fleet.calls().len();
    let short = &branch[..7];
    assert_eq!(
        run(s.escadre().args(["apply", "--yes"])),
        (
            Some(1),
            String::new(),
            format!(
                "  ✕ the state on origin was last saved from commit {short} (alice@laptop, escadre apply), which isn't in this checkout's history  escadre.yaml:1:1\n    → pull or merge {short} first, then rerun; if it will never land, take the state over with escadre state push\n"
            )
        )
    );
    // Found under the lock, which the run then let go of, and before any host call.
    assert_eq!(updates(&log), [format!("+{LOCK}"), format!("-{LOCK}")]);
    assert_eq!(s.fleet.calls().len(), calls, "no host reached");
    assert_eq!(s.on_origin(STATE), Some(saved));
    assert_eq!(s.on_origin(LOCK), None);
}

#[test]
fn stops_on_an_unreadable_lock_and_leaves_it_before_any_host_call() {
    let s = applied_then(|c| c.to_string());
    rewrite_role(&s);
    let saved = s.on_origin(STATE);
    let lock = s.put(LOCK, "lock.json", b"not json", "escadre lock\n");
    let log = log_updates(&s);
    let calls = s.fleet.calls().len();
    let unreadable = "  ✕ refs/escadre/lock on origin can't be read, so Escadre treats it as in use  escadre.yaml:1:1\n    → if no escadre is running, delete it with git push origin :refs/escadre/lock\n";
    for args in [&["apply", "--yes"][..], &["destroy", "--yes"]] {
        assert_eq!(
            run(s.escadre().args(args)),
            (Some(1), String::new(), unreadable.to_string()),
            "{args:?}"
        );
    }
    assert_eq!(updates(&log), Vec::<String>::new(), "nothing pushed");
    assert_eq!(s.fleet.calls().len(), calls, "no host reached");
    assert_eq!(s.on_origin(STATE), saved);
    assert_eq!(s.on_origin(LOCK), Some(lock));
}

#[test]
fn refuses_a_state_from_a_newer_escadre() {
    let s = Shared::new(CONFIG);
    s.put_state("{\n  \"version\": 2,\n  \"agents\": {}\n}\n");
    let saved = s.on_origin(STATE);
    let newer = "  ✕ the state on origin was written by a newer version of Escadre  escadre.yaml:1:1\n    → upgrade escadre\n";
    for args in [&["apply", "--yes"][..], &["plan"]] {
        assert_eq!(
            run(s.escadre().args(args)),
            (Some(1), String::new(), newer.to_string()),
            "{args:?}"
        );
    }
    assert_eq!(s.on_origin(STATE), saved);
    assert_eq!(s.on_origin(LOCK), None);
    assert!(s.fleet.calls().is_empty(), "no host reached");
}

#[test]
fn stops_on_another_files_state_under_the_same_prefix() {
    let s = applied_then(|c| c.to_string());
    let us = s.dir().join("fleets/us");
    std::fs::create_dir_all(&us).unwrap();
    std::fs::write(us.join("escadre.yaml"), CONFIG).unwrap();
    std::fs::write(us.join("reviewer.md"), "Review pull requests.\n").unwrap();
    s.commit_all("Add a second fleet");
    let saved = s.on_origin(STATE);
    let calls = s.fleet.calls().len();
    let other = "  ✕ refs/escadre/state on origin holds the state of escadre.yaml  escadre.yaml:1:1\n    → give this file its own state with prefix: refs/escadre/<name> under state\n";
    for args in [&["apply", "--yes"][..], &["plan"]] {
        assert_eq!(
            run(s.escadre_in(&us).args(args)),
            (Some(1), String::new(), other.to_string()),
            "{args:?}"
        );
    }
    assert_eq!(s.on_origin(STATE), saved);
    assert_eq!(s.on_origin(LOCK), None);
    assert_eq!(s.fleet.calls().len(), calls, "nothing runs");
}

#[test]
fn plans_from_a_rolled_back_state_and_refuses_to_lock_a_deleted_one() {
    let s = applied_then(|c| c.to_string());
    let first = s.on_origin(STATE).unwrap();
    rewrite_role(&s);
    assert_eq!(run(s.escadre().args(["apply", "--yes"])).0, Some(0));
    let latest = s.state_json().unwrap();
    // Rolled back by a forced push: the next plan plans from it, as M1 does. The host already
    // holds the new role, so there's nothing to change, and the next apply records its hash
    // again on top of the old state.
    s.git(
        s.dir(),
        &["push", "-q", "origin", &format!("+{first}:{STATE}")],
    );
    assert_ne!(s.state_json().unwrap(), latest);
    assert_eq!(
        run(s.escadre().arg("plan")),
        (Some(0), NO_CHANGES.to_string(), String::new())
    );
    assert_eq!(
        run(s.escadre().args(["apply", "--yes"])),
        (Some(0), NO_CHANGES.to_string(), String::new())
    );
    assert_eq!(s.state_json().unwrap(), latest);
    let parent = s.git(&s.origin(), &["rev-parse", &format!("{STATE}^")]);
    assert_eq!(parent.trim_end(), first, "saved on the rolled-back state");
    // Deleted: reading starts from nothing and meets the agent's files; locking refuses.
    s.git(s.dir(), &["push", "-q", "origin", &format!(":{STATE}")]);
    let (code, _, stderr) = run(s.escadre().arg("plan"));
    assert_eq!(code, Some(1), "{stderr}");
    assert!(
        stderr.starts_with("  ! origin has no state at refs/escadre/state yet, so this starts from nothing  escadre.yaml:1:1\n"),
        "{stderr}"
    );
    assert!(stderr.contains(UNMANAGED), "{stderr}");
    let calls = s.fleet.calls().len();
    let (code, stdout, stderr) = run(s.escadre().args(["apply", "--yes"]));
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(
        stderr.starts_with("  ✕ origin has no state at refs/escadre/state  escadre.yaml:1:1\n"),
        "{stderr}"
    );
    assert_eq!(s.fleet.calls().len(), calls, "no host reached");
    assert_eq!(s.on_origin(STATE), None);
    assert_eq!(s.on_origin(LOCK), None);
}

/// A hook body that runs `then` for each push to `refs/escadre/lock` that creates or moves it
/// (not one that deletes it).
fn on_lock_push(then: &str) -> String {
    format!(
        "#!/bin/sh\nwhile read old new ref; do\n  if [ \"$ref\" = refs/escadre/lock ]; then\n    case $new in *[!0]*) {then};; esac\n  fi\ndone\nexit 0\n"
    )
}

#[test]
fn stops_with_state_lock_lost_when_its_lock_goes_before_the_read() {
    // Right after the lock lands, someone else's run takes it over, or removes it.
    for (then, how, left) in [
        (
            "git update-ref refs/escadre/lock refs/heads/main",
            "replaced",
            true,
        ),
        ("git update-ref -d refs/escadre/lock", "removed", false),
    ] {
        let s = applied_then(|c| c.to_string());
        rewrite_role(&s);
        s.hook("post-receive", &on_lock_push(then));
        let saved = s.on_origin(STATE);
        let calls = s.fleet.calls().len();
        let (code, stdout, stderr) = run(s.escadre().args(["apply", "--yes"]));
        assert_eq!((code, stdout.as_str()), (Some(1), ""), "{how}: {stderr}");
        let id: String = stderr
            .strip_prefix("  ✕ this run's lock (")
            .unwrap_or_default()
            .chars()
            .take(12)
            .collect();
        assert_eq!(
            stderr,
            format!(
                "  ✕ this run's lock ({id}) was {how} while it ran  escadre.yaml:1:1\n    → run escadre plan to check the state, then apply again\n"
            ),
            "{how}"
        );
        assert_eq!(s.fleet.calls().len(), calls, "{how}: no host reached");
        assert_eq!(s.on_origin(STATE), saved, "{how}: nothing saved");
        assert_eq!(
            s.on_origin(LOCK).is_some(),
            left,
            "{how}: the other lock stays"
        );
    }
}

#[test]
fn fails_with_state_unlock_failed_when_origin_refuses_the_unlock() {
    let s = applied_then(|c| c.to_string());
    rewrite_role(&s);
    let refuse = "#!/bin/sh\nwhile read old new ref; do\n  if [ \"$ref\" = refs/escadre/lock ]; then\n    case $new in *[!0]*) ;; *) echo 'unlocks are paused' >&2; exit 1;; esac\n  fi\ndone\nexit 0\n";
    s.hook("pre-receive", refuse);
    let (code, stdout, stderr) = run(s.escadre().args(["apply", "--yes"]));
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stdout.ends_with("  Done. 1 updated.\n"), "{stdout}");
    let lock = lock_on_origin(&s);
    let id = lock.id.as_deref().unwrap();
    assert_eq!(
        stderr,
        format!(
            "  ✕ can't remove lock {id}: [remote rejected] (pre-receive hook declined)  escadre.yaml:1:1\n    → remove it with escadre state unlock {id} once origin accepts it\n"
        )
    );
    // The next run finds the lock; once origin accepts it, `state unlock` removes it.
    let (code, _, stderr) = run(s.escadre().args(["apply", "--yes"]));
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with("  ✕ escadre apply is using the state on origin, for ci since "),
        "{stderr}"
    );
    std::fs::remove_file(s.origin().join("hooks/pre-receive")).unwrap();
    assert_eq!(
        run(s.escadre().args(["state", "unlock", id])),
        (
            Some(0),
            format!("\n  ✓ Removed lock {id}, {}.\n", lock.taken()),
            String::new()
        )
    );
    assert_eq!(
        run(s.escadre().arg("plan")),
        (Some(0), NO_CHANGES.to_string(), String::new())
    );
}
