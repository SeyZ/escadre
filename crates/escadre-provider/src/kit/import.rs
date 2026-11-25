//! Rules every provider's `list` shares (M7 spec §4, §7.2, §7.4): native names as agent names,
//! which values count as secrets, the variable names import proposes, and the instruction rule.
//!
//! Nothing here returns or prints a value it judges: messages name keys, flags and places only.

use crate::kit::grammar::is_tool_name;
use crate::kit::walk;
use crate::{
    Diagnostic, EntryKind, FileSystem, ImportedAgent, ImportedSecret, Secret, Unsupported,
};

/// The first line of every instruction file Escadre writes (M1 §6), next to the writer.
pub use crate::kit::workspace::HEADER;

/// The name rule (§7.2): lowercase, each run of characters outside `[a-z0-9]` becomes `-`, `-`
/// trimmed, `agent-` in front when it doesn't start with a letter, cut to 63 characters and a
/// trailing `-` trimmed.
pub fn agent_name(native: &str) -> String {
    let mut name = String::new();
    for c in native.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            name.push(c);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let name = name.trim_matches('-');
    let name = if name.starts_with(|c: char| c.is_ascii_lowercase()) {
        name.to_string()
    } else {
        format!("agent-{name}")
    };
    let cut: String = name.chars().take(63).collect();
    cut.trim_end_matches('-').to_string()
}

/// The words that make a name a secret's (§7.4), with `PWD`, `CREDS`, `PASSPHRASE` and the
/// compounds tools write as one word.
const SECRET_WORDS: &[&str] = &[
    "TOKEN",
    "KEY",
    "APIKEY",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "PASS",
    "PAT",
    "AUTH",
    "AUTHORIZATION",
    "CREDENTIAL",
    "CREDENTIALS",
    "PWD",
    "CREDS",
    "APITOKEN",
    "AUTHTOKEN",
    "ACCESSTOKEN",
    "SECRETKEY",
    "PASSPHRASE",
    "CLIENTSECRET",
    "PRIVATEKEY",
    "REFRESHTOKEN",
];

/// True when one of `name`'s words, uppercased and without trailing digits, is a secret word:
/// §7.4's, `PWD`, `CREDS`, or a compound such as `AUTHTOKEN`. Words split on `_`, `-` and `.`,
/// and where camelCase starts a word: an uppercase letter after a lowercase letter or a digit
/// (`accessToken`, `oauth2Token`), or before a lowercase one (`APIToken`, `XToken`), except
/// inside `OAuth`. `AUTH0` names a vendor, not a secret.
/// `GITHUB_PERSONAL_ACCESS_TOKEN`, `api-key`, `auth.token`, `MYSQL_PWD`, `TOKEN2`; not `PATH`,
/// `LOG_LEVEL`, `tokenizer`, `APIHost`, `OAuthClientId` or `AUTH0_DOMAIN`.
pub fn is_secret_name(name: &str) -> bool {
    let chars: Vec<char> = name.chars().collect();
    let mut words = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let starts_word = c.is_uppercase()
            && match chars[..i] {
                [] => false,
                [.., before] if before.is_lowercase() || before.is_ascii_digit() => true,
                [.., before] => {
                    chars.get(i + 1).is_some_and(|next| next.is_lowercase())
                        && !(before == 'O' && chars[i..].starts_with(&['A', 'u', 't', 'h']))
                }
            };
        if starts_word {
            words.push('_');
        }
        words.push(c);
    }
    words.to_uppercase().split(['_', '-', '.']).any(|word| {
        word != "AUTH0"
            && SECRET_WORDS.contains(&word.trim_end_matches(|c: char| c.is_ascii_digit()))
    })
}

/// True when `url` holds a literal credential (§7.4): userinfo (`https://user:pw@host`) whose
/// user or password isn't only `${NAME}` references, a query parameter whose name passes
/// [`is_secret_name`] (`?api_key=…`) and whose value isn't one `${NAME}`, or a path, query
/// parameter or fragment that holds a secret beside its references
/// ([`secret_beside_references`]: `/ghp_…/mcp`, `?q=x.ghp_…`, `#ghp_…`, DECISIONS 121), or a
/// host that does (`ghp_….example.com`). The url is judged as written and percent-decoded
/// (`/x%2Fghp_…`, `?q=a%3Dghp_…`, DECISIONS 127 b).
pub fn url_has_credential(url: &str) -> bool {
    std::iter::once(url.to_string())
        .chain(decodings(url))
        .any(|url| url_holds_credential(&url))
}

/// [`url_has_credential`] for `url` as written.
fn url_holds_credential(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if let Some((userinfo, _)) = authority.rsplit_once('@')
        && !userinfo
            .split(':')
            .all(|part| part.is_empty() || only_references(part))
    {
        return true;
    }
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (before, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let path = before[authority.len()..]
        .split('?')
        .next()
        .unwrap_or_default();
    let pairs = query(rest).split('&');
    pairs.clone().any(|pair| {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        is_secret_name(name) && !value.is_empty() && !is_variable(value)
    }) || [host, path, fragment]
        .into_iter()
        .chain(pairs)
        .any(secret_beside_references)
}

/// `text` percent-decoded (`%2F` is `/`), again and again while that changes it
/// (`%252F`, `%2F`, `/`). Only judged, never shown: the decoded text is no safer to print.
fn decodings(text: &str) -> impl Iterator<Item = String> {
    std::iter::successors(Some(text.to_string()), |text| {
        let decoded = percent_decoded(text);
        (decoded != *text).then_some(decoded)
    })
    .skip(1)
}

/// Each `%` and two hex digits in `text` as the byte they stand for; invalid UTF-8 is replaced.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|b| (*b as char).to_digit(16));
        match (bytes[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (byte, _, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// [`secret_beside_references`] on `text` as written and percent-decoded (`x%2Fghp_…`,
/// DECISIONS 127 b), for a command or an arg.
pub fn secret_even_decoded(text: &str) -> bool {
    std::iter::once(text.to_string())
        .chain(decodings(text))
        .any(|text| secret_beside_references(&text))
}

/// The query string of `url`: after its first `?`, up to a `#`.
fn query(url: &str) -> &str {
    url.split_once('?')
        .map_or("", |(_, query)| query.split('#').next().unwrap_or_default())
}

/// `value` is exactly one `${NAME}`.
pub fn is_variable(value: &str) -> bool {
    value
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .is_some_and(|name| {
            name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        })
}

/// `import/literal-value` (§12): import keeps the value at `path` in `escadre.yaml`
/// (`tools.github.env.LOG_LEVEL`) as text. Names the place, never the value.
pub fn literal_value(path: &str) -> Diagnostic {
    Diagnostic::warning(
        "import/literal-value",
        format!("{path} stays as text in escadre.yaml"),
    )
    .with_fix("make it a variable if it's a secret")
}

/// [`literal_value`] for the url of tool `tool` when its query string holds text that isn't a
/// `${NAME}`: a secret the name rule misses there would go into `escadre.yaml`. Callers refuse a
/// url [`url_has_credential`] flags first.
pub fn literal_url(tool: &str, url: &str) -> Option<Diagnostic> {
    query(url)
        .split('&')
        .any(|pair| {
            let text = pair.split_once('=').map_or(pair, |(_, value)| value);
            !text.is_empty() && !is_variable(text)
        })
        .then(|| literal_value(&format!("tools.{tool}.url")))
}

/// What in `args` passes a literal secret, so callers can say where it is without showing it.
///
/// The answer never holds text taken from a value. It's text from `args` only in a name's place,
/// the flag a parser reads (`--api-key`, `--redis.password`) or the name of an assignment
/// (`GITHUB_TOKEN` in `-e GITHUB_TOKEN=…`, `password` in `-Dpassword=…`, `auth.token` in
/// `--set image.tag=1,auth.token=…`), and only when that text is plainly a name: shaped like one,
/// not starting with a token prefix, sharing no text with its value, and for an assignment in
/// one case (`GITHUB_TOKEN`, `auth.token`). Otherwise it's a known header (`Authorization`),
/// `url`, or a label: `a header`, `an argument`. It finds:
/// - a flag whose name passes [`is_secret_name`], with its value in the same arg (`--token=…`,
///   `--token:…`, `--api-key …`) or in the next one;
/// - an assignment whose name passes it, as an arg, a flag's value in the same arg or a `-D`
///   property, each one of a comma list;
/// - a header after `-H` or a flag whose name holds `header`, or glued to `-H`, whose name passes
///   it or is `Cookie`, written `Name: value` or as two args (`--headers Authorization "…"`);
/// - an arg, or a flag's value in the same arg, that [`url_has_credential`] flags;
/// - an arg, a flag's value in the same arg, an assigned value or a header value that starts
///   with a known token prefix (`ghp_`, `sk-`, `xoxb-`, …).
///
/// A value is literal unless it's blank or only `${NAME}` references after an optional
/// `Bearer `; a header flag's value is judged on its part after `:`. The next arg is a flag's
/// value unless it starts with `--`; `--no-…` flags take none. A `=` followed by nothing, `=`,
/// `,` or a blank is base64 padding, not an assignment. A flag whose name ends in `file`,
/// `path`, `stdin`, `mode`, `url`, `uri`, `type`, `method`, `endpoint`, `dir`, `limit`, `count`,
/// `ttl`, `timeout`, `size` or `length` names something else, not a secret. An arg after `--`,
/// or starting with one `-` right after a flag with no value of its own or after a header flag
/// and a header name, may be a value, so it's never named by its text.
pub fn secret_flag(args: &[String]) -> Option<&str> {
    (0..args.len()).find_map(|i| secret_at(args, i))
}

/// What a row says instead of quoting tool text that [`looks_secret`] (DECISIONS 80).
pub const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";

/// What ends a row that leaves out an `env` key or header name that [`looks_secret`] (DECISIONS
/// 80, 108 (d)): the row points at `env` or `headers` and says `an entry of` it.
pub const NAME_NOT_SHOWN: &str = "(its name looks like it holds a secret, so it isn't shown)";

/// DECISIONS 80: whether quoting `text` from a tool file (a rule pattern, a mode, a command path)
/// could show a secret. [`secret_flag`]'s check (DECISIONS 74: shapes and token prefixes) runs on
/// the whole text, whose header and assignment shapes may span blanks (`-HCookie: session=…`);
/// on its parts between blanks and quotes (a url keeps its `://`, a header its `Name: value`);
/// on those parts split at `(`, `)`, `,`, `/`, `:` and `__` too, so the first word in
/// `Bash(API_KEY=… cmd)`, a path segment, the text after `domain:` and each part of
/// `mcp__<server>__<tool>` stand alone (DECISIONS 80, 82); and on those split at their dots, with
/// each pair of adjacent dot parts joined again, so a token after a dot (`x.ghp_…`) and one whose
/// prefix holds a dot (`ya29.…`, `x.ya29.…`) are found (DECISIONS 100). Last, each part is judged
/// alone once `$`, `{`, `}`, `[` and `]` split it too and a `:-` default has lost its `-`
/// (`${X:-ghp_…}`, `{ghp_…}`), and so is the text after each of its `_` (`github_ghp_…`),
/// DECISIONS 106: alone, since a flag split from its `${…}` value would read as a literal one.
/// And a known token prefix anywhere it starts a word, whatever character comes before it
/// (`x-ghp_…`, `x|ghp_…`), DECISIONS 107. Best effort, like DECISIONS 74.
pub fn looks_secret(text: &str) -> bool {
    let parts = |text: &str, separators: &[char]| -> Vec<String> {
        text.split(|c: char| c.is_whitespace() || separators.contains(&c))
            .filter(|part| !part.is_empty())
            .map(String::from)
            .collect()
    };
    const WORDS: &[char] = &['"', '\'', '`'];
    const SEGMENTS: &[char] = &['"', '\'', '`', '(', ')', ',', '/', ':'];
    const PIECES: &[char] = &[
        '"', '\'', '`', '(', ')', ',', '/', ':', '$', '{', '}', '[', ']',
    ];
    // Each part split at its dots, and each pair of adjacent dot parts joined again, so a token
    // after a dot is found, and so is one whose prefix holds a dot (`x.ya29.…`).
    let dotted = |parts: &[String]| -> Vec<String> {
        parts
            .iter()
            .flat_map(|part| {
                let pieces: Vec<&str> = part.split('.').filter(|p| !p.is_empty()).collect();
                let pairs: Vec<String> = pieces.windows(2).map(|w| w.join(".")).collect();
                pieces.into_iter().map(String::from).chain(pairs)
            })
            .collect()
    };
    let segments = parts(&text.replace("__", " "), SEGMENTS);
    let pieces = parts(&text.replace("__", " ").replace(":-", ":"), PIECES);
    let alone = pieces.iter().chain(&dotted(&pieces)).any(|piece| {
        let tails = piece.match_indices('_').map(|(at, _)| &piece[at + 1..]);
        std::iter::once(piece.as_str())
            .chain(tails)
            .any(|part| !part.is_empty() && secret_flag(&[part.to_string()]).is_some())
    });
    prefix_anywhere(text)
        || secret_flag(&[text.to_string()]).is_some()
        || secret_flag(&parts(text, WORDS)).is_some()
        || secret_flag(&segments).is_some()
        || secret_flag(&dotted(&segments)).is_some()
        || alone
}

/// DECISIONS 107: a known token prefix that starts `text` or follows a character that isn't a
/// letter or a digit, with a letter or a digit right after it (`x-ghp_…`, `!sk-…`); not one
/// inside a word (`desk-top`) or with nothing after it (`task-sk-`).
fn prefix_anywhere(text: &str) -> bool {
    TOKEN_PREFIXES.iter().any(|prefix| {
        text.match_indices(prefix).any(|(at, _)| {
            let starts = text[..at]
                .chars()
                .next_back()
                .is_none_or(|before| !before.is_alphanumeric());
            let goes_on = text[at + prefix.len()..]
                .chars()
                .next()
                .is_some_and(|after| after.is_ascii_alphanumeric());
            starts && goes_on
        })
    })
}

/// DECISIONS 80: `text` when a row may quote it, `None` when it [`looks_secret`].
pub fn quoted(text: &str) -> Option<&str> {
    (!looks_secret(text)).then_some(text)
}

/// The texts a row may quote from a file, joined with `, ` (empty when none can be), and
/// ` (it looks like ...)` when it left out one that [`looks_secret`] (DECISIONS 80, 94).
pub fn quotable<S: AsRef<str>>(texts: &[S]) -> (String, String) {
    let shown: Vec<&str> = texts
        .iter()
        .map(AsRef::as_ref)
        .filter(|text| !looks_secret(text))
        .collect();
    let hidden = match shown.len() < texts.len() {
        true => format!(" {NOT_SHOWN}"),
        false => String::new(),
    };
    (shown.join(", "), hidden)
}

/// `: a, b`, the texts a row lists from a file (keys, mostly), with [`NOT_SHOWN`] after them
/// when [`quotable`] left one out: `holds settings Escadre doesn't manage: a, b`.
pub fn listed<S: AsRef<str>>(texts: &[S]) -> String {
    match quotable(texts) {
        (shown, hidden) if shown.is_empty() => hidden,
        (shown, hidden) => format!(": {shown}{hidden}"),
    }
}

/// Whether `value` holds a literal secret beside its references (DECISIONS 80, 85): the text
/// around every `${…}`, each reference's name, and each `:-` default are checked apart, since
/// [`looks_secret`] splits at `:` and would see `-ghp_…` in a `${X:-ghp_…}`. A default and the
/// text around are checked with `$`, `{` and `}` read as blanks, so a token after a `${` that
/// a nested default or an open reference leaves (`${X:-${ghp_…}}`, `${ghp_…`) starts a part.
pub fn secret_beside_references(value: &str) -> bool {
    let bare = |text: &str| looks_secret(&text.replace(['$', '{', '}'], " "));
    let mut around = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let inner = &rest[start + 2..];
        let Some(end) = inner.find('}') else {
            break;
        };
        around.push_str(&rest[..start]);
        around.push(' ');
        let (name, default) = inner[..end].split_once(":-").unwrap_or((&inner[..end], ""));
        if looks_secret(name) || bare(default) {
            return true;
        }
        rest = &inner[end + 1..];
    }
    around.push_str(rest);
    bare(&around)
}

/// The first `${NAME:-default}` in `value`, shown as `${NAME:-…}`: a default is often a literal
/// token no masker knows, so it never prints (DECISIONS 73, R6).
pub fn with_default(value: &str) -> Option<String> {
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let inner = &rest[start + 2..];
        let end = inner.find('}')?;
        if let Some((name, _)) = inner[..end].split_once(":-") {
            let plain = !name.is_empty()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && !looks_secret(name);
            return Some(format!("${{{}:-…}}", if plain { name } else { "…" }));
        }
        rest = &inner[end + 1..];
    }
    None
}

/// Adds `row` to `rows` unless it's there already.
pub fn push_once(rows: &mut Vec<Unsupported>, row: Unsupported) {
    if !rows.contains(&row) {
        rows.push(row);
    }
}

/// The fix of every row about a server name that isn't an M1 tool name (DECISIONS 87 R2).
pub const RENAME_SERVER: &str =
    "rename it with lowercase letters, digits and dashes (not shell, files or web)";

/// `<label> has a server name Escadre can't use: <name>`, the name written by `quote` (the file's
/// own string syntax), or [`NOT_SHOWN`] instead when it looks like a secret (DECISIONS 80).
pub fn server_name_row(label: &str, name: &str, quote: impl Fn(&str) -> String) -> Unsupported {
    let shown = match quoted(name) {
        Some(name) => format!(": {}", quote(name)),
        None => format!(" {NOT_SHOWN}"),
    };
    Unsupported::new(label, format!("has a server name Escadre can't use{shown}"))
        .with_fix(RENAME_SERVER)
}

/// The one gate on server names (DECISIONS 87 R2, 94): [`server_name_row`] for a name that isn't
/// an M1 tool name or that looks like a secret, so neither reaches a row, a tool or
/// `escadre.yaml`.
pub fn bad_server_name(
    label: &str,
    name: &str,
    quote: impl Fn(&str) -> String,
) -> Option<Unsupported> {
    (!is_tool_name(name) || looks_secret(name)).then(|| server_name_row(label, name, quote))
}

/// The fix of a rule that looks like it holds a secret (DECISIONS 82): it may be hidden only for
/// looking like one (DECISIONS 100), so the fix says what to do either way.
pub const SECRET_RULE_FIX: &str = "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now";

/// DECISIONS 82: `<label> has a rule that looks like it holds a secret, so it isn't shown`. Such
/// a rule is never quoted and never becomes a right; push it with [`push_once`].
pub fn secret_rule(label: &str) -> Unsupported {
    Unsupported::new(
        label,
        "has a rule that looks like it holds a secret, so it isn't shown",
    )
    .with_fix(SECRET_RULE_FIX)
}

/// R9 (DECISIONS 73, 74): `<label> <holder> keeps a secret in its args: <what>` when the command
/// line passes a literal secret, naming only what [`secret_flag`] names, or `an argument` when an
/// arg holds a secret beside its references, even percent-decoded ([`secret_even_decoded`]:
/// `x-ghp_…`, `--opt=x.ghp_…`, `x%2Fghp_…`, DECISIONS 121, 127 b). Args are in Escadre's `${NAME}` syntax.
pub fn args_secret(
    label: &str,
    holder: &str,
    command: &str,
    args: &[String],
) -> Option<Unsupported> {
    let line: Vec<String> = std::iter::once(command.to_string())
        .chain(args.iter().cloned())
        .collect();
    let what = secret_flag(&line).or_else(|| {
        args.iter()
            .any(|arg| secret_even_decoded(arg))
            .then_some(AN_ARGUMENT)
    })?;
    Some(
        Unsupported::new(
            label,
            format!("{holder} keeps a secret in its args: {what}"),
        )
        .with_fix(PASS_THROUGH_VARIABLE),
    )
}

/// DECISIONS 121: `<label> <holder> keeps a secret in its command` when `command` (in Escadre's
/// `${NAME}` syntax) holds a secret beside its references, even percent-decoded
/// ([`secret_even_decoded`]), so it never reaches `escadre.yaml`; [`command_warnings`] then gives it no warning.
pub fn command_secret(label: &str, holder: &str, command: &str) -> Option<Unsupported> {
    secret_even_decoded(command).then(|| {
        Unsupported::new(label, format!("{holder} keeps a secret in its command"))
            .with_fix(PASS_THROUGH_VARIABLE)
    })
}

/// The fix of a secret in a tool's command or args.
const PASS_THROUGH_VARIABLE: &str =
    "pass it through an environment variable, then rerun escadre import";

/// The warnings import gives a stdio tool `tool`'s command line, in this order: its args stay as
/// text when one is literal ([`literal_value`]), and a command by absolute path only works where
/// that file exists (`import/absolute-command`, the path quoted only when it doesn't look like a
/// secret, DECISIONS 80; none for a command [`command_secret`] refuses). Values are in Escadre's
/// `${NAME}` syntax: a provider translates its tool's own references first.
pub fn command_warnings(tool: &str, command: &str, args: &[String]) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    if args.iter().any(|arg| is_literal(arg)) {
        found.push(literal_value(&format!("tools.{tool}.args")));
    }
    if command.starts_with('/') && !secret_even_decoded(command) {
        let message = match quoted(command) {
            None => format!("tools.{tool}.command runs a command by absolute path {NOT_SHOWN}"),
            Some(command) => format!(
                "tools.{tool}.command is an absolute path ({command}), so it only works where that file exists"
            ),
        };
        found.push(
            Diagnostic::warning("import/absolute-command", message)
                .with_fix("use the command's name if it's on PATH"),
        );
    }
    found
}

/// `<label> <holder> has a credential in its url`, with `fix`, when [`url_has_credential`]
/// flags `url`. Without one, [`literal_url`] says whether the url stays as text.
pub fn credential_in_url(label: &str, holder: &str, url: &str, fix: &str) -> Option<Unsupported> {
    url_has_credential(url).then(|| {
        Unsupported::new(label, format!("{holder} has a credential in its url")).with_fix(fix)
    })
}

/// The text of `<dir>/<label>`, its id added to `files` when the file may exist. A read that
/// fails is [`walk::unreadable`]'s row and `None`, so it blocks this candidate only, never the
/// listing (DECISIONS 73 R17).
pub fn read_or_row(
    fs: &dyn FileSystem,
    dir: &str,
    label: &str,
    files: &mut Vec<String>,
    rows: &mut Vec<Unsupported>,
) -> Option<Option<String>> {
    match fs.read(&format!("{dir}/{label}")) {
        Ok(text) => {
            if text.is_some() {
                files.push(format!("file:{dir}/{label}"));
            }
            Some(text)
        }
        Err(_) => {
            files.push(format!("file:{dir}/{label}"));
            rows.push(walk::unreadable(label, EntryKind::File));
            None
        }
    }
}

/// `<label> <holder> has <what> that looks like it holds a secret, so it isn't shown`, for an
/// `env` key or header name of a tool whose values the provider writes (hermes, kimi): such a
/// key is never shown, and never goes to `escadre.yaml` (DECISIONS 80, 94).
pub fn hidden_key(label: &str, holder: &str, what: &str) -> Unsupported {
    Unsupported::new(
        label,
        format!("{holder} has {what} that looks like it holds a secret, so it isn't shown"),
    )
    .with_fix("rename it, then rerun escadre import")
}

/// DECISIONS 115: whether a literal `env` or header value looks like a secret but fails M4's
/// value rules, so it can't become a variable and must never stay as text in `escadre.yaml`.
/// A bearer header is judged on its token.
pub fn unusable_secret(value: &str) -> bool {
    !follows_value_rules(value) && (looks_secret(value) || secret_beside_references(value))
}

/// DECISIONS 115: `<label> <holder> keeps text that looks like a secret in <field> <key>, and
/// Escadre can't make it a variable (it isn't shown)`, for an [`unusable_secret`] value under a
/// key that doesn't look like one.
pub fn unusable_secret_row(label: &str, holder: &str, field: &str, key: &str) -> Unsupported {
    Unsupported::new(
        label,
        format!(
            "{holder} keeps text that looks like a secret in {field} {key}, and Escadre can't make it a variable (it isn't shown)"
        ),
    )
    .with_fix(crate::kit::diagnostics::LEAVE_OUT)
}

/// `value` when a row may quote it as the reference it holds: one plain `${NAME}` whose name
/// doesn't look like a secret (DECISIONS 80, M7 R6).
pub fn plain_reference(value: &str) -> Option<&str> {
    (is_variable(value) && !looks_secret(&value[2..value.len() - 1])).then_some(value)
}

/// For a provider that writes values (hermes, kimi): the variable `value`, found at `from`,
/// moves to. That's the first name §7.4 proposes for `slot`, which never involves the agent's
/// name, or that name with `_2`, `_3`, … when the agent already holds another value under it;
/// a value already held under a name shares it. The core then picks each final name from
/// `slot`.
pub fn take_value(a: &mut ImportedAgent, slot: &SecretSlot, value: &str, from: String) -> String {
    let first = variable_candidates("", slot)
        .into_iter()
        .next()
        .unwrap_or_default();
    let free = |name: &str| a.vars.get(name).is_none_or(|v| v.expose() == value);
    let name = match free(&first) {
        true => first,
        false => (2..)
            .map(|n| format!("{first}_{n}"))
            .find(|name| free(name))
            .unwrap_or_default(),
    };
    if !a.vars.contains_key(&name) {
        a.vars.insert(name.clone(), Secret::new(value.to_string()));
        a.secrets.push(ImportedSecret {
            name: name.clone(),
            from,
        });
    }
    name
}

/// The label for a secret no name can be shown for.
const AN_ARGUMENT: &str = "an argument";

/// The label for a secret header whose name isn't a known one.
const A_HEADER: &str = "a header";

/// [`secret_flag`] for `args[i]`, whose value may sit in the args after it.
fn secret_at(args: &[String], i: usize) -> Option<&str> {
    let arg = args[i].as_str();
    let after = |n: usize| {
        args.get(i + n)
            .map(String::as_str)
            .filter(|next| !next.starts_with("--"))
    };
    // `arg` may be a value rather than a flag: anything after `--`, or an arg starting with one
    // `-` right after a flag with no value of its own, or after a header flag and a header name
    // (`--headers X-Foo -…`).
    // The name of the flag `n` args back, when it has no value of its own.
    let bare_flag = |n: usize| {
        let (_, name, inline) = split_flag(args.get(i.checked_sub(n)?)?)?;
        inline.is_none().then_some(name)
    };
    let may_be_a_value = args[..i].iter().any(|before| before == "--")
        || (arg.starts_with('-')
            && !arg.starts_with("--")
            && (bare_flag(1).is_some() || bare_flag(2).is_some_and(is_header_flag)));
    // A header glued to `-H` (`-HAuthorization: …`) or a property glued to `-D`
    // (`-Dpassword=…`). Without a secret there, `arg` is still read as a flag below.
    if let Some(found) = arg
        .strip_prefix("-H")
        .filter(|rest| rest.starts_with(is_key_char))
        .and_then(secret_header)
    {
        return Some(found);
    }
    if let Some(found) = arg
        .strip_prefix("-D")
        .filter(|rest| rest.contains('='))
        .and_then(secret_value)
    {
        return Some(placed(found, may_be_a_value));
    }
    let Some((flag, name, inline)) = split_flag(arg) else {
        return secret_value(arg);
    };
    let value = inline.or_else(|| after(1).filter(|_| !name.starts_with("no-")));
    let header_flag = is_header_flag(name);
    if header_flag {
        let header_value = if inline.is_some() { after(1) } else { after(2) };
        if let Some(found) = value.and_then(|value| secret_header_arg(value, header_value)) {
            return Some(found);
        }
    }
    if is_secret_flag(name) {
        // A header flag's value is judged on its part after `:` (`X: ${T}` holds no literal).
        let judged = value
            .map(|value| match value.split_once(':') {
                Some((_, rest)) if header_flag => rest,
                _ => value,
            })
            .filter(|value| is_literal(value))?;
        return Some(if !may_be_a_value && shows_no_value(flag, judged) {
            flag
        } else {
            AN_ARGUMENT
        });
    }
    let found = inline.and_then(secret_value)?;
    Some(placed(found, may_be_a_value))
}

/// `found`, unless it holds text from `args` and comes from a value's place: then `an argument`.
fn placed(found: &str, in_value_place: bool) -> &str {
    if in_value_place && !is_fixed(found) {
        AN_ARGUMENT
    } else {
        found
    }
}

/// An answer that holds no text from `args`: a label, `url` or a known header.
fn is_fixed(found: &str) -> bool {
    [AN_ARGUMENT, A_HEADER, "url"].contains(&found) || KNOWN_HEADERS.contains(&found)
}

/// `-H`, or a flag whose name holds `header` (`--header`, `--headers`, `--http-header`).
fn is_header_flag(name: &str) -> bool {
    name == "H" || name.to_ascii_lowercase().contains("header")
}

/// The secret header a header flag's `value` passes: `Name: value` in one arg, or a header name
/// whose value is the arg after it, `next` (`--headers Authorization "Bearer …"`).
fn secret_header_arg(value: &str, next: Option<&str>) -> Option<&'static str> {
    if value.contains(':') {
        return secret_header(value);
    }
    (is_secret_header_name(value) && next.is_some_and(is_literal)).then(|| header_answer(value))
}

/// The secret header `Name: value` holds: when the name is [`is_secret_header_name`] and the
/// value is literal, or when the value starts with a known token prefix.
fn secret_header(header: &str) -> Option<&'static str> {
    let (name, value) = header.split_once(':')?;
    let name = name.trim();
    ((is_secret_header_name(name) && is_literal(value)) || has_token_prefix(value))
        .then(|| header_answer(name))
}

/// Header names an answer may show, as written here.
const KNOWN_HEADERS: [&str; 12] = [
    "Authorization",
    "Proxy-Authorization",
    "Cookie",
    "X-Api-Key",
    "Api-Key",
    "X-Auth-Token",
    "X-Access-Token",
    "X-Api-Token",
    "Api-Token",
    "X-Token",
    "Private-Token",
    "X-Goog-Api-Key",
];

/// A secret header's answer: its name from [`KNOWN_HEADERS`], else `a header`.
fn header_answer(name: &str) -> &'static str {
    KNOWN_HEADERS
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(name))
        .unwrap_or(A_HEADER)
}

/// Endings of flag names that name a path, a mode, a place or a number rather than a secret
/// (`--token-file`, `--password-stdin`, `--auth-mode`, `--token-url`, `--token-limit`).
const NOT_SECRET_ENDINGS: [&str; 16] = [
    "file", "path", "stdin", "mode", "url", "uri", "type", "method", "endpoint", "dir", "limit",
    "count", "ttl", "timeout", "size", "length",
];

fn is_secret_flag(name: &str) -> bool {
    is_secret_name(name) && !NOT_SECRET_ENDINGS.iter().any(|end| name.ends_with(end))
}

/// `arg` as a flag: the dashes and the name (`--api-key`, `--redis.password`), the name alone,
/// and what follows the character after the name in the same arg (`=`, `:`, a blank), if
/// anything does. `None` when `arg` doesn't start with `-` and a name.
fn split_flag(arg: &str) -> Option<(&str, &str, Option<&str>)> {
    let start = arg.len() - arg.trim_start_matches('-').len();
    let end = arg[start..]
        .find(|c: char| !is_key_char(c))
        .map_or(arg.len(), |len| start + len);
    if start == 0 || end == start {
        return None;
    }
    let mut rest = arg[end..].chars();
    let inline = rest.next().map(|_| rest.as_str());
    Some((&arg[..end], &arg[start..end], inline))
}

/// A character of a flag, assignment or header name: `[A-Za-z0-9_.-]`.
fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// `name` is a key (`[A-Za-z0-9_.-]+`, `auth.token`) that passes [`is_secret_name`].
fn is_secret_key(name: &str) -> bool {
    !name.is_empty() && name.chars().all(is_key_char) && is_secret_name(name)
}

/// A header whose literal value is a credential: its name passes [`is_secret_name`], or it's
/// `Cookie`.
fn is_secret_header_name(name: &str) -> bool {
    is_secret_key(name) || name.eq_ignore_ascii_case("cookie")
}

/// The secret `value` holds: an assignment whose name passes [`is_secret_name`] and whose value
/// is literal (`NAME=…`, and each `NAME=…` after a comma), named by that name when it's plainly
/// one; `url` when [`url_has_credential`] flags it; `an argument` when it or an assigned value
/// starts with a known token prefix.
fn secret_value(value: &str) -> Option<&str> {
    let assignments = || {
        std::iter::once(value)
            .chain(value.split(',').skip(1))
            .filter_map(assignment)
    };
    if let Some((name, rest)) =
        assignments().find(|(name, rest)| is_secret_key(name) && is_literal(rest))
    {
        return Some(if is_plain_name(name) && shows_no_value(name, rest) {
            name
        } else {
            AN_ARGUMENT
        });
    }
    if value.contains("://") && url_has_credential(value) {
        return Some("url");
    }
    (has_token_prefix(value) || assignments().any(|(_, rest)| has_token_prefix(rest)))
        .then_some(AN_ARGUMENT)
}

/// `part` as `NAME=value`, unless its `=` is base64 padding: followed by nothing, `=`, `,` or a
/// blank (`aBcKeyXyZ==`, `aBcKeyXyZ=,x`).
fn assignment(part: &str) -> Option<(&str, &str)> {
    let (name, rest) = part.split_once('=')?;
    let padding =
        rest.is_empty() || rest.starts_with(|c: char| matches!(c, '=' | ',') || c.is_whitespace());
    (!padding).then_some((name, rest))
}

/// An assignment's name is plainly a name, not text from a value, in one case: `GITHUB_TOKEN`,
/// `auth.token`; not `MyKeyPass`.
fn is_plain_name(name: &str) -> bool {
    !name.contains(|c: char| c.is_ascii_lowercase())
        || !name.contains(|c: char| c.is_ascii_uppercase())
}

/// `name` (a flag with its dashes, or an assignment's name) can be shown for the secret `value`:
/// at most two dashes, then a letter and up to 63 of `[A-Za-z0-9_.-]`, not starting with a
/// token prefix, and neither holding the other.
fn shows_no_value(name: &str, value: &str) -> bool {
    let bare = name.trim_start_matches('-');
    let value = value.trim();
    name.len() - bare.len() <= 2
        && bare.starts_with(|c: char| c.is_ascii_alphabetic())
        && bare.len() <= 64
        && bare.chars().all(is_key_char)
        && !has_token_prefix(bare)
        && !name.contains(value)
        && !value.contains(name)
}

/// Prefixes well-known services give their tokens.
const TOKEN_PREFIXES: [&str; 19] = [
    "sk-",
    "sk_live_",
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xapp-",
    "AKIA",
    "ASIA",
    "AIza",
    "ya29.",
    "hf_",
    "npm_",
    "pypi-",
    "dop_v1_",
];

/// `text`, trimmed and after an optional `Bearer `, starts with one of [`TOKEN_PREFIXES`] and
/// goes on after it.
fn has_token_prefix(text: &str) -> bool {
    let text = text.trim();
    let text = text.strip_prefix("Bearer ").unwrap_or(text);
    TOKEN_PREFIXES
        .iter()
        .any(|prefix| text.len() > prefix.len() && text.starts_with(prefix))
}

/// A character M4's value rules allow in a secret (M4 spec §2.1): letters, digits and
/// `_ . : , @ / + = -`.
pub fn is_value_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_.:,@/+=-".contains(c)
}

/// `value` passes M4's value rules (M4 spec §2.1): 8 characters or more, each one
/// [`is_value_char`]. A value that doesn't can never be applied as a secret.
pub fn follows_value_rules(value: &str) -> bool {
    value.chars().count() >= 8 && value.chars().all(is_value_char)
}

/// `value` holds text a secret could hide in: it isn't blank, and isn't only `${NAME}`
/// references after an optional `Bearer ` (`${T}`, `${A}${B}`, `Bearer ${T}`).
pub fn is_literal(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty() && !only_references(value.strip_prefix("Bearer ").unwrap_or(value))
}

/// `text` is one or more `${NAME}` references, with nothing else but blanks.
fn only_references(text: &str) -> bool {
    let mut rest = text;
    let mut any = false;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return any;
        }
        let Some(end) = rest.find('}') else {
            return false;
        };
        if !is_variable(&rest[..=end]) {
            return false;
        }
        any = true;
        rest = &rest[end + 1..];
    }
}

/// A name as a part of a variable name (§7.4): uppercased, every character outside `[A-Z0-9]`
/// turned into `_`.
pub fn var_part(name: &str) -> String {
    name.to_uppercase()
        .chars()
        .map(|c| {
            if c.is_ascii_uppercase() || c.is_ascii_digit() {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Where a secret sits, which decides the variable names import tries for it (§7.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretSlot {
    /// `tools.<tool>.env.<key>`.
    Env { tool: String, key: String },
    /// `tools.<tool>.headers.<header>`, its whole value.
    Header { tool: String, header: String },
    /// `tools.<tool>.headers.Authorization` as `Bearer <value>`: the token after `Bearer `.
    Bearer { tool: String },
    /// A channel token: `suffix` is `SLACK_BOT_TOKEN`, `SLACK_APP_TOKEN` or `TELEGRAM_BOT_TOKEN`.
    Channel { channel: String, suffix: String },
}

/// The variable names import tries for a secret of agent `agent`, in order (§7.4):
/// `K`, `<T>_K`, `<A>_<T>_K` for an `env` key; `<T>_<H>`, `<A>_<T>_<H>` for a header;
/// `<T>_TOKEN`, `<A>_<T>_TOKEN` for a bearer token; `<C>_<suffix>`, `<A>_<C>_<suffix>` for a
/// channel token. Each is a variable name: an empty one is left out, and one that starts with a
/// digit gets a `_` in front.
pub fn variable_candidates(agent: &str, slot: &SecretSlot) -> Vec<String> {
    let a = var_part(agent);
    let names = match slot {
        SecretSlot::Env { tool, key } => {
            let (t, k) = (var_part(tool), var_part(key));
            vec![k.clone(), format!("{t}_{k}"), format!("{a}_{t}_{k}")]
        }
        SecretSlot::Header { tool, header } => {
            let (t, h) = (var_part(tool), var_part(header));
            vec![format!("{t}_{h}"), format!("{a}_{t}_{h}")]
        }
        SecretSlot::Bearer { tool } => {
            let t = var_part(tool);
            vec![format!("{t}_TOKEN"), format!("{a}_{t}_TOKEN")]
        }
        SecretSlot::Channel { channel, suffix } => {
            let (c, s) = (var_part(channel), var_part(suffix));
            vec![format!("{c}_{s}"), format!("{a}_{c}_{s}")]
        }
    };
    names
        .into_iter()
        .filter(|name| !name.is_empty())
        .map(|name| {
            if name.starts_with(|c: char| c.is_ascii_digit()) {
                format!("_{name}")
            } else {
                name
            }
        })
        .collect()
}

/// The body of an instruction file (§4's instruction rule): `text` without Escadre's header line
/// and one empty line after it, when its first line is that header.
pub fn instruction_body(text: &str) -> &str {
    let Some(rest) = text.strip_prefix(HEADER) else {
        return text;
    };
    let Some(rest) = rest.strip_prefix('\n') else {
        // The header is only the first line when a newline ends it (or nothing follows).
        return if rest.is_empty() { rest } else { text };
    };
    rest.strip_prefix('\n').unwrap_or(rest)
}

/// The instruction rule's normal form: the header, an empty line, the body without trailing
/// `\n`s, then one `\n`; M1's rendering of a role that is the body.
pub fn instruction_normal_form(text: &str) -> String {
    crate::kit::workspace::instruction(instruction_body(text))
}

/// The role file import writes for role text `role` (§7.2): the text ending with one `\n`, after
/// an empty front matter (`---\n---\n`) when it starts with `---`, since M1 strips front matter
/// from role files.
pub fn role_file(role: &str) -> String {
    let guard = if role.starts_with("---") {
        "---\n---\n"
    } else {
        ""
    };
    format!("{guard}{}\n", role.trim_end_matches('\n'))
}
