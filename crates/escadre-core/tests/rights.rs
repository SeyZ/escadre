use escadre_core::{format_right, parse_right};
use escadre_provider::{BuiltinRight, Right};

fn mcp(tool: &str, name: &str) -> Right {
    Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    }
}

#[test]
fn parses_and_formats_rights() {
    let cases = [
        ("shell", Some(Right::Builtin(BuiltinRight::Shell))),
        ("files.read", Some(Right::Builtin(BuiltinRight::FilesRead))),
        ("web.search", Some(Right::Builtin(BuiltinRight::WebSearch))),
        (
            "github.get_pull_request",
            Some(mcp("github", "get_pull_request")),
        ),
        ("github.*", Some(mcp("github", "*"))),
        ("my-tool.Run-2", Some(mcp("my-tool", "Run-2"))),
        ("files.delete", None),
        ("web.browse", None),
        ("github get", None),
        ("Github.x", None),
        ("github.", None),
        ("github.a.b", None),
        ("shell.*x", None),
    ];
    for (input, expected) in cases {
        assert_eq!(parse_right(input), expected, "{input}");
        if let Some(right) = expected {
            assert_eq!(format_right(&right), input);
        }
    }
}
