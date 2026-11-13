use escadre_provider::kit::dotenv::{EnvLine, scan, value};

fn line(line: usize, name: &str, empty: bool, block: Option<&str>) -> EnvLine {
    EnvLine {
        line,
        name: name.into(),
        empty,
        block: block.map(str::to_string),
    }
}

/// A profile `.env` written by hand: comments, `export`, quoted keys and values, garbage.
const BY_HAND: &str = "# Hermes profile\n\
OPENROUTER_API_KEY=sk-or-example\n\
export ANTHROPIC_API_KEY = \"sk-ant-example\"   # mine\n\
\t 'SLACK_BOT_TOKEN'=xoxb-quoted-key\n\
\"TELEGRAM_BOT_TOKEN\" = '123:abc'\n\
\n\
not an assignment\n\
=nothing\n\
1BAD=x\n\
BAD-NAME=x\n\
'UNCLOSED=x\n\
MULTI=\"first line\n\
second line\"\n\
EMPTY=\n\
WINDOWS=yes\r\n\
exportFOO=1\n\
export=2\n\
export  SPACED\t=\t3\n";

#[test]
fn finds_every_assignment_and_skips_everything_else() {
    assert_eq!(
        scan(BY_HAND),
        [
            line(2, "OPENROUTER_API_KEY", false, None),
            line(3, "ANTHROPIC_API_KEY", false, None),
            line(4, "SLACK_BOT_TOKEN", false, None),
            line(5, "TELEGRAM_BOT_TOKEN", false, None),
            line(12, "MULTI", false, None),
            line(14, "EMPTY", true, None),
            line(15, "WINDOWS", false, None),
            line(16, "exportFOO", false, None),
            line(17, "export", false, None),
            line(18, "SPACED", false, None),
        ]
    );
    assert_eq!(scan(""), []);
    assert_eq!(scan("\n\n# only comments\n"), []);
}

#[test]
fn reads_values_the_way_dotenv_files_write_them() {
    let v = |text: &str| value(text, "K").map(|s| s.expose().to_string());
    assert_eq!(v("K=plain"), Some("plain".into()));
    assert_eq!(v("K=  spaced out  "), Some("spaced out".into()));
    assert_eq!(v("K=value # a comment"), Some("value".into()));
    assert_eq!(v("K=value\t# a comment"), Some("value".into()));
    assert_eq!(v("K=a#b"), Some("a#b".into()), "no blank before #");
    assert_eq!(v("K= #x"), Some("#x".into()), "blanks after = come first");
    assert_eq!(
        v("K=\"double # kept\" # gone"),
        Some("double # kept".into())
    );
    assert_eq!(v("K='single'trailing"), Some("single".into()));
    assert_eq!(v("K=\"unclosed rest"), Some("unclosed rest".into()));
    assert_eq!(v("K=\"a\\\"b\""), Some("a\\".into()), "no escapes");
    assert_eq!(v("export K=exported"), Some("exported".into()));
    assert_eq!(v("'K'=quoted key"), Some("quoted key".into()));
    assert_eq!(
        v("K=one\r\nK=two\r\n"),
        Some("two".into()),
        "the last one wins"
    );
    for empty in ["K=", "K=  ", "K=\"\"", "K=''", "K=\t\"\"  # nothing"] {
        assert_eq!(v(empty), None, "{empty:?} is empty");
    }
    assert_eq!(v("OTHER=x"), None);
    assert_eq!(v(""), None);
    assert_eq!(value("K=set", "k"), None, "names are case-sensitive");
}

#[test]
fn says_whether_each_value_is_empty() {
    let text = "A=\nB=\"\"\nC=''\nD=   \nE=\" \"\nF=x\nG= # x\nH=  #x\n";
    let empty: Vec<(String, bool)> = scan(text).into_iter().map(|l| (l.name, l.empty)).collect();
    assert_eq!(
        empty,
        [
            ("A".to_string(), true),
            ("B".into(), true),
            ("C".into(), true),
            ("D".into(), true),
            ("E".into(), false),
            ("F".into(), false),
            ("G".into(), false),
            ("H".into(), false),
        ]
    );
}

#[test]
fn knows_which_lines_sit_in_escadres_blocks() {
    let text = "OPENROUTER_API_KEY=sk-or-example\n\
\n\
# BEGIN escadre:channels.help\n\
SLACK_BOT_TOKEN=xoxb-1-example\n\
SLACK_ALLOWED_USERS=U024BE7LH\n\
# END escadre:channels.help\n\
SLACK_BOT_TOKEN=xoxb-yours\n\
  # BEGIN escadre:channels.ops  \n\
TELEGRAM_BOT_TOKEN=1:a\n\
# END escadre:channels.other\n\
# END escadre:channels.ops\n\
# BEGIN escadre:never-closed\n\
GATEWAY_ALLOW_ALL_USERS=true\n";
    assert_eq!(
        scan(text),
        [
            line(1, "OPENROUTER_API_KEY", false, None),
            line(4, "SLACK_BOT_TOKEN", false, Some("channels.help")),
            line(5, "SLACK_ALLOWED_USERS", false, Some("channels.help")),
            line(7, "SLACK_BOT_TOKEN", false, None),
            line(9, "TELEGRAM_BOT_TOKEN", false, Some("channels.ops")),
            line(13, "GATEWAY_ALLOW_ALL_USERS", false, None),
        ]
    );
    assert_eq!(
        value(text, "SLACK_BOT_TOKEN").map(|s| s.expose().to_string()),
        Some("xoxb-yours".into())
    );
    assert_eq!(value(text, "TELEGRAM_BOT_TOKEN"), None, "only in a block");
    assert_eq!(value(text, "SLACK_ALLOWED_USERS"), None);
    assert_eq!(
        value(text, "GATEWAY_ALLOW_ALL_USERS").map(|s| s.expose().to_string()),
        Some("true".into()),
        "an unclosed BEGIN hides nothing"
    );
}

#[test]
fn reads_a_hand_written_profile() {
    let v = |name: &str| value(BY_HAND, name).map(|s| s.expose().to_string());
    assert_eq!(v("OPENROUTER_API_KEY"), Some("sk-or-example".into()));
    assert_eq!(v("ANTHROPIC_API_KEY"), Some("sk-ant-example".into()));
    assert_eq!(v("SLACK_BOT_TOKEN"), Some("xoxb-quoted-key".into()));
    assert_eq!(v("TELEGRAM_BOT_TOKEN"), Some("123:abc".into()));
    assert_eq!(v("MULTI"), Some("first line".into()));
    assert_eq!(v("WINDOWS"), Some("yes".into()));
    assert_eq!(v("SPACED"), Some("3".into()));
    assert_eq!(v("UNCLOSED"), None);
    assert_eq!(v("BAD"), None);
    assert_eq!(v("EMPTY"), None);
    assert_eq!(
        format!("{:?}", value(BY_HAND, "OPENROUTER_API_KEY")),
        "Some(Secret(***))"
    );
}
