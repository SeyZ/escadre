//! DECISIONS 184: a local removal is checked against the real folder Escadre wrote the file to,
//! never against a workspace. Each repro of the Wave A reviews is here.

mod common;

use std::path::{Path, PathBuf};

use common::{Project, REVIEWER, TOOLS, project};

/// `reviewer: <label> now resolves to another folder …`, as stderr shows it.
fn elsewhere(label: &str) -> String {
    format!(
        "  ✕ reviewer: {label} now resolves to another folder than the one Escadre wrote to, so Escadre won't remove it\n    → check the links on the way to {label}, or remove it by hand\n"
    )
}

/// `reviewer: <label> has no folder recorded …`, as stderr shows it.
fn unrecorded(label: &str) -> String {
    format!(
        "  ✕ reviewer: {label} has no folder recorded in the state, so Escadre won't remove it\n    → run escadre apply with it still in escadre.yaml first, or remove it by hand\n"
    )
}

/// `p`'s `escadre.yaml` with the reviewer (and `extra` lines) at `workspace`, or no agent.
fn configure(p: &Project, workspace: Option<&str>, extra: &str) {
    let config = match workspace {
        Some(w) => format!(
            "{TOOLS}agents:\n  reviewer:\n{}{extra}",
            REVIEWER.replace("./ws", &format!("\"{w}\""))
        ),
        None => "agents: {}\n".to_string(),
    };
    std::fs::write(p.path("escadre.yaml"), config).unwrap();
}

/// The exit code and stderr of `escadre <args>` in `p`.
fn run(p: &Project, args: &[&str]) -> (Option<i32>, String) {
    let out = p.escadre().args(args).output().unwrap();
    (out.status.code(), String::from_utf8(out.stderr).unwrap())
}

/// Asserts `plan` and `apply --yes` (or `destroy --yes` when `destroy`) both refuse with `error`.
fn refused(p: &Project, destroy: bool, error: &str, case: &str) {
    let last: &[&str] = match destroy {
        true => &["destroy", "--yes"],
        false => &["apply", "--yes"],
    };
    for args in [&["plan"][..], last] {
        if destroy && args == ["plan"] {
            continue;
        }
        assert_eq!(
            run(p, args),
            (Some(1), error.to_string()),
            "{case} {args:?}"
        );
    }
}

/// Writes `content` at `path`, creating its folders.
fn put(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// Replaces the folder (or file) at `at` with a link to `to`.
fn swap(at: &Path, to: &Path) {
    match std::fs::symlink_metadata(at) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(at).unwrap(),
        Ok(_) => std::fs::remove_file(at).unwrap(),
        Err(_) => {}
    }
    std::os::unix::fs::symlink(to, at).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Edits the reviewer's record in `p`'s state with `edit`.
fn edit_record(p: &Project, edit: impl FnOnce(&mut serde_json::Value)) {
    let path = p.path(".escadre/state.json");
    let mut state: serde_json::Value = serde_json::from_str(&read(&path)).unwrap();
    edit(&mut state["agents"]["reviewer"]);
    std::fs::write(&path, state.to_string()).unwrap();
}

/// Sets each resource field `field` of the reviewer's record to `value`, or drops it.
fn set_each(p: &Project, field: &str, value: Option<&str>) {
    edit_record(p, |record| {
        for resource in record["resources"].as_object_mut().unwrap().values_mut() {
            let resource = resource.as_object_mut().unwrap();
            match value {
                Some(v) => resource.insert(field.into(), v.into()),
                None => resource.remove(field),
            };
        }
    });
}

const SKILL: &str = "---\nname: code-review\ndescription: Review code.\n---\n\nReview it.\n";

/// A reviewer with a skill, applied at `workspace`.
fn applied_with_a_skill(workspace: &str) -> Project {
    let p = project(REVIEWER);
    put(&p.path("skills/code-review/SKILL.md"), SKILL);
    configure(&p, Some(workspace), "    skills: [./skills/code-review]\n");
    assert_eq!(run(&p, &["apply", "--yes"]), (Some(0), String::new()));
    p
}

const FILES: [&str; 4] = [
    "CLAUDE.md",
    ".claude/settings.json",
    ".mcp.json",
    ".claude/skills/code-review/SKILL.md",
];

#[test]
fn destroys_and_drops_an_agent_on_a_plain_layout() {
    for drop in [false, true] {
        let p = applied_with_a_skill("./ws");
        let (code, stderr) = match drop {
            false => run(&p, &["destroy", "--yes"]),
            true => {
                configure(&p, None, "");
                run(&p, &["apply", "--yes"])
            }
        };
        assert_eq!((code, stderr.as_str()), (Some(0), ""), "{drop}");
        for file in FILES {
            assert!(!p.path("ws").join(file).exists(), "{drop} {file}");
        }
        assert!(!p.path("ws/.claude").exists(), "{drop}");
    }
}

#[test]
fn destroys_an_agent_whose_workspace_is_a_link_it_wrote_through() {
    let p = project(REVIEWER);
    std::fs::create_dir_all(p.path("real-ws")).unwrap();
    std::os::unix::fs::symlink(p.path("real-ws"), p.path("ws")).unwrap();
    assert_eq!(run(&p, &["apply", "--yes"]), (Some(0), String::new()));
    assert_eq!(run(&p, &["destroy", "--yes"]), (Some(0), String::new()));
    assert!(!p.path("real-ws/CLAUDE.md").exists());
    assert!(!p.path("real-ws/.claude").exists());
}

/// A moved project: the folders its records name are gone, so its destroy finds nothing to
/// remove there and leaves the moved files alone; and once a link stands where the project was,
/// it is refused.
#[test]
fn removes_nothing_from_a_moved_project_and_refuses_a_link_where_it_was() {
    for linked in [false, true] {
        let p = project(REVIEWER);
        assert_eq!(run(&p, &["apply", "--yes"]), (Some(0), String::new()));
        let moved = PathBuf::from(format!("{}-moved", p.dir.path().display()));
        std::fs::rename(p.dir.path(), &moved).unwrap();
        let outside = p.home.path().join("outside");
        if linked {
            put(&outside.join("ws/CLAUDE.md"), "victim\n");
            std::os::unix::fs::symlink(&outside, p.dir.path()).unwrap();
        }
        let out = p
            .escadre_in(&moved)
            .env("ESCADRE_TEST_FS_ROOTS", p.fs_roots(&[&moved]))
            .args(["destroy", "--yes"])
            .output()
            .unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        if linked {
            std::fs::remove_file(p.dir.path()).unwrap();
        }
        std::fs::rename(&moved, p.dir.path()).unwrap();
        match linked {
            false => assert_eq!(
                (out.status.code(), stderr),
                (
                    Some(0),
                    nothing_to_remove(&["CLAUDE.md", ".claude/settings.json", ".mcp.json"])
                )
            ),
            true => {
                assert_eq!(
                    (out.status.code(), stderr),
                    (Some(1), elsewhere("CLAUDE.md"))
                );
                assert_eq!(read(&outside.join("ws/CLAUDE.md")), "victim\n");
            }
        }
        assert!(p.path("ws/CLAUDE.md").exists(), "{linked}");
    }
}

/// review-wave-a R1-1 (and fix2 F3): an update that drops a skill refuses once a folder on the
/// way to it is a link, however deep.
#[test]
fn refuses_to_drop_a_skill_through_a_link() {
    for linked in [".claude/skills", ".claude/skills/code-review"] {
        let p = applied_with_a_skill("./ws");
        let outside = p.home.path().join("outside");
        let skill = match linked.ends_with("code-review") {
            true => outside.join("SKILL.md"),
            false => outside.join("code-review/SKILL.md"),
        };
        put(&skill, "victim's own skill\n");
        swap(&p.path("ws").join(linked), &outside);
        configure(&p, Some("./ws"), "");
        refused(
            &p,
            false,
            &elsewhere(".claude/skills/code-review/SKILL.md"),
            linked,
        );
        assert_eq!(read(&skill), "victim's own skill\n", "{linked}");
    }
}

/// review-wave-a R1-2: destroy refuses once `.claude` is a link to your own.
#[test]
fn refuses_to_destroy_through_a_link_to_your_own_settings() {
    let p = project(REVIEWER);
    assert_eq!(run(&p, &["apply", "--yes"]), (Some(0), String::new()));
    let yours = p.home.path().join(".claude");
    put(&yours.join("settings.json"), "{\"mine\": true}\n");
    swap(&p.path("ws/.claude"), &yours);
    refused(&p, true, &elsewhere(".claude/settings.json"), "R1-2");
    assert_eq!(read(&yours.join("settings.json")), "{\"mine\": true}\n");
    assert!(p.path("ws/CLAUDE.md").exists());
}

/// fix I3 and fix2 A, B, D2, F2, F4, F5: once the agent is dropped, a link anywhere on the way to
/// its files (the workspace itself, a folder above or below it), in or out of the project, with
/// the workspace written as is or through a link, is refused.
#[test]
fn refuses_to_remove_a_dropped_agents_files_through_a_link_anywhere_on_the_way() {
    // (case, workspace as written, the folder replaced by a link, from its root, the first file
    // refused)
    let cases = [
        ("I3-1", "ALIAS/ws", "ws/.claude", ".claude/settings.json"),
        (
            "I3-2",
            "~/ws/reviewer",
            "ws/reviewer/.claude",
            ".claude/settings.json",
        ),
        ("A", "./agents/reviewer", "agents/reviewer", "CLAUDE.md"),
        ("B", "./agents/reviewer", "agents", "CLAUDE.md"),
        ("D2", "~/ws/reviewer", "ws/reviewer", "CLAUDE.md"),
        ("F2", "./x/.claude/reviewer", "x/.claude", "CLAUDE.md"),
        ("F4", ".", ".claude", ".claude/settings.json"),
        (
            "F5",
            "~/.claude",
            ".claude/.claude",
            ".claude/settings.json",
        ),
    ];
    for (case, written, swapped, first) in cases {
        let p = project(REVIEWER);
        let alias = p.home.path().join("alias");
        std::os::unix::fs::symlink(p.dir.path(), &alias).unwrap();
        let written = written.replace("ALIAS", &alias.to_string_lossy());
        configure(&p, Some(&written), "    skills: [./skills/code-review]\n");
        put(&p.path("skills/code-review/SKILL.md"), SKILL);
        assert_eq!(
            run(&p, &["apply", "--yes"]),
            (Some(0), String::new()),
            "{case}"
        );
        let root = match written.starts_with('~') {
            true => p.home.path().to_path_buf(),
            false => p.dir.path().to_path_buf(),
        };
        let workspace = match written.strip_prefix(&*alias.to_string_lossy()) {
            Some(rest) => p.dir.path().join(rest.trim_start_matches('/')),
            None => root.join(written.trim_start_matches("~/").trim_start_matches("./")),
        };
        let swapped = root.join(swapped);
        // Where the link leads: each of the agent's files reached through it, the victim's own.
        let outside = p.home.path().join("outside");
        let reached: Vec<PathBuf> = FILES
            .iter()
            .filter_map(|file| {
                Some(outside.join(workspace.join(file).strip_prefix(&swapped).ok()?))
            })
            .collect();
        for victim in &reached {
            put(victim, "victim\n");
        }
        swap(&swapped, &outside);
        configure(&p, None, "");
        refused(&p, false, &elsewhere(first), case);
        for victim in &reached {
            assert_eq!(read(victim), "victim\n", "{case} {}", victim.display());
        }
    }
}

/// fix2 K and K2: a declared agent whose workspace moved removes its old files only from the
/// folders it wrote them to, in or out of the project.
#[test]
fn refuses_to_remove_a_moved_workspaces_old_files_through_a_link() {
    for (case, old, new) in [
        ("K", "~/ws/reviewer", "~/ws2/reviewer"),
        ("K2", "./agents/a", "./agents/b"),
    ] {
        let p = project(REVIEWER);
        configure(&p, Some(old), "");
        assert_eq!(
            run(&p, &["apply", "--yes"]),
            (Some(0), String::new()),
            "{case}"
        );
        configure(&p, Some(new), "");
        let outside = p.home.path().join("outside/.claude");
        put(&outside.join("settings.json"), "victim\n");
        let old = match old.strip_prefix("~/") {
            Some(rest) => p.home.path().join(rest),
            None => p.path(old),
        };
        swap(&old.join(".claude"), &outside);
        refused(&p, false, &elsewhere(".claude/settings.json"), case);
        assert_eq!(read(&outside.join("settings.json")), "victim\n", "{case}");
    }
}

/// fix3 X1 (P1): a workspace written through a link, whose parent is then swapped for a link
/// elsewhere, once the agent is dropped.
#[test]
fn refuses_to_remove_a_dropped_agents_files_once_a_folder_above_its_workspace_leads_elsewhere() {
    let p = project(REVIEWER);
    let alias = p.home.path().join("alias");
    std::os::unix::fs::symlink(p.dir.path(), &alias).unwrap();
    configure(&p, Some(&format!("{}/wsdir/reviewer", alias.display())), "");
    assert_eq!(run(&p, &["apply", "--yes"]), (Some(0), String::new()));
    configure(&p, None, "");
    let outside = p.home.path().join("outside");
    for file in &FILES[..3] {
        put(&outside.join("reviewer").join(file), "victim\n");
    }
    std::fs::rename(p.path("wsdir"), p.path("wsdir.orig")).unwrap();
    std::os::unix::fs::symlink(&outside, p.path("wsdir")).unwrap();
    refused(&p, false, &elsewhere("CLAUDE.md"), "X1");
    for file in &FILES[..3] {
        assert_eq!(
            read(&outside.join("reviewer").join(file)),
            "victim\n",
            "{file}"
        );
    }
}

/// fix3 X3 (P1): a home reached through a link, then a folder in it swapped for a link, while
/// the agent is still declared.
#[test]
fn refuses_to_destroy_through_a_home_reached_by_a_link() {
    let p = project(REVIEWER);
    let home = p.path("home-link");
    std::os::unix::fs::symlink(p.home.path(), &home).unwrap();
    configure(&p, Some("~/ws/reviewer"), "");
    let escadre = |args: &[&str]| {
        let out = p.escadre().env("HOME", &home).args(args).output().unwrap();
        (out.status.code(), String::from_utf8(out.stderr).unwrap())
    };
    assert_eq!(escadre(&["apply", "--yes"]), (Some(0), String::new()));
    let outside = p.home.path().join("outside");
    for file in &FILES[..3] {
        put(&outside.join("reviewer").join(file), "victim\n");
    }
    std::fs::rename(p.home.path().join("ws"), p.home.path().join("ws.orig")).unwrap();
    std::os::unix::fs::symlink(&outside, p.home.path().join("ws")).unwrap();
    assert_eq!(
        escadre(&["destroy", "--yes"]),
        (Some(1), elsewhere("CLAUDE.md"))
    );
    for file in &FILES[..3] {
        assert_eq!(
            read(&outside.join("reviewer").join(file)),
            "victim\n",
            "{file}"
        );
    }
}

/// fix3 P2: a hand-edited `workspace` decides nothing: whatever it says, for a dropped agent
/// and a declared one, a link on the way to its files is refused.
#[test]
fn refuses_through_a_link_whatever_the_recorded_workspace_says() {
    let values = [
        "agents/reviewer",
        "HOME/outside",
        "DIR/agents/other",
        "/nonexistent/x",
        "/",
        "DIR",
        "DIR/ws/.claude",
        "HOME/.claude",
        "",
    ];
    for value in values {
        for home_link in [false, true] {
            for drop in [false, true] {
                let case = format!("{value:?} home_link={home_link} drop={drop}");
                let p = applied_with_a_skill("./ws");
                let home = p.home.path();
                let real = |path: &Path| std::fs::canonicalize(path).unwrap();
                let value = value
                    .replace("HOME", &real(home).to_string_lossy())
                    .replace("DIR", &real(p.dir.path()).to_string_lossy());
                edit_record(&p, |record| {
                    let record = record.as_object_mut().unwrap();
                    match value.is_empty() {
                        true => record.remove("workspace"),
                        false => record.insert("workspace".into(), value.as_str().into()),
                    };
                });
                // `.claude -> ~/.claude`, or the workspace itself `-> ~`.
                let (linked, first) = match home_link {
                    false => (p.path("ws/.claude"), ".claude/settings.json"),
                    true => (p.path("ws"), "CLAUDE.md"),
                };
                let victims: Vec<PathBuf> = FILES
                    .iter()
                    .filter_map(|f| {
                        let rest = p.path("ws").join(f);
                        let rest = rest.strip_prefix(&linked).ok()?;
                        Some(match home_link {
                            false => home.join(".claude").join(rest),
                            true => home.join(rest),
                        })
                    })
                    .collect();
                for victim in &victims {
                    put(victim, "victim\n");
                }
                let to = match home_link {
                    false => home.join(".claude"),
                    true => home.to_path_buf(),
                };
                swap(&linked, &to);
                let (code, stderr) = match drop {
                    true => {
                        configure(&p, None, "");
                        run(&p, &["apply", "--yes"])
                    }
                    false => run(&p, &["destroy", "--yes"]),
                };
                assert_eq!(code, Some(1), "{case}: {stderr}");
                if drop || !home_link {
                    assert_eq!(stderr, elsewhere(first), "{case}");
                }
                for victim in &victims {
                    assert_eq!(read(victim), "victim\n", "{case} {}", victim.display());
                }
            }
        }
    }
}

/// fix3 P2: the declared agent's update that drops a skill, with a
/// hand-edited `workspace`.
#[test]
fn refuses_to_drop_a_skill_through_a_link_whatever_the_recorded_workspace_says() {
    let p = applied_with_a_skill("./ws");
    let elsewhere_ws = p.home.path().join("outside");
    edit_record(&p, |record| {
        record["workspace"] = elsewhere_ws.to_string_lossy().as_ref().into();
    });
    let outside = p.home.path().join("s2");
    put(&outside.join("code-review/SKILL.md"), "victim\n");
    swap(&p.path("ws/.claude/skills"), &outside);
    configure(&p, Some("./ws"), "");
    refused(
        &p,
        false,
        &elsewhere(".claude/skills/code-review/SKILL.md"),
        "skill",
    );
    assert_eq!(read(&outside.join("code-review/SKILL.md")), "victim\n");
}

/// DECISIONS 184 (c): a record without a real folder (written before it, or hand-edited) gets
/// no local removal; applying with the agent still declared fills it in, and the removal then
/// goes through.
#[test]
fn removes_an_old_records_files_only_once_an_apply_recorded_their_folder() {
    let p = applied_with_a_skill("./ws");
    set_each(&p, "folder", None);
    configure(&p, None, "");
    refused(&p, false, &unrecorded("CLAUDE.md"), "dropped");
    assert!(p.path("ws/CLAUDE.md").exists());
    configure(&p, Some("./ws"), "    skills: [./skills/code-review]\n");
    assert_eq!(run(&p, &["apply", "--yes"]), (Some(0), String::new()));
    configure(&p, None, "");
    assert_eq!(run(&p, &["apply", "--yes"]), (Some(0), String::new()));
    for file in FILES {
        assert!(!p.path("ws").join(file).exists(), "{file}");
    }
}

/// DECISIONS 184 (d): a hand-edited real folder only names the folder a removal may happen in.
#[test]
fn refuses_to_remove_from_another_folder_than_the_recorded_one() {
    let p = project(REVIEWER);
    assert_eq!(run(&p, &["apply", "--yes"]), (Some(0), String::new()));
    set_each(&p, "folder", Some("/"));
    refused(&p, true, &elsewhere("CLAUDE.md"), "folder /");
    assert!(p.path("ws/CLAUDE.md").exists());
}

/// The warnings of DECISIONS 185 (a), 186 (b) for `labels`, as stderr shows them.
fn nothing_to_remove(labels: &[&str]) -> String {
    labels
        .iter()
        .map(|label| {
            format!("  ! reviewer: {label} isn't there anymore, so Escadre had nothing to remove\n")
        })
        .collect()
}

/// DECISIONS 186 (b): a removal that finds nothing says so, for a deleted workspace, a deleted
/// file and a dangling link on the way.
#[test]
fn warns_when_a_removal_finds_nothing_to_remove() {
    let all = ["CLAUDE.md", ".claude/settings.json", ".mcp.json"];
    // (case, what's done after apply, whether the agent is dropped, the labels warned)
    type Case<'a> = (&'a str, fn(&Project), bool, &'a [&'a str]);
    let cases: [Case; 3] = [
        (
            "workspace",
            |p| std::fs::remove_dir_all(p.path("ws")).unwrap(),
            false,
            &all,
        ),
        (
            "file",
            |p| std::fs::remove_file(p.path("ws/CLAUDE.md")).unwrap(),
            true,
            &["CLAUDE.md"],
        ),
        (
            "dangling",
            |p| swap(&p.path("ws/.claude"), &p.home.path().join("nowhere")),
            false,
            &[".claude/settings.json"],
        ),
    ];
    for (case, change, drop, warned) in cases {
        let p = project(REVIEWER);
        assert_eq!(run(&p, &["apply", "--yes"]), (Some(0), String::new()));
        change(&p);
        let outcome = match drop {
            true => {
                configure(&p, None, "");
                run(&p, &["apply", "--yes"])
            }
            false => run(&p, &["destroy", "--yes"]),
        };
        assert_eq!(outcome, (Some(0), nothing_to_remove(warned)), "{case}");
        assert!(!p.path("ws/.mcp.json").exists(), "{case}");
    }
}

/// review-redesign m1, DECISIONS 186 (c): a link that loops on the way to a file is refused at
/// plan time, before anything is removed, so destroy never stops halfway.
#[test]
fn refuses_a_looping_link_before_removing_anything() {
    let p = project(REVIEWER);
    assert_eq!(run(&p, &["apply", "--yes"]), (Some(0), String::new()));
    std::fs::remove_dir_all(p.path("ws/.claude")).unwrap();
    std::os::unix::fs::symlink(".claude", p.path("ws/.claude")).unwrap();
    // A declared plan already refuses the link on its way to a write (DECISIONS 177 (b)); a
    // destroy, and a plan or apply once the agent is dropped, refuse the loop.
    let dropped = |args: &[&str]| {
        configure(&p, None, "");
        let outcome = run(&p, args);
        configure(&p, Some("./ws"), "");
        outcome
    };
    for (args, outcome) in [
        (&["destroy", "--yes"][..], run(&p, &["destroy", "--yes"])),
        (&["plan"], dropped(&["plan"])),
        (&["apply", "--yes"], dropped(&["apply", "--yes"])),
    ] {
        let (code, stderr) = outcome;
        assert_eq!(code, Some(1), "{args:?}: {stderr}");
        assert!(
            stderr.starts_with(
                "  ✕ reviewer: .claude/settings.json goes through a link Escadre can't follow ("
            ),
            "{args:?}: {stderr}"
        );
        assert!(
            stderr.ends_with(
                "), so Escadre won't remove it\n    → fix the links on the way to .claude/settings.json\n"
            ),
            "{args:?}: {stderr}"
        );
    }
    assert!(p.path("ws/CLAUDE.md").exists());
    assert!(p.path("ws/.mcp.json").exists());
}
