//! The repository's public files: the license, every relative link in the public Markdown, and the
//! text rules (no em dash, no emoji).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Every file an open source user reads, relative to the repository root.
const PUBLIC_FILES: &[&str] = &[
    "LICENSE",
    "README.md",
    "docs/providers.md",
    "CONTRIBUTING.md",
    "SECURITY.md",
    ".github/pull_request_template.md",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    let full = repo_root().join(path);
    fs::read_to_string(&full).unwrap_or_else(|e| panic!("read {}: {e}", full.display()))
}

/// Targets of `[text](target)`, `[ref]: target` and `<a href="target">`, outside code blocks and
/// inline code, without a link title or `<>`. Skips external links (any `scheme:` or `//host`) and
/// links to an anchor in the same file.
fn relative_links(markdown: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut fence = None;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker) {
                fence = None;
            }
            continue;
        }
        fence = ["```", "~~~"]
            .into_iter()
            .find(|marker| trimmed.starts_with(marker));
        if fence.is_none() {
            let line = without_inline_code(line);
            let relative = line_targets(&line)
                .map(strip_title)
                .filter(|target| {
                    !target.is_empty() && !target.starts_with('#') && !is_external(target)
                })
                .map(String::from);
            targets.extend(relative);
        }
    }
    targets
}

/// `line` with every backtick span removed.
fn without_inline_code(line: &str) -> String {
    line.split('`').step_by(2).collect()
}

/// The raw link targets on one line, titles and brackets included.
fn line_targets(line: &str) -> impl Iterator<Item = &str> {
    let inline = line
        .split("](")
        .skip(1)
        .filter_map(|rest| rest.split_once(')').map(|(target, _)| target));
    let html = line
        .split("href=\"")
        .skip(1)
        .filter_map(|rest| rest.split_once('"').map(|(target, _)| target));
    let reference = line
        .trim_start()
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("]:"))
        .filter(|(label, _)| !label.contains(']'))
        .map(|(_, target)| target);
    inline.chain(html).chain(reference)
}

/// The destination of `target`: what `<>` encloses, otherwise its first word (dropping a title).
fn strip_title(target: &str) -> &str {
    let target = target.trim();
    match target.strip_prefix('<') {
        Some(rest) => rest.split('>').next().unwrap_or(rest),
        None => target.split_whitespace().next().unwrap_or(""),
    }
}

/// Whether `target` starts with `//` or a URL scheme such as `https:` or `mailto:`, in any case.
fn is_external(target: &str) -> bool {
    if target.starts_with("//") {
        return true;
    }
    target.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    })
}

/// Relative links in `markdown` whose path, without its `?query` or `#anchor`, doesn't exist. A
/// leading `/` resolves against `root` (as GitHub does), anything else against `dir`.
fn broken_links(root: &Path, dir: &Path, markdown: &str) -> Vec<String> {
    relative_links(markdown)
        .into_iter()
        .filter(|link| {
            let path = link.split(['?', '#']).next().unwrap_or_default();
            let full = match path.strip_prefix('/') {
                Some(from_root) => root.join(from_root),
                None => dir.join(path),
            };
            !full.exists()
        })
        .collect()
}

#[test]
fn license_names_the_copyright_holder() {
    let license = read("LICENSE");
    assert!(license.contains("Copyright (c) 2026 Sandro Munda"));
    assert!(license.contains("Permission is hereby granted, free of charge"));
}

#[test]
fn every_public_file_exists() {
    for path in PUBLIC_FILES {
        assert!(repo_root().join(path).is_file(), "{path} is missing");
    }
}

#[test]
fn relative_links_point_at_existing_files() {
    for path in PUBLIC_FILES.iter().filter(|path| path.ends_with(".md")) {
        let file = repo_root().join(path);
        let broken = broken_links(&repo_root(), file.parent().unwrap(), &read(path));
        assert!(
            broken.is_empty(),
            "{path} links to missing paths: {broken:?}"
        );
    }
}

#[test]
fn relative_links_parses_links() {
    assert_eq!(relative_links("[a](docs/x.md#y)"), ["docs/x.md#y"]);
    assert!(relative_links("[a](https://e.com)").is_empty());
    assert!(relative_links("[a](http://e.com)").is_empty());
    assert!(relative_links("[a](mailto:x@y)").is_empty());
    assert!(relative_links("[a](#top)").is_empty());
    assert_eq!(
        relative_links("<a href=\"examples/github-actions/\">"),
        ["examples/github-actions/"]
    );
    assert_eq!(
        relative_links("see [a](one.md) and\n[`b`](two/) here"),
        ["one.md", "two/"]
    );
}

#[test]
fn broken_links_keeps_only_missing_targets() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("docs")).unwrap();
    fs::write(dir.path().join("docs/x.md"), "").unwrap();
    fs::create_dir_all(dir.path().join("examples/github-actions")).unwrap();
    let markdown = "[a](docs/x.md#y) [b](examples/github-actions/) [c](docs/z.md#y) \
                    <a href=\"examples/gone/\"> [d](https://e.com/missing)";
    assert_eq!(
        broken_links(dir.path(), dir.path(), markdown),
        ["docs/z.md#y", "examples/gone/"]
    );
}

#[test]
fn relative_links_reads_reference_definitions() {
    assert_eq!(
        relative_links("[a][r] and [b][s]\n\n[r]: docs/x.md\n   [s]: <docs/y.md> \"Title\"\n"),
        ["docs/x.md", "docs/y.md"]
    );
}

#[test]
fn relative_links_skips_fenced_blocks_and_inline_code() {
    let markdown =
        "```rust\nv[0](x)\n```\n~~~\n[a](tilde.md)\n~~~\nsee `[b](inline.md)` and [c](kept.md)";
    assert_eq!(relative_links(markdown), ["kept.md"]);
}

#[test]
fn relative_links_strips_titles_and_angle_brackets() {
    assert_eq!(relative_links("[a](docs/x.md \"Title\")"), ["docs/x.md"]);
    assert_eq!(relative_links("[a](<docs/x y.md>)"), ["docs/x y.md"]);
}

#[test]
fn relative_links_skips_any_scheme_or_host() {
    for link in [
        "HTTPS://e.com",
        "Mailto:x@y",
        "ftp://e.com/f",
        "tel:+1",
        "//e.com/x",
    ] {
        assert!(relative_links(&format!("[a]({link})")).is_empty(), "{link}");
    }
    assert_eq!(relative_links("[a](docs/a:b.md)"), ["docs/a:b.md"]);
}

#[test]
fn broken_links_strips_query_and_anchor() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("x.md"), "").unwrap();
    let markdown = "[a](x.md?plain=1#L3) [b](x.md?plain=1) [c](gone.md?plain=1#L3)";
    assert_eq!(
        broken_links(dir.path(), dir.path(), markdown),
        ["gone.md?plain=1#L3"]
    );
}

#[test]
fn broken_links_resolves_a_leading_slash_against_the_root() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join("docs")).unwrap();
    fs::write(root.path().join("LICENSE"), "").unwrap();
    let markdown = "[a](/LICENSE) [b](/docs/LICENSE) [c](/etc)";
    assert_eq!(
        broken_links(root.path(), &root.path().join("docs"), markdown),
        ["/docs/LICENSE", "/etc"]
    );
}

#[test]
fn is_forbidden_flags_flags_arrows_symbols_and_the_variation_selector() {
    for c in [
        '\u{1F1E6}',
        '\u{1F1FF}',
        '\u{2B00}',
        '\u{2B50}',
        '\u{2BFF}',
        '\u{2300}',
        '\u{231B}',
        '\u{23FF}',
        '\u{FE0F}',
    ] {
        assert!(is_forbidden(c), "{c:?}");
    }
    for c in [
        '\u{1F1E5}',
        '\u{22FF}',
        '\u{2400}',
        '\u{2AFF}',
        '\u{2C00}',
        '\u{FE0E}',
    ] {
        assert!(!is_forbidden(c), "{c:?}");
    }
}

/// An em dash or an emoji (pictographs, flags, symbol blocks, the emoji variation selector). The
/// CLI's own marks `✓` and `✕` are allowed, since the README quotes its output verbatim.
fn is_forbidden(c: char) -> bool {
    !matches!(c, '✓' | '✕')
        && matches!(
            c,
            '\u{2014}'
                | '\u{FE0F}'
                | '\u{1F1E6}'..='\u{1F1FF}'
                | '\u{1F300}'..='\u{1FAFF}'
                | '\u{2300}'..='\u{23FF}'
                | '\u{2600}'..='\u{27BF}'
                | '\u{2B00}'..='\u{2BFF}'
        )
}

#[test]
fn is_forbidden_flags_em_dashes_and_emojis_but_not_the_cli_marks() {
    for c in [
        '\u{2014}',
        '\u{1F642}',
        '\u{2705}',
        '\u{2600}',
        '\u{27BF}',
        '\u{1FAFF}',
    ] {
        assert!(is_forbidden(c), "{c:?}");
    }
    for c in ['✓', '✕', '→', '-', '\u{2013}', 'é'] {
        assert!(!is_forbidden(c), "{c:?}");
    }
}

#[test]
fn public_text_has_no_em_dash_or_emoji() {
    for path in PUBLIC_FILES {
        for (number, line) in read(path).lines().enumerate() {
            if let Some(c) = line.chars().find(|&c| is_forbidden(c)) {
                panic!("{path}:{} holds {c:?} (U+{:04X})", number + 1, c as u32);
            }
        }
    }
}

/// The backticked names in the first column of the first table after the line `heading`.
fn first_column_names(markdown: &str, heading: &str) -> BTreeSet<String> {
    markdown
        .lines()
        .skip_while(|line| *line != heading)
        .map(str::trim)
        .skip_while(|line| !line.starts_with('|'))
        .map_while(|line| line.strip_prefix('|'))
        .filter_map(|row| row.split('|').next())
        .filter_map(|cell| {
            let name = cell.trim().strip_prefix('`')?.strip_suffix('`')?;
            Some(name.to_string())
        })
        .collect()
}

/// The methods `serve` answers: each `"<name>" =>` arm in `serve.rs`.
fn served_methods(source: &str) -> BTreeSet<String> {
    source
        .lines()
        .filter_map(|line| line.trim().strip_prefix('"')?.split_once("\" =>"))
        .map(|(name, _)| name.to_string())
        .collect()
}

#[test]
fn first_column_names_reads_the_first_table_after_the_heading() {
    let markdown = "## A\n\n| Method | When |\n|---|---|\n| `x` | y |\n\n## Plugins\n\nText `t`.\n\n| Method | When |\n|---|---|\n| `check` | `z` |\n| `render` | w |\n| plain | v |\n\n| `read` | other table |\n";
    let names = first_column_names(markdown, "## Plugins");
    assert_eq!(names, BTreeSet::from(["check", "render"].map(String::from)));
}

#[test]
fn served_methods_reads_each_match_arm() {
    let source = "    match method {\n        \"initialize\" => {\n        \"takeWarnings\" => to_value(x),\n        other => Err(e),\n    let a = \"no\";\n";
    assert_eq!(
        served_methods(source),
        BTreeSet::from(["initialize", "takeWarnings"].map(String::from))
    );
}

#[test]
fn provider_guide_lists_every_plugin_method() {
    let served = served_methods(&read("crates/escadre-provider/src/plugin/serve.rs"));
    assert!(served.contains("render"), "no method found in serve.rs");
    let listed = first_column_names(&read("docs/providers.md"), "## Plugins");
    assert_eq!(
        listed, served,
        "docs/providers.md's method table and serve.rs differ"
    );
}

/// The script names after each `pnpm ` in `text`: `pnpm build` and `pnpm package:test` give
/// `build` and `package:test`.
fn pnpm_scripts(text: &str) -> BTreeSet<String> {
    text.split("pnpm ")
        .skip(1)
        .filter_map(|rest| {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'))
                .collect();
            (!name.is_empty()).then_some(name)
        })
        .collect()
}

#[test]
fn pnpm_scripts_reads_each_script_name() {
    let text = "Run `pnpm build && pnpm test`, then pnpm package:test.\n\nA pnpm workspace.";
    assert_eq!(
        pnpm_scripts(text),
        BTreeSet::from(["build", "test", "package:test", "workspace"].map(String::from))
    );
}

#[test]
fn contributing_names_the_commands_it_promises() {
    let contributing = read("CONTRIBUTING.md");
    for promised in [
        "corepack enable",
        "pnpm build",
        "pnpm test",
        "pnpm typecheck",
        "pnpm lint",
        "pnpm package:test",
        "pnpm examples:test",
        "cargo build -p escadre-fake-tool",
        "1.88",
        "2.38",
    ] {
        assert!(
            contributing.contains(promised),
            "CONTRIBUTING.md lacks {promised:?}"
        );
    }
    let package: serde_json::Value = serde_json::from_str(&read("package.json")).unwrap();
    let scripts = package["scripts"]
        .as_object()
        .expect("package.json has scripts");
    for name in pnpm_scripts(&contributing) {
        assert!(
            scripts.contains_key(&name),
            "CONTRIBUTING.md runs pnpm {name}, which package.json doesn't define"
        );
    }
}
