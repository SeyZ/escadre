//! `apply` and `destroy` hold the state lock; `plan`, `drift`, `validate` and `status` never take
//! it (M7 spec §10).

mod common;

use std::os::unix::fs::PermissionsExt;

use common::{REVIEWER, project};
use escadre_core::system_processes;

fn record(pid: u32, command: &str) -> String {
    format!("{{\"pid\": {pid}, \"command\": \"{command}\"}}\n")
}

/// The pid of a process that ran and is gone, tried again while the check still sees it running
/// (a pid reused at once on a busy machine).
fn gone() -> u32 {
    let check = system_processes();
    for _ in 0..100 {
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        if check.is_running(pid) == Some(false) {
            return pid;
        }
    }
    panic!("every pid tried was running again");
}

fn locked(pid: u32) -> String {
    format!(
        "  ✕ escadre apply (pid {pid}) is using .escadre/state.json\n    → wait for it to finish, or delete .escadre/state.lock if no escadre is running\n"
    )
}

#[test]
fn refuses_to_apply_or_destroy_while_a_live_lock_exists() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    assert!(
        !p.path(".escadre/state.lock").exists(),
        "released after apply"
    );
    let me = std::process::id();
    std::fs::write(p.path(".escadre/state.lock"), record(me, "apply")).unwrap();
    for command in ["apply", "destroy"] {
        p.escadre()
            .args([command, "--yes"])
            .assert()
            .code(1)
            .stdout("")
            .stderr(locked(me));
    }
    assert_eq!(p.read(".escadre/state.lock"), record(me, "apply"));
    assert!(p.path("ws/CLAUDE.md").exists(), "destroy removed nothing");
}

#[test]
fn takes_over_a_stale_lock_with_a_warning() {
    let p = project(REVIEWER);
    let pid = gone();
    std::fs::create_dir_all(p.path(".escadre")).unwrap();
    std::fs::write(p.path(".escadre/state.lock"), record(pid, "destroy")).unwrap();
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(format!(
            "  ! removed a lock left by escadre destroy (pid {pid}), which isn't running\n"
        ));
    assert!(!p.path(".escadre/state.lock").exists());
    assert!(!p.path(".escadre/state.lock.takeover").exists());
}

#[test]
fn never_takes_the_lock_to_plan_or_check_drift() {
    let p = project(REVIEWER);
    let me = std::process::id();
    std::fs::create_dir_all(p.path(".escadre")).unwrap();
    std::fs::write(p.path(".escadre/state.lock"), record(me, "apply")).unwrap();
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  + reviewer  claude-code  create\n      + allow  files.read\n\n  1 to create\n")
        .stderr("");
    p.escadre().arg("drift").assert().code(0).stderr("");
    p.escadre().arg("validate").assert().code(0);
    p.escadre().arg("status").assert().code(0).stderr("");
    assert_eq!(p.read(".escadre/state.lock"), record(me, "apply"));
}

#[test]
fn removes_the_lock_after_a_failed_apply() {
    let p = project(REVIEWER);
    // The workspace is a file, so reading CLAUDE.md in it fails: apply stops before it writes.
    std::fs::write(p.path("ws"), "not a directory").unwrap();
    let out = p.escadre().args(["apply", "--yes"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("Not a directory"),
    );
    assert!(!p.path(".escadre/state.lock").exists());
    assert!(
        !p.path(".escadre").exists(),
        "nothing was applied, so the directory the lock made goes too"
    );
    // A workspace it can read but not write: apply fails while writing, after saving state.
    std::fs::remove_file(p.path("ws")).unwrap();
    std::fs::create_dir(p.path("ws")).unwrap();
    let mode = |mode| {
        std::fs::set_permissions(p.path("ws"), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o500);
    let out = p.escadre().args(["apply", "--yes"]).output().unwrap();
    mode(0o700);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("Permission denied"), "{stderr}");
    assert!(!p.path(".escadre/state.lock").exists());
    assert!(p.path(".escadre/state.json").is_file(), "state stays");
}

#[test]
fn names_a_lock_it_cant_create() {
    let p = project(REVIEWER);
    let mode = |mode| {
        std::fs::set_permissions(p.dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o500);
    let text = p.escadre().args(["apply", "--yes"]).output().unwrap();
    let json = p
        .escadre()
        .args(["destroy", "--yes", "--json"])
        .output()
        .unwrap();
    mode(0o700);
    assert_eq!(text.status.code(), Some(1));
    assert_eq!(String::from_utf8(text.stdout).unwrap(), "");
    assert_eq!(
        String::from_utf8(text.stderr).unwrap(),
        "  ✕ can't create .escadre/state.lock: Permission denied (os error 13)\n    → check that you can write to the directory of escadre.yaml\n"
    );
    assert_eq!(json.status.code(), Some(1));
    let doc: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(doc["diagnostics"][0]["code"], "state/lock-failed");
    assert!(!p.path(".escadre").exists());
}
