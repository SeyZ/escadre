//! `escadre owners` (M9 spec §8, §4.1 `owners/*`): which files of which owned agents get a
//! CODEOWNERS line, from which root, with which owners, and how the lines are laid out.

mod common;

use std::path::Path;

use common::{fake, resolver, test_host, write_fixture};
use escadre_core::{
    OWNERS_HEADER, OwnersLine, OwnersOutput, code_owners, load_config, render_owners,
    repository_root, resolve_config,
};
use escadre_provider::{Diagnostic, Location, PathSegment};
use serde_json::json;
use tempfile::TempDir;

const PATTERN_FIX: &str = "rename it, or add a line for it by hand";
const LINK_FIX: &str = "point escadre.yaml at the real path";

/// `escadre.yaml` at `config` under `dir` (which must load and resolve cleanly with the `fake`
/// provider), then its owners lines with the `--add` owners `add`.
fn owners_of(dir: &Path, config: &str, add: &[&str]) -> OwnersOutput {
    let loaded = load_config(&dir.join(config), "escadre.yaml");
    assert_eq!(loaded.diagnostics, vec![]);
    let config = loaded.config.unwrap();
    let resolution = resolve_config(&config, &resolver([fake().arc()]), &test_host());
    assert_eq!(resolution.all_diagnostics(), vec![]);
    let add: Vec<String> = add.iter().map(|owner| owner.to_string()).collect();
    code_owners(&config, &resolution.agents, &add, "/home/test")
}

/// A temp dir holding `files`, with an empty `.git` directory at its top.
fn repository(files: &[(&str, &str)]) -> TempDir {
    let dir = write_fixture(files);
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    dir
}

/// A temp dir holding `files`, checked to be in no git repository.
fn outside_any_repository(files: &[(&str, &str)]) -> TempDir {
    let dir = write_fixture(files);
    assert!(
        dir.path().ancestors().all(|a| !a.join(".git").exists()),
        "the temp dir {} must not be inside a git repository",
        dir.path().display()
    );
    dir
}

fn line(path: &str, owners: &[&str]) -> OwnersLine {
    OwnersLine {
        path: path.into(),
        owners: owners.iter().map(|o| o.to_string()).collect(),
    }
}

fn at(segments: &[PathSegment]) -> Vec<PathSegment> {
    segments.to_vec()
}

fn key(key: &str) -> PathSegment {
    PathSegment::from(key)
}

fn location(line: usize, col: usize) -> Location {
    Location {
        file: "escadre.yaml".into(),
        line,
        col,
    }
}

#[test]
fn finds_the_nearest_directory_that_holds_git_as_a_directory_or_a_file() {
    let dir = write_fixture(&[
        ("outer/.git/HEAD", "ref: refs/heads/main\n"),
        ("outer/inner/.git", "gitdir: ../.git/worktrees/inner\n"),
        ("outer/inner/deep/x", ""),
        ("outer/plain/x", ""),
    ]);
    let outer = dir.path().join("outer");
    assert_eq!(
        repository_root(&outer.join("inner/deep")),
        Some(outer.join("inner"))
    );
    assert_eq!(
        repository_root(&outer.join("inner")),
        Some(outer.join("inner"))
    );
    assert_eq!(repository_root(&outer.join("plain")), Some(outer.clone()));
    assert_eq!(repository_root(&outer), Some(outer.clone()));
    let lone = outside_any_repository(&[("x", "")]);
    assert_eq!(repository_root(lone.path()), None);
}

#[test]
fn lists_each_owned_agents_role_then_its_skill_directories_from_the_repository_root() {
    let dir = repository(&[
        ("fleet/roles/support.md", "Help.\n"),
        ("fleet/roles/reviewer.md", "Review.\n"),
        ("fleet/skills/triage/SKILL.md", "Triage.\n"),
        ("fleet/skills/escalate/SKILL.md", "Escalate.\n"),
        (
            "fleet/escadre.yaml",
            "agents:\n  support:\n    provider: fake\n    owner: \"@acme/support\"\n    role: ./roles/support.md\n    skills: [./skills/triage, ./skills/escalate/]\n  reviewer:\n    provider: fake\n    owner: \"@alice\"\n    role: roles/reviewer.md\n",
        ),
    ]);
    assert_eq!(
        owners_of(dir.path(), "fleet/escadre.yaml", &[]),
        OwnersOutput {
            lines: vec![
                line("/fleet/roles/support.md", &["@acme/support"]),
                line("/fleet/skills/triage/", &["@acme/support"]),
                line("/fleet/skills/escalate/", &["@acme/support"]),
                line("/fleet/roles/reviewer.md", &["@alice"]),
            ],
            diagnostics: vec![],
        }
    );
}

#[test]
fn lists_every_owner_of_a_shared_skill_directory_in_config_order_then_the_add_owners() {
    let dir = repository(&[
        ("roles/support.md", "Help.\n"),
        ("roles/triager.md", "Triage.\n"),
        ("skills/triage/SKILL.md", "Triage.\n"),
        (
            "escadre.yaml",
            "agents:\n  support:\n    provider: fake\n    owner: \"@acme/support\"\n    role: ./roles/support.md\n    skills: [./skills/triage]\n  triager:\n    provider: fake\n    owner: bob@acme.com\n    role: ./roles/triager.md\n    skills: [./skills/triage]\n",
        ),
    ]);
    assert_eq!(
        owners_of(dir.path(), "escadre.yaml", &["@acme/platform"]).lines,
        [
            line("/roles/support.md", &["@acme/support", "@acme/platform"]),
            line(
                "/skills/triage/",
                &["@acme/support", "bob@acme.com", "@acme/platform"]
            ),
            line("/roles/triager.md", &["bob@acme.com", "@acme/platform"]),
        ]
    );
}

#[test]
fn deduplicates_owners_case_insensitively_keeping_the_first_spelling() {
    let dir = repository(&[
        ("roles/shared.md", "Share.\n"),
        ("roles/platform.md", "Run it.\n"),
        (
            "escadre.yaml",
            "agents:\n  first:\n    provider: fake\n    owner: \"@Alice\"\n    role: ./roles/shared.md\n  second:\n    provider: fake\n    owner: \"@alice\"\n    role: ./roles/shared.md\n  platform:\n    provider: fake\n    owner: \"@Acme/Platform\"\n    role: ./roles/platform.md\n",
        ),
    ]);
    let add = ["@acme/platform", "BOB@acme.com", "bob@ACME.com"];
    assert_eq!(
        owners_of(dir.path(), "escadre.yaml", &add).lines,
        [
            line(
                "/roles/shared.md",
                &["@Alice", "@acme/platform", "BOB@acme.com"]
            ),
            line("/roles/platform.md", &["@Acme/Platform", "BOB@acme.com"]),
        ]
    );
}

#[test]
fn leaves_out_agents_without_an_owner() {
    let dir = repository(&[
        ("roles/helper.md", "Help.\n"),
        ("roles/reviewer.md", "Review.\n"),
        ("skills/triage/SKILL.md", "Triage.\n"),
        (
            "escadre.yaml",
            "agents:\n  helper:\n    provider: fake\n    role: ./roles/helper.md\n    skills: [./skills/triage]\n  reviewer:\n    provider: fake\n    owner: \"@alice\"\n    role: ./roles/reviewer.md\n    skills: [./skills/triage]\n",
        ),
    ]);
    assert_eq!(
        owners_of(dir.path(), "escadre.yaml", &["@acme/platform"]),
        OwnersOutput {
            lines: vec![
                line("/roles/reviewer.md", &["@alice", "@acme/platform"]),
                line("/skills/triage/", &["@alice", "@acme/platform"]),
            ],
            diagnostics: vec![],
        }
    );
}

#[test]
fn has_no_line_when_no_agent_has_an_owner() {
    let dir = repository(&[
        ("roles/helper.md", "Help.\n"),
        (
            "escadre.yaml",
            "agents:\n  helper:\n    provider: fake\n    role: ./roles/helper.md\n",
        ),
    ]);
    assert_eq!(
        owners_of(dir.path(), "escadre.yaml", &["@acme/platform"]),
        OwnersOutput::default()
    );
}

#[test]
fn skips_paths_with_a_space_or_a_character_codeowners_reads_as_a_pattern() {
    let names = [
        "triage [old]",
        "a*b",
        "a?b",
        "a[b",
        "a]b",
        "a!b",
        "a\\b",
        "a#b",
        "a\tb",
        // Whitespace that is neither a space nor a control character.
        "a\u{a0}b",
        "a\u{3000}b",
    ];
    let mut files: Vec<(String, String)> = names
        .iter()
        .map(|n| (format!("skills/{n}/SKILL.md"), "Skill.\n".to_string()))
        .collect();
    files.push(("skills/plain/SKILL.md".into(), "Skill.\n".into()));
    files.push(("roles/a b.md".into(), "Review.\n".into()));
    files.push(("roles/triager.md".into(), "Triage.\n".into()));
    // JSON strings are YAML double-quoted scalars, so `\` and the tab are written escaped.
    let items: String = names
        .iter()
        .map(|n| format!("      - {}\n", json!(format!("skills/{n}"))))
        .collect();
    let config = format!(
        "agents:\n  reviewer:\n    provider: fake\n    owner: \"@alice\"\n    role: \"./roles/a b.md\"\n  triager:\n    provider: fake\n    owner: \"@bob\"\n    role: ./roles/triager.md\n    skills:\n{items}      - ./skills/plain\n"
    );
    files.push(("escadre.yaml".into(), config));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let dir = repository(&files);
    let pattern = |written: &str, path: Vec<PathSegment>, agent: &str, location: Location| {
        Diagnostic::warning(
            "owners/pattern-path",
            format!("{written} has characters CODEOWNERS reads as a pattern, so it gets no line"),
        )
        .with_fix(PATTERN_FIX)
        .with_agent(agent)
        .with_path(path)
        .with_location(location)
    };
    let mut expected = vec![pattern(
        "./roles/a b.md",
        at(&[key("agents"), key("reviewer"), key("role")]),
        "reviewer",
        location(5, 5),
    )];
    for (i, name) in names.iter().enumerate() {
        // The message leaves the tab out, as it does every control character.
        expected.push(pattern(
            &format!("skills/{}", name.replace('\t', "")),
            at(&[
                key("agents"),
                key("triager"),
                key("skills"),
                PathSegment::Index(i),
            ]),
            "triager",
            location(11 + i, 9),
        ));
    }
    assert_eq!(
        owners_of(dir.path(), "escadre.yaml", &[]),
        OwnersOutput {
            lines: vec![
                line("/roles/triager.md", &["@bob"]),
                line("/skills/plain/", &["@bob"]),
            ],
            diagnostics: expected,
        }
    );
}

#[test]
fn skips_files_outside_the_repository_naming_them_as_written() {
    let dir = write_fixture(&[
        ("repo/roles/reviewer.md", "Review.\n"),
        ("shared/triage/SKILL.md", "Triage.\n"),
        ("shared/roles/triager.md", "Triage.\n"),
        (
            "repo/escadre.yaml",
            "agents:\n  reviewer:\n    provider: fake\n    owner: \"@alice\"\n    role: ./roles/reviewer.md\n    skills: [../shared/triage]\n  triager:\n    provider: fake\n    owner: \"@bob\"\n    role: ../shared/roles/triager.md\n",
        ),
    ]);
    std::fs::create_dir(dir.path().join("repo/.git")).unwrap();
    let outside = |written: &str, path: Vec<PathSegment>, agent: &str, location: Location| {
        Diagnostic::warning(
            "owners/outside-repo",
            format!("{written} is outside the repository, so CODEOWNERS can't cover it"),
        )
        .with_agent(agent)
        .with_path(path)
        .with_location(location)
    };
    assert_eq!(
        owners_of(dir.path(), "repo/escadre.yaml", &["@acme/platform"]),
        OwnersOutput {
            lines: vec![line("/roles/reviewer.md", &["@alice", "@acme/platform"])],
            diagnostics: vec![
                outside(
                    "../shared/triage",
                    at(&[
                        key("agents"),
                        key("reviewer"),
                        key("skills"),
                        PathSegment::Index(0)
                    ]),
                    "reviewer",
                    location(6, 14),
                ),
                outside(
                    "../shared/roles/triager.md",
                    at(&[key("agents"), key("triager"), key("role")]),
                    "triager",
                    location(10, 5),
                ),
            ],
        }
    );
}

#[test]
fn takes_paths_from_the_config_directory_outside_a_repository() {
    let dir = outside_any_repository(&[
        ("project/roles/reviewer.md", "Review.\n"),
        ("project/skills/triage/SKILL.md", "Triage.\n"),
        ("shared/escalate/SKILL.md", "Escalate.\n"),
        (
            "project/escadre.yaml",
            "agents:\n  reviewer:\n    provider: fake\n    owner: \"@alice\"\n    role: ./roles/reviewer.md\n    skills: [./skills/triage, ../shared/escalate]\n",
        ),
    ]);
    assert_eq!(
        owners_of(dir.path(), "project/escadre.yaml", &[]),
        OwnersOutput {
            lines: vec![
                line("/roles/reviewer.md", &["@alice"]),
                line("/skills/triage/", &["@alice"]),
            ],
            diagnostics: vec![
                Diagnostic::warning(
                    "owners/no-repo",
                    "escadre.yaml isn't in a git repository, so paths are relative to its directory",
                ),
                Diagnostic::warning(
                    "owners/outside-repo",
                    "../shared/escalate is outside the repository, so CODEOWNERS can't cover it",
                )
                .with_agent("reviewer")
                .with_path(at(&[
                    key("agents"),
                    key("reviewer"),
                    key("skills"),
                    PathSegment::Index(1)
                ]))
                .with_location(location(6, 31)),
            ],
        }
    );
}

#[test]
fn pads_each_path_to_the_longest_plus_two_spaces_under_the_header() {
    let lines = [
        line("/roles/support.md", &["@acme/support", "@acme/platform"]),
        line("/roles/reviewer.md", &["@alice", "@acme/platform"]),
        line(
            "/roles/researcher.md",
            &["@acme/research", "@acme/platform"],
        ),
    ];
    assert_eq!(
        render_owners(&lines),
        "# Generated by escadre owners. Keep these lines last: in CODEOWNERS the last matching line wins.\n/roles/support.md     @acme/support @acme/platform\n/roles/reviewer.md    @alice @acme/platform\n/roles/researcher.md  @acme/research @acme/platform\n"
    );
    // Padding counts characters, not bytes.
    assert_eq!(
        render_owners(&[line("/rôles/a.md", &["@a"]), line("/roles/bb.md", &["@b"])]),
        format!("{OWNERS_HEADER}\n/rôles/a.md   @a\n/roles/bb.md  @b\n")
    );
}

#[test]
fn prints_the_header_alone_without_lines() {
    assert_eq!(
        render_owners(&[]),
        "# Generated by escadre owners. Keep these lines last: in CODEOWNERS the last matching line wins.\n"
    );
}

#[test]
fn serializes_each_line_as_its_path_and_owners() {
    let support = line("/roles/support.md", &["@acme/support", "@acme/platform"]);
    let value = serde_json::to_value(&support).unwrap();
    assert_eq!(
        value,
        json!({ "path": "/roles/support.md", "owners": ["@acme/support", "@acme/platform"] })
    );
    assert_eq!(
        serde_json::from_value::<OwnersLine>(value).unwrap(),
        support
    );
}

#[test]
fn skips_paths_with_characters_that_render_as_nothing_naming_them_without_those() {
    // A bidi override, a zero-width space or an escape would make the line read as another
    // path in a review, so such a path gets no line either, and the warning names it without
    // them (DECISIONS 163 (c)).
    let names = ["a\u{202e}b", "a\u{200b}b", "a\u{1b}[31mb"];
    let mut files: Vec<(String, String)> = names
        .iter()
        .map(|n| (format!("repo/skills/{n}/SKILL.md"), "Skill.\n".to_string()))
        .collect();
    files.push(("repo/roles/triager.md".into(), "Triage.\n".into()));
    files.push(("shared/x\u{202e}y/SKILL.md".into(), "Skill.\n".into()));
    let items: String = names
        .iter()
        .map(|n| format!("      - {}\n", json!(format!("skills/{n}"))))
        .collect();
    files.push((
        "repo/escadre.yaml".into(),
        format!(
            "agents:\n  triager:\n    provider: fake\n    owner: \"@bob\"\n    role: ./roles/triager.md\n    skills:\n{items}      - {}\n",
            json!("../shared/x\u{202e}y")
        ),
    ));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let dir = write_fixture(&files);
    std::fs::create_dir(dir.path().join("repo/.git")).unwrap();
    let out = owners_of(dir.path(), "repo/escadre.yaml", &[]);
    assert_eq!(out.lines, [line("/roles/triager.md", &["@bob"])]);
    let messages: Vec<(&str, &str, Vec<PathSegment>)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.message.as_str(), d.path.clone()))
        .collect();
    let skill = |i| {
        at(&[
            key("agents"),
            key("triager"),
            key("skills"),
            PathSegment::Index(i),
        ])
    };
    let pattern = "has characters CODEOWNERS reads as a pattern, so it gets no line";
    assert_eq!(
        messages,
        [
            (
                "owners/pattern-path",
                &*format!("skills/ab {pattern}"),
                skill(0)
            ),
            (
                "owners/pattern-path",
                &*format!("skills/ab {pattern}"),
                skill(1)
            ),
            (
                "owners/pattern-path",
                &*format!("skills/a[31mb {pattern}"),
                skill(2)
            ),
            (
                "owners/outside-repo",
                "../shared/xy is outside the repository, so CODEOWNERS can't cover it",
                skill(3)
            ),
        ]
    );
}

#[test]
fn hides_a_path_that_looks_like_a_secret_in_its_warning() {
    let token = "ghp_0123456789abcdefghijABCDEFGHIJ012345";
    let dir = write_fixture(&[
        ("repo/roles/triager.md", "Triage.\n"),
        (&format!("shared/{token}/SKILL.md"), "Skill.\n"),
        (
            "repo/escadre.yaml",
            &format!(
                "agents:\n  triager:\n    provider: fake\n    owner: \"@bob\"\n    role: ./roles/triager.md\n    skills: [../shared/{token}]\n"
            ),
        ),
    ]);
    std::fs::create_dir(dir.path().join("repo/.git")).unwrap();
    let out = owners_of(dir.path(), "repo/escadre.yaml", &[]);
    let messages: Vec<&str> = out.diagnostics.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "a file (it looks like it holds a secret, so it isn't shown) is outside the repository, so CODEOWNERS can't cover it"
        ]
    );
}

#[test]
fn skips_paths_that_go_through_a_link() {
    // A link is stored as a link, so a line for it covers neither what it points to nor, with
    // a trailing `/`, the link itself (DECISIONS 163 (a)).
    use std::os::unix::fs::symlink;
    let dir = repository(&[
        ("shared/triage/SKILL.md", "Triage.\n"),
        ("shared/support.md", "Help.\n"),
        ("shared/skills/escalate/SKILL.md", "Escalate.\n"),
        ("fleet/skills/plain/SKILL.md", "Plain.\n"),
        ("fleet/roles/reviewer.md", "Review.\n"),
        (
            "fleet/escadre.yaml",
            "agents:\n  support:\n    provider: fake\n    owner: \"@acme/support\"\n    role: ./roles/support.md\n    skills: [./triage, ./linked/escalate/, ./skills/plain]\n  reviewer:\n    provider: fake\n    owner: \"@alice\"\n    role: ./roles/reviewer.md\n",
        ),
    ]);
    let fleet = dir.path().join("fleet");
    // A skill directory that is a link, a role file that is one, and a parent directory that is.
    symlink("../shared/triage", fleet.join("triage")).unwrap();
    symlink("../../shared/support.md", fleet.join("roles/support.md")).unwrap();
    symlink("../shared/skills", fleet.join("linked")).unwrap();
    let link = |written: &str, path: Vec<PathSegment>, location: Location| {
        Diagnostic::warning(
            "owners/link",
            format!(
                "{written} goes through a link, so a CODEOWNERS line can't cover what it points to"
            ),
        )
        .with_fix(LINK_FIX)
        .with_agent("support")
        .with_path(path)
        .with_location(location)
    };
    let skill = |i| {
        at(&[
            key("agents"),
            key("support"),
            key("skills"),
            PathSegment::Index(i),
        ])
    };
    assert_eq!(
        owners_of(dir.path(), "fleet/escadre.yaml", &[]),
        OwnersOutput {
            lines: vec![
                line("/fleet/skills/plain/", &["@acme/support"]),
                line("/fleet/roles/reviewer.md", &["@alice"]),
            ],
            diagnostics: vec![
                link(
                    "./roles/support.md",
                    at(&[key("agents"), key("support"), key("role")]),
                    location(5, 5),
                ),
                link("./triage", skill(0), location(6, 14)),
                link("./linked/escalate/", skill(1), location(6, 24)),
            ],
        }
    );
}

#[cfg(unix)]
#[test]
fn names_the_config_file_it_read_in_the_link_fix() {
    use std::os::unix::fs::symlink;
    let dir = repository(&[
        ("shared/support.md", "Help.\n"),
        (
            "fleets/eu.yaml",
            "agents:\n  support:\n    provider: fake\n    owner: \"@acme/support\"\n    role: ./support.md\n",
        ),
    ]);
    symlink("../shared/support.md", dir.path().join("fleets/support.md")).unwrap();
    let out = owners_of(dir.path(), "fleets/eu.yaml", &[]);
    assert_eq!(out.diagnostics.len(), 1, "{:?}", out.diagnostics);
    assert_eq!(
        out.diagnostics[0].fix.as_deref(),
        Some("point eu.yaml at the real path")
    );
}

/// Whether the filesystem holding `dir` finds a file by a name spelled in another case.
fn ignores_case(dir: &Path) -> bool {
    std::fs::write(dir.join("Probe"), "").unwrap();
    let found = dir.join("pROBE").exists();
    std::fs::remove_file(dir.join("Probe")).unwrap();
    found
}

#[test]
fn skips_paths_spelled_in_another_case_than_on_disk() {
    // GitHub matches CODEOWNERS paths case exactly, so on a filesystem that ignores case a path
    // spelled otherwise than on disk would get a line that matches nothing (DECISIONS 163 (b)).
    let dir = repository(&[
        ("fleet/Roles/Support.md", "Help.\n"),
        ("fleet/skills/TRIAGE/SKILL.md", "Triage.\n"),
        ("fleet/skills/plain/SKILL.md", "Plain.\n"),
    ]);
    let fleet = dir.path().join("fleet");
    if !ignores_case(&fleet) {
        // The written paths wouldn't resolve, so there's nothing to warn about.
        return;
    }
    std::fs::write(
        fleet.join("escadre.yaml"),
        "agents:\n  support:\n    provider: fake\n    owner: \"@acme/support\"\n    role: ./roles/support.md\n    skills: [./skills/triage/, ./skills/plain]\n",
    )
    .unwrap();
    let case = |written: &str, disk: &str, path: Vec<PathSegment>, location: Location| {
        Diagnostic::warning(
            "owners/case",
            format!("{written} is spelled {disk} on disk, and CODEOWNERS matches case exactly"),
        )
        .with_fix(format!("write it as {disk}"))
        .with_agent("support")
        .with_path(path)
        .with_location(location)
    };
    assert_eq!(
        owners_of(dir.path(), "fleet/escadre.yaml", &[]),
        OwnersOutput {
            lines: vec![line("/fleet/skills/plain/", &["@acme/support"])],
            diagnostics: vec![
                case(
                    "./roles/support.md",
                    "./Roles/Support.md",
                    at(&[key("agents"), key("support"), key("role")]),
                    location(5, 5),
                ),
                case(
                    "./skills/triage/",
                    "./skills/TRIAGE/",
                    at(&[
                        key("agents"),
                        key("support"),
                        key("skills"),
                        PathSegment::Index(0)
                    ]),
                    location(6, 14),
                ),
            ],
        }
    );
}

#[test]
fn names_the_on_disk_path_when_the_case_differs_above_the_written_path() {
    // The config's own directory is spelled otherwise than on disk, which the written path
    // can't fix, so the warning gives the whole path as it is on disk.
    let dir = repository(&[
        ("Fleet/roles/support.md", "Help.\n"),
        (
            "Fleet/escadre.yaml",
            "agents:\n  support:\n    provider: fake\n    owner: \"@acme/support\"\n    role: ./roles/support.md\n",
        ),
    ]);
    if !ignores_case(dir.path()) {
        return;
    }
    let out = owners_of(dir.path(), "fleet/escadre.yaml", &[]);
    let disk = dir.path().join("Fleet/roles/support.md");
    let disk = disk.display();
    assert_eq!(out.lines, []);
    let messages: Vec<(&str, &str, Option<&str>)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.message.as_str(), d.fix.as_deref()))
        .collect();
    assert_eq!(
        messages,
        [(
            "owners/case",
            &*format!(
                "./roles/support.md is spelled {disk} on disk, and CODEOWNERS matches case exactly"
            ),
            Some(&*format!("write it as {disk}")),
        )]
    );
}

#[test]
fn hides_both_spellings_of_a_path_that_looks_like_a_secret() {
    let dir = repository(&[
        (
            "skills/ghp_0123456789ABCDEFGHIJabcdefghij012345/SKILL.md",
            "Skill.\n",
        ),
        ("roles/support.md", "Help.\n"),
    ]);
    if !ignores_case(dir.path()) {
        return;
    }
    std::fs::write(
        dir.path().join("escadre.yaml"),
        "agents:\n  support:\n    provider: fake\n    owner: \"@acme/support\"\n    role: ./roles/support.md\n    skills: [./skills/ghp_0123456789abcdefghijABCDEFGHIJ012345]\n",
    )
    .unwrap();
    let out = owners_of(dir.path(), "escadre.yaml", &[]);
    let hidden = "a file (it looks like it holds a secret, so it isn't shown)";
    let messages: Vec<(&str, Option<&str>)> = out
        .diagnostics
        .iter()
        .map(|d| (d.message.as_str(), d.fix.as_deref()))
        .collect();
    assert_eq!(
        messages,
        [(
            &*format!("{hidden} is spelled {hidden} on disk, and CODEOWNERS matches case exactly"),
            Some(&*format!("write it as {hidden}")),
        )]
    );
}

#[test]
fn keeps_paths_spelled_as_on_disk() {
    // Listing each directory finds the exact names, on any filesystem.
    let dir = repository(&[
        ("Fleet/Roles/Support.md", "Help.\n"),
        ("Fleet/Skills/Triage/SKILL.md", "Triage.\n"),
        (
            "Fleet/escadre.yaml",
            "agents:\n  support:\n    provider: fake\n    owner: \"@acme/support\"\n    role: ./Roles/Support.md\n    skills: [./Skills/Triage]\n",
        ),
    ]);
    assert_eq!(
        owners_of(dir.path(), "Fleet/escadre.yaml", &[]),
        OwnersOutput {
            lines: vec![
                line("/Fleet/Roles/Support.md", &["@acme/support"]),
                line("/Fleet/Skills/Triage/", &["@acme/support"]),
            ],
            diagnostics: vec![],
        }
    );
}
