//! Digests of each agent's config inputs in state, end to end (M9 spec §7.8, §3.3, §7.1 step
//! 9): `apply` records them only when the file uses team features, and an `apply` with no changes
//! still writes the ones a record lacks or holds stale, printing M1's no-changes text, without a
//! prompt, and writing nothing when every record is up to date.

mod common;

use std::os::unix::fs::MetadataExt;

use common::{Project, TOOLS, project_with};
use serde_json::{Value, json};

/// `reviewer` on `claude-code`, with the `github` tool and an owner: a team feature.
const OWNED: &str = "agents:\n  reviewer:\n    provider: claude-code\n    owner: \"@alice\"\n    workspace: ./ws\n    role: ./reviewer.md\n    tools: [github]\n";

const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";

/// What `reviewer`'s record holds after an apply of `OWNED`, in any checkout: the digests of
/// `null` (model), `"./ws"`, `"Review pull requests.\n"`, `[]` (skills),
/// `[{"transport":"stdio","name":"github","command":"npx","args":[],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_TOKEN}"}}]`,
/// `[]` (channels), `null` (budget) and `["local"]`.
fn recorded() -> Value {
    let none = "sha256-74234e98afe7498fb5daf1f36ac2d78acc339464f950703b8c019892f982b90b";
    let empty = "sha256-4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";
    json!({
        "model": none,
        "workspace": "sha256-7779f8d7cb09315754cf5349add35e03862ed6732561289fb06e0ec42fd676f4",
        "role": "sha256-3fa7301fdca8ebab479707990c59c554f17f83426b4c68ed1e575607e47f3d78",
        "skills": empty,
        "tools": "sha256-d8e8f9c8117f0d87d2a841329061585087be01f7540790e36b993b3bee0b4b2d",
        "channels": empty,
        "budget": none,
        "hosts": "sha256-410f56ffc397313bc96deb8d6ac150e99a6d2bfadcc832a6c2b1d4fbd4f96545",
    })
}

fn owned() -> Project {
    project_with(&format!("{TOOLS}{OWNED}"))
}

/// `OWNED` without its owner: no team feature.
fn unowned() -> Project {
    project_with(&format!(
        "{TOOLS}{}",
        OWNED.replace("    owner: \"@alice\"\n", "")
    ))
}

fn state(p: &Project) -> Value {
    serde_json::from_str(&p.read(".escadre/state.json")).unwrap()
}

/// The keys of `value`, in order.
fn keys(value: &Value) -> Vec<&str> {
    value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

/// Rewrites `reviewer`'s record in `.escadre/state.json` with `edit`, as a state file is written.
fn edit_record(p: &Project, edit: impl FnOnce(&mut serde_json::Map<String, Value>)) {
    let mut state = state(p);
    edit(state["agents"]["reviewer"].as_object_mut().unwrap());
    let text = serde_json::to_string_pretty(&state).unwrap() + "\n";
    std::fs::write(p.path(".escadre/state.json"), text).unwrap();
}

fn inode(p: &Project) -> u64 {
    std::fs::metadata(p.path(".escadre/state.json"))
        .unwrap()
        .ino()
}

#[test]
fn records_inputs_after_rights_only_when_the_file_uses_team_features() {
    let p = owned();
    p.escadre().args(["apply", "--yes"]).assert().success();
    let record = &state(&p)["agents"]["reviewer"];
    assert_eq!(
        keys(record),
        [
            "provider",
            "workspace",
            "owner",
            "rights",
            "inputs",
            "resources"
        ]
    );
    assert_eq!(record["inputs"], recorded());
    assert_eq!(
        keys(&record["inputs"]),
        [
            "model",
            "workspace",
            "role",
            "skills",
            "tools",
            "channels",
            "budget",
            "hosts"
        ]
    );

    let p = unowned();
    p.escadre().args(["apply", "--yes"]).assert().success();
    let text = p.read(".escadre/state.json");
    assert!(!text.contains("inputs"), "{text}");
    assert_eq!(
        keys(&state(&p)["agents"]["reviewer"]),
        ["provider", "workspace", "rights", "resources"]
    );
}

#[test]
fn still_writes_missing_or_stale_inputs_when_apply_has_no_changes() {
    let p = owned();
    p.escadre().args(["apply", "--yes"]).assert().success();
    let applied = p.read(".escadre/state.json");

    // A record written before M9 or without team features: no inputs.
    edit_record(&p, |record| {
        record.remove("inputs");
    });
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .success()
        .stderr("")
        .stdout(NO_CHANGES);
    assert_eq!(p.read(".escadre/state.json"), applied);

    // A stale digest, and no `--yes`: nothing to confirm, so no prompt and no refusal.
    edit_record(&p, |record| {
        record["inputs"]["role"] =
            json!("sha256-0000000000000000000000000000000000000000000000000000000000000000");
    });
    p.escadre()
        .arg("apply")
        .assert()
        .success()
        .stderr("")
        .stdout(NO_CHANGES);
    assert_eq!(p.read(".escadre/state.json"), applied);

    // `--json` with no `--yes`: the document of a plan without changes, and no `applied`.
    edit_record(&p, |record| {
        record.remove("inputs");
    });
    let out = p.escadre().args(["apply", "--json"]).output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        keys(&document),
        [
            "version",
            "command",
            "ok",
            "diagnostics",
            "changes",
            "summary"
        ]
    );
    assert_eq!(document["changes"], json!([]));
    assert_eq!(p.read(".escadre/state.json"), applied);
}

#[test]
fn writes_nothing_when_no_record_needs_its_inputs() {
    for p in [owned(), unowned()] {
        p.escadre().args(["apply", "--yes"]).assert().success();
        let (bytes, before) = (p.read(".escadre/state.json"), inode(&p));
        p.escadre()
            .args(["apply", "--yes"])
            .assert()
            .success()
            .stderr("")
            .stdout(NO_CHANGES);
        assert_eq!(inode(&p), before, "state.json was saved again");
        assert_eq!(p.read(".escadre/state.json"), bytes);
        assert!(!p.path(".escadre/state.json.tmp").exists());
    }
}

#[test]
fn records_the_same_inputs_in_any_checkout_whatever_the_values() {
    let (first, second) = (owned(), owned());
    first.escadre().args(["apply", "--yes"]).assert().success();
    second
        .escadre()
        .env("GITHUB_TOKEN", "canary-5d1c0e")
        .args(["apply", "--yes"])
        .assert()
        .success();
    for p in [&first, &second] {
        assert_eq!(state(p)["agents"]["reviewer"]["inputs"], recorded());
        let text = p.read(".escadre/state.json");
        assert!(
            !text.contains("s3cret") && !text.contains("canary-5d1c0e"),
            "{text}"
        );
    }
}
