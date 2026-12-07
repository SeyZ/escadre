//! The repository's public files: the license, every relative link in the public Markdown, and the
//! text rules (no em dash, no emoji).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use saphyr_parser::{Event, Parser, StrInput};

/// Every file an open source user reads, relative to the repository root.
const PUBLIC_FILES: &[&str] = &[
    "LICENSE",
    "README.md",
    "docs/README.md",
    "docs/installation.md",
    "docs/getting-started.md",
    "docs/configuration.md",
    "docs/importing.md",
    "docs/switching-providers.md",
    "docs/machines.md",
    "docs/channels.md",
    "docs/teams.md",
    "docs/supported-providers.md",
    "docs/cli.md",
    "docs/how-it-works.md",
    "docs/state.md",
    "docs/providers.md",
    "docs/troubleshooting.md",
    "docs/releasing.md",
    "examples/README.md",
    "examples/basic/README.md",
    "examples/github-actions/README.md",
    "CONTRIBUTING.md",
    "SECURITY.md",
    ".github/pull_request_template.md",
    ".github/ISSUE_TEMPLATE/config.yml",
    ".github/ISSUE_TEMPLATE/bug_report.yml",
    ".github/ISSUE_TEMPLATE/new_provider.yml",
    ".github/ISSUE_TEMPLATE/feature_request.yml",
    ".github/workflows/ci.yml",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    let full = repo_root().join(path);
    fs::read_to_string(&full).unwrap_or_else(|e| panic!("read {}: {e}", full.display()))
}

/// Targets of `[text](target)`, `[ref]: target`, `<a href="target">` and `<img src="target">`
/// (either quote), outside code blocks and inline code, without a link title or `<>`. Skips
/// external links (any `scheme:` or `//host`) and links to an anchor in the same file.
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
    let html = ["href", "src"]
        .into_iter()
        .flat_map(move |name| attribute_values(line, name));
    let reference = line
        .trim_start()
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("]:"))
        .filter(|(label, _)| !label.contains(']'))
        .map(|(_, target)| target);
    inline.chain(html).chain(reference)
}

/// The values of HTML attribute `name` on `line`, quoted with `"` or `'`: `href="x"` or `src='x'`,
/// never `data-src="x"`.
fn attribute_values<'a>(line: &'a str, name: &str) -> Vec<&'a str> {
    let key = format!("{name}=");
    line.match_indices(&key)
        .filter(|(at, _)| line[..*at].ends_with(char::is_whitespace))
        .filter_map(|(at, _)| {
            let rest = &line[at + key.len()..];
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            rest[1..].split_once(quote).map(|(value, _)| value)
        })
        .collect()
}

/// `path` with each `%XX` escape decoded; any other `%` stays as it is.
fn percent_decoded(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escape = (bytes[i] == b'%')
            .then(|| path.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escape {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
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

/// Relative links in `markdown` whose path, without its `?query` or `#anchor` and with `%XX`
/// escapes decoded, doesn't exist. A leading `/` resolves against `root` (as GitHub does),
/// anything else against `dir`.
fn broken_links(root: &Path, dir: &Path, markdown: &str) -> Vec<String> {
    relative_links(markdown)
        .into_iter()
        .filter(|link| {
            let path = percent_decoded(link.split(['?', '#']).next().unwrap_or_default());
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
fn relative_links_reads_html_attributes_in_either_quote() {
    assert_eq!(
        relative_links("<a href='examples/x/'>x</a> <a class=\"b\" href=\"docs/y.md\">"),
        ["examples/x/", "docs/y.md"]
    );
    assert_eq!(
        relative_links("<img src=\"docs/a.png\"> <img alt='a' src='docs/b.png' width=\"9\">"),
        ["docs/a.png", "docs/b.png"]
    );
    assert!(relative_links("<img data-src=\"docs/a.png\" src=\"https://e.com/b.png\">").is_empty());
}

#[test]
fn broken_links_decodes_percent_escapes() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("x y.md"), "").unwrap();
    fs::write(dir.path().join("100%.md"), "").unwrap();
    let markdown = "[a](x%20y.md) [b](<x y.md>) [c](100%25.md#z) [d](x%2520y.md) [e](gone%20.md)";
    assert_eq!(
        broken_links(dir.path(), dir.path(), markdown),
        ["x%2520y.md", "gone%20.md"]
    );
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

/// A parsed YAML node: scalars stay text, mappings keep file order.
#[derive(Debug, PartialEq)]
enum Yaml {
    Scalar(String),
    Seq(Vec<Yaml>),
    Map(Vec<(String, Yaml)>),
}

impl Yaml {
    fn get(&self, key: &str) -> Option<&Yaml> {
        match self {
            Yaml::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Yaml::Scalar(text) => Some(text),
            _ => None,
        }
    }
}

/// Parses one YAML document with `saphyr-parser`. Errs on a syntax error, a duplicate key, a
/// non-scalar key, an alias, an empty file, or more than one document.
fn parse_yaml(source: &str) -> Result<Yaml, String> {
    let mut events = YamlEvents(Parser::new_from_str(source));
    let mut root = None;
    loop {
        match events.next()? {
            Event::StreamEnd => break,
            Event::DocumentStart(_) if root.is_some() => {
                return Err("more than one document".to_string());
            }
            Event::DocumentStart(_) => {
                let event = events.next()?;
                root = Some(events.node(event)?);
            }
            _ => {}
        }
    }
    root.ok_or_else(|| "empty document".to_string())
}

struct YamlEvents<'a>(Parser<'a, StrInput<'a>>);

impl<'a> YamlEvents<'a> {
    fn next(&mut self) -> Result<Event<'a>, String> {
        match self.0.next_event() {
            Some(Ok((event, _))) => Ok(event),
            Some(Err(error)) => Err(error.to_string()),
            None => Err("unexpected end of input".to_string()),
        }
    }

    fn node(&mut self, event: Event<'a>) -> Result<Yaml, String> {
        match event {
            Event::Scalar(text, ..) => Ok(Yaml::Scalar(text.into_owned())),
            Event::SequenceStart(..) => {
                let mut items = Vec::new();
                loop {
                    match self.next()? {
                        Event::SequenceEnd => return Ok(Yaml::Seq(items)),
                        event => items.push(self.node(event)?),
                    }
                }
            }
            Event::MappingStart(..) => {
                let mut entries: Vec<(String, Yaml)> = Vec::new();
                loop {
                    let key = match self.next()? {
                        Event::MappingEnd => return Ok(Yaml::Map(entries)),
                        Event::Scalar(key, ..) => key.into_owned(),
                        other => return Err(format!("a key should be plain text, not {other:?}")),
                    };
                    if entries.iter().any(|(k, _)| *k == key) {
                        return Err(format!("duplicate key {key:?}"));
                    }
                    let event = self.next()?;
                    entries.push((key, self.node(event)?));
                }
            }
            other => Err(format!("unexpected {other:?}")),
        }
    }
}

#[test]
fn parse_yaml_builds_a_tree_and_rejects_what_github_would() {
    let tree = parse_yaml("name: Bug\nbody:\n  - type: input\n    id: v\n").unwrap();
    assert_eq!(tree.get("name").and_then(Yaml::text), Some("Bug"));
    assert_eq!(
        tree.get("body"),
        Some(&Yaml::Seq(vec![Yaml::Map(vec![
            ("type".to_string(), Yaml::Scalar("input".to_string())),
            ("id".to_string(), Yaml::Scalar("v".to_string())),
        ])]))
    );
    for bad in [
        "a: [1\n",
        "a: 1\na: 2\n",
        "",
        "a: 1\n---\nb: 2\n",
        "a: &x 1\nb: *x\n",
    ] {
        assert!(parse_yaml(bad).is_err(), "{bad:?} parsed");
    }
}

/// The body item types GitHub issue forms accept.
const FORM_ITEM_TYPES: &[&str] = &["markdown", "input", "textarea", "dropdown", "checkboxes"];

/// Why GitHub would ignore or reject the issue form `form`, if it would.
fn issue_form_problems(form: &Yaml) -> Vec<String> {
    let mut problems = Vec::new();
    for key in ["name", "description"] {
        if form.get(key).and_then(Yaml::text).is_none_or(str::is_empty) {
            problems.push(format!("no {key}"));
        }
    }
    let items = match form.get("body") {
        Some(Yaml::Seq(items)) if !items.is_empty() => items,
        _ => {
            problems.push("body should be a non-empty list".to_string());
            return problems;
        }
    };
    let (mut ids, mut labels) = (BTreeSet::new(), BTreeSet::new());
    for (index, item) in items.iter().enumerate() {
        let kind = item.get("type").and_then(Yaml::text).unwrap_or_default();
        if !FORM_ITEM_TYPES.contains(&kind) {
            problems.push(format!("body[{index}] has type {kind:?}"));
        }
        if let Some(id) = item.get("id").and_then(Yaml::text) {
            if !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            {
                problems.push(format!(
                    "body[{index}] has id {id:?}: use only letters, digits, - and _"
                ));
            }
            if !ids.insert(id) {
                problems.push(format!("body[{index}] repeats id {id:?}"));
            }
        }
        let attributes = item.get("attributes");
        let field = if kind == "markdown" { "value" } else { "label" };
        let text = attributes.and_then(|a| a.get(field)).and_then(Yaml::text);
        if text.is_none_or(str::is_empty) {
            problems.push(format!("body[{index}] has no attributes.{field}"));
        }
        if let Some(label) = text.filter(|_| kind != "markdown")
            && !labels.insert(label)
        {
            problems.push(format!("body[{index}] repeats label {label:?}"));
        }
        if kind != "textarea" && attributes.and_then(|a| a.get("render")).is_some() {
            problems.push(format!(
                "body[{index}] has attributes.render, which only a textarea takes"
            ));
        }
        if matches!(kind, "markdown" | "checkboxes") && item.get("validations").is_some() {
            problems.push(format!(
                "body[{index}] has validations, which a {kind} item doesn't take"
            ));
        }
        let options = attributes.and_then(|a| a.get("options"));
        let has_options = matches!(options, Some(Yaml::Seq(list)) if !list.is_empty());
        if matches!(kind, "dropdown" | "checkboxes") && !has_options {
            problems.push(format!("body[{index}] has no options"));
        }
    }
    problems
}

#[test]
fn issue_form_problems_names_what_github_needs() {
    let good = "name: A\ndescription: B\nbody:\n  - type: markdown\n    attributes:\n      value: Hi\n  - type: dropdown\n    id: os\n    attributes:\n      label: OS\n      options: [macOS]\n";
    assert_eq!(
        issue_form_problems(&parse_yaml(good).unwrap()),
        Vec::<String>::new()
    );
    let cases = [
        (
            "description: B\nbody: [{type: markdown, attributes: {value: x}}]\n",
            "no name",
        ),
        (
            "name: A\nbody: [{type: markdown, attributes: {value: x}}]\n",
            "no description",
        ),
        (
            "name: A\ndescription: B\nbody: []\n",
            "body should be a non-empty list",
        ),
        (
            "name: A\ndescription: B\n",
            "body should be a non-empty list",
        ),
        (
            "name: A\ndescription: B\nbody: [{attributes: {label: x}}]\n",
            "body[0] has type \"\"",
        ),
        (
            "name: A\ndescription: B\nbody: [{type: text, attributes: {label: x}}]\n",
            "body[0] has type \"text\"",
        ),
        (
            "name: A\ndescription: B\nbody: [{type: input}]\n",
            "body[0] has no attributes.label",
        ),
        (
            "name: A\ndescription: B\nbody: [{type: markdown, attributes: {label: x}}]\n",
            "body[0] has no attributes.value",
        ),
        (
            "name: A\ndescription: B\nbody: [{type: dropdown, attributes: {label: x}}]\n",
            "body[0] has no options",
        ),
        (
            "name: A\ndescription: B\nbody: [{type: input, id: a, attributes: {label: x}}, {type: input, id: a, attributes: {label: y}}]\n",
            "body[1] repeats id \"a\"",
        ),
        (
            "name: A\ndescription: B\nbody: [{type: input, attributes: {label: x, render: shell}}]\n",
            "body[0] has attributes.render, which only a textarea takes",
        ),
        (
            "name: A\ndescription: B\nbody: [{type: markdown, attributes: {value: x}, validations: {required: true}}]\n",
            "body[0] has validations, which a markdown item doesn't take",
        ),
        (
            "name: A\ndescription: B\nbody: [{type: checkboxes, attributes: {label: x, options: [{label: y}]}, validations: {required: true}}]\n",
            "body[0] has validations, which a checkboxes item doesn't take",
        ),
        (
            "name: A\ndescription: B\nbody: [{type: input, id: a.b, attributes: {label: x}}]\n",
            "body[0] has id \"a.b\": use only letters, digits, - and _",
        ),
        (
            "name: A\ndescription: B\nbody: [{type: input, id: a, attributes: {label: x}}, {type: textarea, id: b, attributes: {label: x}}]\n",
            "body[1] repeats label \"x\"",
        ),
    ];
    // A textarea's render and an input's validations are fine.
    let fine = "name: A\ndescription: B\nbody: [{type: textarea, id: a_1-b, attributes: {label: x, render: shell}, validations: {required: true}}, {type: input, attributes: {label: y}, validations: {required: false}}]\n";
    assert_eq!(
        issue_form_problems(&parse_yaml(fine).unwrap()),
        Vec::<String>::new()
    );
    for (form, problem) in cases {
        assert_eq!(
            issue_form_problems(&parse_yaml(form).unwrap()),
            [problem],
            "{form:?}"
        );
    }
}

#[test]
fn issue_forms_parse_and_have_what_github_needs() {
    let dir = repo_root().join(".github/ISSUE_TEMPLATE");
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert!(
        !names.iter().any(|name| name.ends_with(".yaml")),
        "use .yml in .github/ISSUE_TEMPLATE: {names:?}"
    );
    assert!(
        names.iter().any(|name| name == "config.yml"),
        "no config.yml"
    );
    for name in &names {
        let path = format!(".github/ISSUE_TEMPLATE/{name}");
        assert!(
            PUBLIC_FILES.contains(&path.as_str()),
            "{path} isn't in PUBLIC_FILES"
        );
        let yaml = parse_yaml(&read(&path)).unwrap_or_else(|e| panic!("{path}: {e}"));
        if name != "config.yml" {
            assert_eq!(issue_form_problems(&yaml), Vec::<String>::new(), "{path}");
        }
    }

    // The bug report asks for `escadre --version`, always.
    let bug = parse_yaml(&read(".github/ISSUE_TEMPLATE/bug_report.yml")).unwrap();
    let Some(Yaml::Seq(items)) = bug.get("body") else {
        panic!("bug_report.yml has no body");
    };
    let version = items
        .iter()
        .find(|item| item.get("id").and_then(Yaml::text) == Some("version"))
        .expect("bug_report.yml has no version field");
    assert_eq!(
        version
            .get("validations")
            .and_then(|v| v.get("required"))
            .and_then(Yaml::text),
        Some("true"),
        "bug_report.yml's version field isn't required"
    );

    let config = parse_yaml(&read(".github/ISSUE_TEMPLATE/config.yml")).unwrap();
    assert_eq!(
        config.get("blank_issues_enabled"),
        Some(&Yaml::Scalar("false".to_string()))
    );
    let Some(Yaml::Seq(links)) = config.get("contact_links") else {
        panic!("config.yml has no contact_links list");
    };
    assert_eq!(links.len(), 1, "config.yml should have one contact link");
    for key in ["name", "url", "about"] {
        assert!(
            links[0].get(key).and_then(Yaml::text).is_some(),
            "contact link lacks {key}"
        );
    }
    assert_eq!(
        links[0].get("url").and_then(Yaml::text),
        Some("https://github.com/SeyZ/escadre/blob/main/docs/providers.md")
    );
}

/// Whether a `uses:` value pins an action by full commit SHA, with its version in a comment:
/// `owner/repo@<40 hex> # v1.2.3`. For `dtolnay/rust-toolchain` the comment is the toolchain
/// branch instead: `stable` or a Rust version such as `1.88`.
fn is_pinned_action(value: &str) -> bool {
    let is_name = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
    };
    let is_numbers = |v: &str| {
        v.split('.')
            .all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    };
    let is_toolchain = |v: &str| v == "stable" || (v.starts_with("1.") && is_numbers(v));
    let Some((action, version)) = value.split_once(" # ") else {
        return false;
    };
    let Some((repo, sha)) = action.split_once('@') else {
        return false;
    };
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    is_name(owner)
        && is_name(name)
        && sha.len() == 40
        && sha.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
        && if repo == "dtolnay/rust-toolchain" {
            is_toolchain(version)
        } else {
            version.strip_prefix('v').is_some_and(is_numbers)
        }
}

/// The value of every `uses:` key in a workflow, comment included.
fn action_uses(workflow: &str) -> Vec<&str> {
    workflow
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let line = line.strip_prefix("- ").unwrap_or(line);
            line.strip_prefix("uses:").map(str::trim)
        })
        .collect()
}

#[test]
fn is_pinned_action_accepts_only_a_commit_and_its_version() {
    let sha = "3d3c42e5aac5ba805825da76410c181273ba90b1";
    for pinned in [
        format!("actions/checkout@{sha} # v7.0.1"),
        format!("actions/setup-node@{sha} # v6"),
        format!("dtolnay/rust-toolchain@{sha} # stable"),
        format!("dtolnay/rust-toolchain@{sha} # 1.88"),
        format!("Swatinem/rust-cache@{sha} # v2.8.2"),
    ] {
        assert!(is_pinned_action(&pinned), "{pinned}");
    }
    for unpinned in [
        "actions/checkout@v5".to_string(),
        "dtolnay/rust-toolchain@stable".to_string(),
        format!("actions/checkout@{sha}"),
        format!("actions/checkout@{sha} #v7"),
        format!("actions/checkout@{sha} # 7.0.1"),
        format!("actions/checkout@{sha} # v7."),
        format!("actions/checkout@{sha} # main"),
        format!("actions/checkout@{sha} # stable"),
        format!("actions/checkout@{sha} # 1.88"),
        format!("dtolnay/rust-toolchain@{sha} # v1.88"),
        format!("dtolnay/rust-toolchain@{sha} # 1."),
        format!("dtolnay/rust-toolchain@{sha} # nightly"),
        format!("actions/checkout@{} # v7", &sha[..39]),
        format!("actions/checkout@{} # v7", sha.to_uppercase()),
        format!("checkout@{sha} # v7"),
        format!("actions/checkout/sub@{sha} # v7"),
    ] {
        assert!(!is_pinned_action(&unpinned), "{unpinned}");
    }
}

#[test]
fn action_uses_reads_every_uses_key() {
    let workflow =
        "steps:\n  - uses: a/b@v1\n  - name: x\n    uses: c/d@v2 # v2\n  - run: echo uses: no\n";
    assert_eq!(action_uses(workflow), ["a/b@v1", "c/d@v2 # v2"]);
}

#[test]
fn ci_pins_every_action_by_commit() {
    let ci = read(".github/workflows/ci.yml");
    let uses = action_uses(&ci);
    assert!(!uses.is_empty(), "ci.yml uses no action");
    for value in uses {
        assert!(
            is_pinned_action(value),
            "ci.yml doesn't pin {value:?} by commit with its version"
        );
    }
    let workflow = parse_yaml(&ci).unwrap_or_else(|e| panic!("ci.yml: {e}"));
    assert_eq!(
        workflow
            .get("permissions")
            .and_then(|p| p.get("contents"))
            .and_then(Yaml::text),
        Some("read"),
        "ci.yml lacks top-level permissions: contents: read"
    );
    for promised in [
        "ubuntu-latest",
        "macos-latest",
        "pnpm build",
        "pnpm test",
        "pnpm typecheck",
        "pnpm lint",
        "pnpm package:test",
        "pnpm examples:test",
        "git --version",
    ] {
        assert!(ci.contains(promised), "ci.yml lacks {promised:?}");
    }
}

#[test]
fn ci_builds_and_tests_on_the_promised_rust_version() {
    let rust_version = read("Cargo.toml")
        .lines()
        .find_map(|line| line.strip_prefix("rust-version = "))
        .map(|v| v.trim_matches('"').to_string())
        .expect("Cargo.toml has no rust-version");
    let ci = read(".github/workflows/ci.yml");
    let workflow = parse_yaml(&ci).unwrap_or_else(|e| panic!("ci.yml: {e}"));
    let job = workflow
        .get("jobs")
        .and_then(|jobs| jobs.get("msrv"))
        .expect("ci.yml has no msrv job");
    assert_eq!(
        job.get("runs-on").and_then(Yaml::text),
        Some("ubuntu-latest")
    );
    let Some(Yaml::Seq(steps)) = job.get("steps") else {
        panic!("the msrv job has no steps");
    };
    let values = |key: &str| -> Vec<&str> {
        steps
            .iter()
            .filter_map(|step| step.get(key).and_then(Yaml::text))
            .collect()
    };
    let toolchain: Vec<&str> = values("uses")
        .into_iter()
        .filter(|uses| uses.starts_with("dtolnay/rust-toolchain@"))
        .collect();
    assert_eq!(toolchain.len(), 1, "the msrv job installs one toolchain");
    // The pin's comment names the branch it was resolved from: the promised version.
    assert!(
        action_uses(&ci).contains(&format!("{} # {rust_version}", toolchain[0]).as_str()),
        "the msrv job doesn't pin dtolnay/rust-toolchain at {rust_version}"
    );
    assert_eq!(
        values("run"),
        [
            "cargo build --workspace --locked",
            "cargo test --workspace --locked"
        ]
    );
}

#[test]
fn readme_links_the_policies_and_states_the_license() {
    let readme = read("README.md");
    let links = relative_links(&readme);
    for target in [
        "CONTRIBUTING.md",
        "SECURITY.md",
        "docs/providers.md",
        "LICENSE",
    ] {
        assert!(
            links.iter().any(|link| link == target),
            "README.md doesn't link {target}: {links:?}"
        );
    }
    let heading = |title: &str| readme.lines().position(|line| line == title);
    let contributing = heading("## Contributing").expect("README.md has no ## Contributing");
    let license = heading("## License").expect("README.md has no ## License");
    assert!(
        contributing < license,
        "## License comes before ## Contributing"
    );
    assert!(readme.contains("[MIT](LICENSE)"));
}
