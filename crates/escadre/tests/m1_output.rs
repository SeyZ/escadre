//! Pins what Escadre prints for a local agent, so SSH targets and `--json` never change it.
//! The snapshot was recorded on the M1 code. Never rewrite it to make this test pass: fix the code.

mod common;

use std::path::Path;

use common::{Project, project};

const SNAPSHOT: &str = "tests/snapshots/m1-output.txt";
const AGENT: &str = "    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n    tools: [github]\n    rights:\n      allow: [files.read, github.get_pull_request]\n      deny: [shell]\n";

/// Runs `escadre <args>` in the project and appends its exit code, stdout and stderr.
fn run(p: &Project, transcript: &mut String, args: &[&str]) {
    let out = p.escadre().args(args).output().unwrap();
    transcript.push_str(&format!(
        "$ escadre {}\n[exit {}]\n[stdout]\n{}[stderr]\n{}\n",
        args.join(" "),
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    ));
}

/// `text` with the project and home paths (canonical first) replaced by `<DIR>` and `<HOME>`.
fn clean(text: &str, p: &Project) -> String {
    let mut out = text.to_string();
    for (path, name) in [(p.dir.path(), "<DIR>"), (p.home.path(), "<HOME>")] {
        let real = std::fs::canonicalize(path).unwrap();
        out = out.replace(&*real.to_string_lossy(), name);
        out = out.replace(&*path.to_string_lossy(), name);
    }
    out
}

#[test]
fn keeps_local_output_byte_for_byte_identical_to_m1() {
    let p = project(AGENT);
    let mut t = String::new();
    run(&p, &mut t, &["validate"]);
    run(&p, &mut t, &["plan"]);
    run(&p, &mut t, &["apply"]);
    run(&p, &mut t, &["apply", "--yes"]);
    t.push_str(&format!("[state]\n{}\n", p.read(".escadre/state.json")));
    run(&p, &mut t, &["plan"]);
    std::fs::write(p.path("ws/CLAUDE.md"), "edited\n").unwrap();
    std::fs::remove_file(p.path("ws/.mcp.json")).unwrap();
    run(&p, &mut t, &["drift"]);
    run(&p, &mut t, &["plan"]);
    run(&p, &mut t, &["apply", "-y"]);
    run(&p, &mut t, &["drift"]);
    std::fs::create_dir_all(p.home.path().join(".claude")).unwrap();
    std::fs::write(
        p.home.path().join(".claude/settings.json"),
        r#"{"permissions":{"allow":["Bash"]}}"#,
    )
    .unwrap();
    run(&p, &mut t, &["plan"]);
    run(&p, &mut t, &["destroy"]);
    run(&p, &mut t, &["destroy", "--yes"]);
    run(&p, &mut t, &["plan"]);
    let config = p.read("escadre.yaml").replace("    rights:", "    rigths:");
    std::fs::write(p.path("escadre.yaml"), config).unwrap();
    run(&p, &mut t, &["validate"]);

    let actual = clean(&t, &p);
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(SNAPSHOT);
    if std::env::var_os("ESCADRE_UPDATE_SNAPSHOT").is_some() {
        std::fs::write(&path, &actual).unwrap();
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        actual == expected,
        "local output differs from {SNAPSHOT}:\n{actual}"
    );
}
