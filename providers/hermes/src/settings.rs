//! The content of Escadre's `escadre:settings` block of `config.yaml`, read back (M7 spec §4,
//! M5 §4.2) with `saphyr-parser`: `normalize` writes what fits the keys and shapes M5 writes,
//! and `import` names what doesn't. Only strings fit: M5 writes nothing else, so a value YAML 1.1
//! or 1.2 could read as anything else stays outside the model, as does a block that would read
//! otherwise once it sits in `config.yaml`.

use std::collections::HashSet;

use saphyr_parser::{Event, Parser, ScalarStyle, Span, StrInput};

use crate::rights::platform_toolsets;
use crate::yaml::{self, RESERVED, Yaml};

/// A YAML value, as far as the block's shapes go.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Str(String),
    List(Vec<Node>),
    Map(Vec<(String, Node)>),
    /// A plain scalar YAML 1.1 or 1.2 can read as a null, a boolean or a number, an alias, an
    /// anchored or tagged value, a mapping with a key twice, or a block that doesn't stand alone
    /// as top-level keys of `config.yaml`: never something M5 writes.
    Other,
}

/// Where a block that doesn't parse goes wrong, 1-based; never its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid {
    pub line: usize,
    pub column: usize,
}

/// A plain scalar that a YAML 1.1 or 1.2 parser may read as something other than a string:
/// empty, `~`, a word of [`RESERVED`] in any case, `.inf` or `.nan`, the merge and value keys
/// `<<` and `=`, or anything that starts like a number (a digit, or a sign or `.` before one).
/// Wider than either schema on purpose: a string that only looks typed just stays outside.
fn typed(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let unsigned = lower.strip_prefix(['+', '-']).unwrap_or(&lower);
    let digit_at = |s: &str, i: usize| s.as_bytes().get(i).is_some_and(u8::is_ascii_digit);
    matches!(text, "" | "~" | "<<" | "=")
        || RESERVED.contains(&lower.as_str())
        || matches!(unsigned, ".inf" | ".nan")
        || digit_at(unsigned, 0)
        || (unsigned.starts_with('.') && digit_at(unsigned, 1))
}

/// A character M5 always escapes (`yaml::string`), since YAML 1.1 reads it otherwise when it's
/// raw: U+0085, U+2028 and U+2029 are line breaks there, and its parsers refuse U+FEFF inside a
/// document, the noncharacters U+FFFE and U+FFFF, and every control character but tab, LF and
/// CR.
fn read_otherwise(c: char) -> bool {
    matches!(
        c,
        '\u{85}' | '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
    ) || (c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
}

/// A `...` line: inside `config.yaml` it ends the document, so what follows (other keys, or
/// Escadre's end marker) would start another. Saphyr doesn't say whether an end was written.
fn ends_document(line: &str) -> bool {
    line.trim_end_matches('\r')
        .strip_prefix("...")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t', '#']))
}

struct Reader<'a> {
    parser: Parser<'a, StrInput<'a>>,
}

impl<'a> Reader<'a> {
    fn next(&mut self) -> Result<(Event<'a>, Span), Invalid> {
        match self.parser.next() {
            Some(Ok(next)) => Ok(next),
            Some(Err(e)) => Err(Invalid {
                line: e.marker().line(),
                column: e.marker().col() + 1,
            }),
            None => Ok((Event::StreamEnd, Span::default())),
        }
    }

    /// The scalar `text` of `style` with no anchor and no tag, when it reads as a string.
    fn string(text: &str, style: ScalarStyle, anchor: usize, tagged: bool) -> Option<String> {
        let plain_typed = style == ScalarStyle::Plain && typed(text);
        (anchor == 0 && !tagged && !plain_typed).then(|| text.to_string())
    }

    fn node(&mut self, event: Event<'a>) -> Result<Node, Invalid> {
        Ok(match event {
            Event::Scalar(text, style, anchor, tag) => {
                Self::string(&text, style, anchor, tag.is_some()).map_or(Node::Other, Node::Str)
            }
            Event::SequenceStart(anchor, tag) => {
                let mut items = Vec::new();
                loop {
                    match self.next()?.0 {
                        Event::SequenceEnd => break,
                        event => items.push(self.node(event)?),
                    }
                }
                if anchor != 0 || tag.is_some() {
                    Node::Other
                } else {
                    Node::List(items)
                }
            }
            Event::MappingStart(anchor, tag) => {
                let entries = self.entries(&mut |_| {})?;
                match entries {
                    Some(entries) if anchor == 0 && tag.is_none() => Node::Map(entries),
                    _ => Node::Other,
                }
            }
            _ => Node::Other,
        })
    }

    /// A mapping's entries up to its end, `key_at` called with each key's span; `None` when a
    /// key comes twice, which YAML forbids and parsers settle each their own way.
    fn entries(
        &mut self,
        key_at: &mut dyn FnMut(Span),
    ) -> Result<Option<Vec<(String, Node)>>, Invalid> {
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        let mut twice = false;
        loop {
            let (event, span) = self.next()?;
            let key = match event {
                Event::MappingEnd => break,
                Event::Scalar(text, style, anchor, tag) => {
                    key_at(span);
                    Self::string(&text, style, anchor, tag.is_some())
                }
                event => {
                    // A key that isn't a scalar: read past it.
                    key_at(span);
                    self.node(event)?;
                    None
                }
            };
            let value = self.next()?.0;
            let value = self.node(value)?;
            match key {
                Some(key) => {
                    twice |= !seen.insert(key.clone());
                    entries.push((key, value));
                }
                None => entries.push((String::new(), Node::Other)),
            }
        }
        Ok((!twice).then_some(entries))
    }
}

/// The block's content as a tree; an empty block is an empty mapping. The block sits among the
/// top-level keys of `config.yaml`, so anything but one block mapping whose keys start their
/// lines (a flow mapping, indented keys, a document marker, several documents) is `Other`.
pub fn parse(text: &str) -> Result<Node, Invalid> {
    if text.chars().any(read_otherwise) || text.lines().any(ends_document) {
        return Ok(Node::Other);
    }
    let mut reader = Reader {
        parser: Parser::new_from_str(text),
    };
    let mut root = None;
    let mut alone = true;
    loop {
        match reader.next()?.0 {
            Event::StreamEnd => break,
            Event::StreamStart | Event::DocumentEnd => {}
            Event::DocumentStart(explicit) => alone &= !explicit,
            Event::MappingStart(anchor, tag) if root.is_none() => {
                let mut at_line_start = true;
                let entries = reader.entries(&mut |span| at_line_start &= span.start.col() == 0)?;
                let flow = text
                    .lines()
                    .map(str::trim_start)
                    .find(|line| !line.is_empty() && !line.starts_with('#'))
                    .is_some_and(|line| line.starts_with('{'));
                root = Some(match entries {
                    Some(entries) if anchor == 0 && tag.is_none() && at_line_start && !flow => {
                        Node::Map(entries)
                    }
                    _ => Node::Other,
                });
            }
            event => {
                reader.node(event)?;
                alone = false;
            }
        }
    }
    Ok(match root {
        _ if !alone => Node::Other,
        Some(root) => root,
        None => Node::Map(Vec::new()),
    })
}

/// Why an `mcp_servers` entry isn't one M5 writes.
#[derive(Clone, Debug, PartialEq)]
pub enum Beyond {
    /// It holds these keys beyond M5's, or values of a shape M5 never writes there.
    Keys(Vec<String>),
    /// It sets both `command` and `url`.
    Both,
    /// It isn't a mapping, or sets neither `command` nor `url`.
    Whole,
}

/// One `mcp_servers` entry as far as it fits what M5 writes.
#[derive(Clone, Debug, PartialEq)]
pub enum Server {
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
    Http {
        url: String,
        headers: Vec<(String, String)>,
    },
}

/// The block, sorted into M5's sections.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub model: Option<String>,
    pub cwd: Option<String>,
    pub external_dirs: Option<Vec<String>>,
    /// `platform_toolsets` as written: platforms in file order, each with its toolsets.
    pub toolsets: Option<Vec<(String, Vec<String>)>>,
    /// `mcp_servers` in file order: each server, or why it isn't one M5 writes.
    pub servers: Vec<(String, Result<Server, Beyond>)>,
    /// Keys outside M5's, nested ones as `model.provider`, in file order.
    pub other: Vec<String>,
}

fn strings(node: &Node) -> Option<Vec<String>> {
    match node {
        Node::List(items) => items
            .iter()
            .map(|i| match i {
                Node::Str(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

fn string_map(node: &Node) -> Option<Vec<(String, String)>> {
    match node {
        Node::Map(entries) => entries
            .iter()
            .map(|(k, v)| match v {
                Node::Str(s) => Some((k.clone(), s.clone())),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// The one string under `key` in a section that may hold only it.
fn only(section: &str, node: &Node, key: &str, other: &mut Vec<String>) -> Option<Node> {
    let Node::Map(entries) = node else {
        other.push(section.into());
        return None;
    };
    let mut found = None;
    for (k, v) in entries {
        if k == key {
            found = Some(v.clone());
        } else {
            other.push(format!("{section}.{k}"));
        }
    }
    if entries.is_empty() {
        // `model: {}` isn't what M5 writes, nor surely the same as no `model`.
        other.push(section.into());
    }
    found
}

fn server(node: &Node) -> Result<Server, Beyond> {
    let Node::Map(entries) = node else {
        return Err(Beyond::Whole);
    };
    let http = entries.iter().any(|(k, _)| k == "url");
    if http && entries.iter().any(|(k, _)| k == "command") {
        return Err(Beyond::Both);
    }
    let mut extra = Vec::new();
    let (mut command, mut args, mut env, mut url, mut headers) = (None, None, None, None, None);
    for (key, value) in entries {
        match (http, key.as_str(), value) {
            (false, "command", Node::Str(c)) => command = Some(c.clone()),
            (false, "args", v) if strings(v).is_some() => args = strings(v),
            (false, "env", v) if string_map(v).is_some() => env = string_map(v),
            (true, "url", Node::Str(u)) => url = Some(u.clone()),
            (true, "headers", v) if string_map(v).is_some() => headers = string_map(v),
            _ => extra.push(key.clone()),
        }
    }
    match (command, url) {
        _ if !extra.is_empty() => Err(Beyond::Keys(extra)),
        (Some(command), None) => Ok(Server::Stdio {
            command,
            args: args.unwrap_or_default(),
            env: env.unwrap_or_default(),
        }),
        (None, Some(url)) => Ok(Server::Http {
            url,
            headers: headers.unwrap_or_default(),
        }),
        _ => Err(Beyond::Whole),
    }
}

/// The block's sections; a value of the wrong shape counts as a key outside M5's.
pub fn settings(root: &Node) -> Settings {
    let mut s = Settings::default();
    let Node::Map(entries) = root else {
        s.other.push(String::new());
        return s;
    };
    for (key, value) in entries {
        match key.as_str() {
            "model" => match only("model", value, "default", &mut s.other) {
                Some(Node::Str(m)) => s.model = Some(m),
                Some(_) => s.other.push("model.default".into()),
                None => {}
            },
            "terminal" => match only("terminal", value, "cwd", &mut s.other) {
                Some(Node::Str(cwd)) => s.cwd = Some(cwd),
                Some(_) => s.other.push("terminal.cwd".into()),
                None => {}
            },
            "skills" => {
                if let Some(dirs) = only("skills", value, "external_dirs", &mut s.other) {
                    match strings(&dirs) {
                        Some(dirs) => s.external_dirs = Some(dirs),
                        None => s.other.push("skills.external_dirs".into()),
                    }
                }
            }
            "platform_toolsets" => {
                let platforms: Option<Vec<(String, Vec<String>)>> = match value {
                    Node::Map(entries) => entries
                        .iter()
                        .map(|(k, v)| Some((k.clone(), strings(v)?)))
                        .collect(),
                    _ => None,
                };
                match platforms {
                    Some(platforms) => s.toolsets = Some(platforms),
                    None => s.other.push("platform_toolsets".into()),
                }
            }
            "mcp_servers" => match value {
                Node::Map(servers) => {
                    for (name, entry) in servers {
                        s.servers.push((name.clone(), server(entry)));
                    }
                }
                _ => s.other.push("mcp_servers".into()),
            },
            _ => s.other.push(key.clone()),
        }
    }
    s
}

/// The toolsets M5 turns off that give exactly `written`, if any: one of its eight shapes.
pub fn toolsets_off(written: &[(String, Vec<String>)]) -> Option<Vec<&'static str>> {
    let choices: [&[&str]; 3] = [&["terminal"], &["file"], &["web", "browser"]];
    for mask in 1..8u8 {
        let off: Vec<&'static str> = (0..3)
            .filter(|i| mask & (1 << i) != 0)
            .flat_map(|i| choices[i].iter().copied())
            .collect();
        let expected = platform_toolsets(&off);
        let same = expected.len() == written.len()
            && expected.iter().all(|(platform, sets)| {
                written.iter().any(|(p, w)| {
                    p == platform && {
                        let mut a: Vec<&str> = w.iter().map(String::as_str).collect();
                        let mut b = sets.clone();
                        a.sort();
                        b.sort();
                        a == b
                    }
                })
            });
        if same {
            return Some(off);
        }
    }
    None
}

fn pairs(entries: &[(String, String)]) -> Yaml {
    Yaml::Map(
        entries
            .iter()
            .map(|(k, v)| (k.clone(), Yaml::Str(v.clone())))
            .collect(),
    )
}

/// `settings` as M5's writer writes the block, sections in its order; `None` when it holds
/// anything else, or toolsets M5 doesn't write.
pub fn render(settings: &Settings) -> Option<String> {
    if !settings.other.is_empty() {
        return None;
    }
    let section = |name: &str, key: &str, value: Yaml| {
        (name.to_string(), Yaml::Map(vec![(key.to_string(), value)]))
    };
    let mut block = Vec::new();
    if let Some(model) = &settings.model {
        block.push(section("model", "default", Yaml::Str(model.clone())));
    }
    if let Some(cwd) = &settings.cwd {
        block.push(section("terminal", "cwd", Yaml::Str(cwd.clone())));
    }
    if let Some(dirs) = &settings.external_dirs {
        block.push(section("skills", "external_dirs", Yaml::List(dirs.clone())));
    }
    if let Some(written) = &settings.toolsets {
        let off = toolsets_off(written)?;
        let platforms = platform_toolsets(&off)
            .into_iter()
            .map(|(p, sets)| {
                (
                    p.to_string(),
                    Yaml::List(sets.into_iter().map(String::from).collect()),
                )
            })
            .collect();
        block.push(("platform_toolsets".into(), Yaml::Map(platforms)));
    }
    let mut servers = Vec::new();
    for (name, server) in &settings.servers {
        let mut entries = Vec::new();
        match server.as_ref().ok()? {
            Server::Stdio { command, args, env } => {
                entries.push(("command".to_string(), Yaml::Str(command.clone())));
                if !args.is_empty() {
                    entries.push(("args".into(), Yaml::List(args.clone())));
                }
                if !env.is_empty() {
                    entries.push(("env".into(), pairs(env)));
                }
            }
            Server::Http { url, headers } => {
                entries.push(("url".to_string(), Yaml::Str(url.clone())));
                if !headers.is_empty() {
                    entries.push(("headers".into(), pairs(headers)));
                }
            }
        }
        servers.push((name.clone(), Yaml::Map(entries)));
    }
    if !servers.is_empty() {
        block.push(("mcp_servers".into(), Yaml::Map(servers)));
    }
    Some(yaml::mapping(&block))
}

/// The model rule for the block's content.
pub fn normalize(text: &str) -> String {
    parse(text)
        .ok()
        .map(|root| settings(&root))
        .as_ref()
        .and_then(render)
        .unwrap_or_else(|| text.to_string())
}
