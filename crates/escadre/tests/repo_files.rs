//! The repository's public files: the license, every relative link in the public Markdown, and the
//! text rules (no em dash, no emoji).

use std::fs;
use std::path::{Path, PathBuf};

/// Every file an open source user reads, relative to the repository root.
const PUBLIC_FILES: &[&str] = &["LICENSE", "README.md"];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    let full = repo_root().join(path);
    fs::read_to_string(&full).unwrap_or_else(|e| panic!("read {}: {e}", full.display()))
}

/// Targets of `[text](target)` and `<a href="target">`, skipping absolute URLs, `mailto:` and links
/// to an anchor in the same file.
fn relative_links(markdown: &str) -> Vec<String> {
    let markdown_targets = markdown
        .split("](")
        .skip(1)
        .filter_map(|rest| rest.split_once(')').map(|(target, _)| target));
    let html_targets = markdown
        .split("href=\"")
        .skip(1)
        .filter_map(|rest| rest.split_once('"').map(|(target, _)| target));
    markdown_targets
        .chain(html_targets)
        .map(str::trim)
        .filter(|target| {
            !target.is_empty()
                && !target.starts_with('#')
                && !["http://", "https://", "mailto:"]
                    .iter()
                    .any(|scheme| target.starts_with(scheme))
        })
        .map(String::from)
        .collect()
}

/// Relative links in `markdown` whose target, without its `#anchor`, doesn't exist under `dir`.
fn broken_links(dir: &Path, markdown: &str) -> Vec<String> {
    relative_links(markdown)
        .into_iter()
        .filter(|link| !dir.join(link.split('#').next().unwrap()).exists())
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
        let broken = broken_links(file.parent().unwrap(), &read(path));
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
        broken_links(dir.path(), markdown),
        ["docs/z.md#y", "examples/gone/"]
    );
}

/// An em dash or an emoji. The CLI's own marks `✓` and `✕` are allowed, since the README quotes
/// its output verbatim.
fn is_forbidden(c: char) -> bool {
    !matches!(c, '✓' | '✕')
        && matches!(c, '\u{2014}' | '\u{1F300}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}')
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
