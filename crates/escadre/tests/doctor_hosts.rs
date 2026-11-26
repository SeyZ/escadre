//! `doctor` on an SSH host (M7 spec §5, §9.1): a tool missing there, and the wording for a `PATH`
//! that non-interactive SSH sessions see.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::Fleet;

/// Every file and directory under `root`, files with their bytes, to prove `doctor` wrote
/// nothing. A link is recorded, never followed.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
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
    let host_root = fleet.root.path().join("ci-1.internal");
    std::fs::create_dir_all(fleet.home("ci-1.internal").join(".codex")).unwrap();
    let (project, home, host) = (
        snapshot(fleet.project.dir.path()),
        snapshot(fleet.project.home.path()),
        snapshot(&host_root),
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
    // The whole host, not only its home: the fake `ssh` logs its calls outside it.
    assert_eq!(snapshot(&host_root), host, "host unchanged");
    // `ssh … true`, then the probes, on that host only, then the master connection closed
    // (§9.1): never a tool run, not even `--version` of a tool `which` didn't find.
    let codex_dir = fleet.home("ci-1.internal").join(".codex");
    let codex_dir = codex_dir.display();
    let commands: Vec<String> = fleet
        .calls()
        .iter()
        .map(|call| {
            // The master connection's path holds escadre's pid.
            let (before, rest) = call.split_once("ControlPath=").unwrap();
            let after = &rest[rest.find(' ').unwrap()..];
            format!("{before}ControlPath=<path>{after}")
        })
        .collect();
    let ssh = "-o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15 -o ServerAliveCountMax=4 -o ControlMaster=auto -o ControlPath=<path> -o ControlPersist=60 -- ci-1.internal";
    assert_eq!(
        commands,
        [
            format!("{ssh} true"),
            format!(
                "{ssh} {}",
                r#"printf '%s\0' "$HOME"; if [ "${CODEX_HOME+x}" = x ]; then printf '%s\0' "CODEX_HOME=$CODEX_HOME"; fi"#
            ),
            format!("{ssh} command -v -- codex"),
            format!(
                "{ssh} if [ -e '{codex_dir}' ] || [ -L '{codex_dir}' ]; then exit 0; else exit 44; fi"
            ),
            "-o ControlPath=<path> -O exit -- ci-1.internal".to_string(),
        ]
    );
}
