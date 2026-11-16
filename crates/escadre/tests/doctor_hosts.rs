//! `doctor` on an SSH host (M7 spec §5, §9.1): a tool missing there, and the wording for a `PATH`
//! that non-interactive SSH sessions see.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::Fleet;

/// Every file under `root` with its bytes, to prove `doctor` wrote nothing.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.insert(format!("{}/", path.display()), Vec::new());
                stack.push(path);
            } else {
                files.insert(
                    path.display().to_string(),
                    std::fs::read(&path).unwrap_or_default(),
                );
            }
        }
    }
    files
}

#[test]
fn rewords_tools_missing_on_a_host_for_ssh_sessions() {
    let fleet = Fleet::new(
        "targets:\n  ci:\n    hosts: [ci-1.internal]\nagents:\n  triager:\n    provider: codex\n    on: ci\n    workspace: ~/agents/triager\n    role: ./reviewer.md\n    rights:\n      allow: [shell]\n",
    );
    let host_home = fleet.home("ci-1.internal");
    std::fs::create_dir_all(host_home.join(".codex")).unwrap();
    let (project, home, host) = (
        snapshot(fleet.project.dir.path()),
        snapshot(fleet.project.home.path()),
        snapshot(&host_home),
    );
    let out = fleet.escadre().arg("doctor").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  ✓ escadre.yaml is valid (1 agent)\n  ✓ no state yet, nothing applied\n  ✓ ci-1.internal answers over SSH\n  ✕ codex isn't installed on ci-1.internal (triager uses it)\n    → install it there, or move triager to another target\n  ! ci-1.internal: ~/.codex exists, but codex isn't on the PATH of SSH sessions\n    → add it to PATH in a file non-interactive shells read, like ~/.bashrc\n\n  1 check failed, 1 warning.\n"
    );
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
    assert_eq!(
        snapshot(fleet.project.dir.path()),
        project,
        "project unchanged"
    );
    assert_eq!(snapshot(fleet.project.home.path()), home, "home unchanged");
    assert_eq!(snapshot(&host_home), host, "host home unchanged");
}
