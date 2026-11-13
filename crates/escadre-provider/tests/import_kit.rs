//! The rules every provider's `list` shares (M7 spec §4, §7.2, §7.4).

use escadre_provider::kit::dotenv;
use escadre_provider::kit::import::{
    HEADER, SecretSlot, agent_name, instruction_body, instruction_normal_form, is_secret_name,
    is_variable, literal_url, literal_value, role_file, secret_flag, url_has_credential, var_part,
    variable_candidates,
};

#[test]
fn turns_native_names_into_agent_names() {
    assert_eq!(agent_name("reviewer"), "reviewer");
    assert_eq!(agent_name("My Reviewer"), "my-reviewer");
    assert_eq!(agent_name("Main_Bot"), "main-bot");
    assert_eq!(agent_name("--api__v2--"), "api-v2");
    assert_eq!(agent_name("2024 notes"), "agent-2024-notes");
    assert_eq!(agent_name("Research bot"), "research-bot");
    assert_eq!(agent_name("équipe"), "quipe");
    assert_eq!(agent_name("***"), "agent");
    let long = format!("{}-tail", "a".repeat(62));
    assert_eq!(
        agent_name(&long),
        "a".repeat(62),
        "cut to 63, then the dash trimmed"
    );
    assert_eq!(agent_name(&"b".repeat(70)).len(), 63);
}

#[test]
fn knows_secret_names() {
    for secret in [
        "GITHUB_PERSONAL_ACCESS_TOKEN",
        "api-key",
        "OPENAI_APIKEY",
        "CLIENT_SECRET",
        "DB_PASSWORD",
        "DB_PASSWD",
        "DB_PASS",
        "GITLAB_PAT",
        "AUTH",
        "X_AUTHORIZATION",
        "GCP_CREDENTIAL",
        "aws-credentials",
    ] {
        assert!(is_secret_name(secret), "{secret}");
    }
    for plain in [
        "PATH",
        "LOG_LEVEL",
        "TOKENIZER",
        "KEYBOARD",
        "PASSAGE",
        "GITHUB_HOST",
    ] {
        assert!(!is_secret_name(plain), "{plain}");
    }
}

#[test]
fn knows_camel_case_secret_names_and_warns_about_a_kept_url_with_a_query() {
    let missed = [
        "accessToken",
        "apiKey",
        "clientSecret",
        "githubToken",
        "authToken",
        "OAuthToken",
        "dbPassword",
        "githubPAT",
        "x-apiKey",
        "oauth2Token",
        "s3Key",
    ]
    .into_iter()
    .filter(|name| !is_secret_name(name))
    .collect::<Vec<_>>();
    assert!(missed.is_empty(), "not secret names: {missed:?}");
    for plain in [
        "tokenizer",
        "Tokenizer",
        "keyboardLayout",
        "authorName",
        "pathPrefix",
        "APIHost",
        "logLevel",
        "mp3Player",
        "utf8Path",
    ] {
        assert!(!is_secret_name(plain), "{plain}");
    }
    assert!(url_has_credential(
        "https://mcp.example.com/mcp?accessToken=abc"
    ));

    assert_eq!(
        literal_value("tools.github.env.LOG_LEVEL"),
        escadre_provider::Diagnostic::warning(
            "import/literal-value",
            "tools.github.env.LOG_LEVEL stays as text in escadre.yaml"
        )
        .with_fix("make it a variable if it's a secret")
    );
    let kept = |url: &str| literal_url("docs", url);
    assert_eq!(
        kept("https://mcp.example.com/mcp?page=2"),
        Some(literal_value("tools.docs.url")),
        "a query the name rule doesn't flag may still hold a secret"
    );
    assert_eq!(
        kept("https://mcp.example.com/mcp?region=eu&token=${DOCS_TOKEN}"),
        Some(literal_value("tools.docs.url"))
    );
    assert_eq!(
        kept("https://mcp.example.com/mcp?sessionid"),
        Some(literal_value("tools.docs.url"))
    );
    for plain in [
        "https://mcp.example.com/mcp",
        "https://mcp.example.com/mcp?",
        "https://mcp.example.com/mcp?#top",
        "https://mcp.example.com/mcp?page=",
        "https://mcp.example.com/mcp?token=${DOCS_TOKEN}",
        "https://mcp.example.com/mcp#a=1",
    ] {
        assert_eq!(kept(plain), None, "{plain}");
    }
}

#[test]
fn finds_a_secret_passed_as_a_flag() {
    let flag = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        secret_flag(&args).map(str::to_string)
    };
    assert_eq!(
        flag(&["-y", "server-github", "--api-key", "sk-test-1"]).as_deref(),
        Some("--api-key")
    );
    assert_eq!(
        flag(&["--token=ghp-test-1"]).as_deref(),
        Some("--token"),
        "the flag, never its value"
    );
    assert_eq!(flag(&["-key", "abc"]).as_deref(), Some("-key"));
    assert_eq!(flag(&["--auth", "Bearer abc"]).as_deref(), Some("--auth"));
    assert_eq!(
        flag(&["--port", "3000", "--accessToken", "abc"]).as_deref(),
        Some("--accessToken")
    );
    assert_eq!(
        flag(&["--token", "test-${SUFFIX}"]).as_deref(),
        Some("--token"),
        "literal text next to a variable"
    );
    assert_eq!(
        flag(&["--tokenFile", "/run/secrets/token"]).as_deref(),
        Some("--tokenFile"),
        "only -file, -path, _file and _path name a path"
    );
    let passed = [
        &["--api-key", "${API_KEY}"][..],
        &["--api-key", "Bearer ${API_KEY}"],
        &["--auth", "Bearer ${T}"],
        &["--token", "${A}${B}"],
        &["--token=Bearer ${GITHUB_TOKEN}"],
        &["--no-auth", "server.js"],
        &["--token-file", "/run/secrets/token"],
        &["--api-key-path", "/run/secrets/key"],
        &["--secret_file=/run/secrets/secret"],
        &["--auth_path", "/run/secrets/auth"],
        &["--token=${GITHUB_TOKEN}"],
        &["--token="],
        &["--api-key"],
        &["--api-key", "--verbose"],
        &["--port", "3000", "server.js"],
        &["token", "abc"],
        &["--log-level", "debug"],
        &["-p", "abc"],
        &["--", "-"],
        &[],
    ]
    .into_iter()
    .filter(|args| flag(args).is_some())
    .collect::<Vec<_>>();
    assert!(passed.is_empty(), "refused: {passed:?}");
}

#[test]
fn finds_credentials_in_urls() {
    assert!(url_has_credential("https://user:pw@mcp.example.com/mcp"));
    assert!(url_has_credential("https://tok@mcp.example.com"));
    assert!(url_has_credential(
        "https://mcp.example.com/mcp?api_key=abc&x=1"
    ));
    assert!(url_has_credential("https://mcp.example.com/?TOKEN=abc#top"));
    assert!(!url_has_credential("https://mcp.example.com/mcp?page=2"));
    assert!(!url_has_credential(
        "https://mcp.example.com/mcp?token=${DOCS_TOKEN}"
    ));
    assert!(!url_has_credential("https://${DOCS_USER}@mcp.example.com"));
    assert!(!url_has_credential("https://mcp.example.com/a@b"));
    assert!(!url_has_credential("https://mcp.example.com/mcp?token="));
    assert!(is_variable("${GITHUB_TOKEN}"));
    assert!(!is_variable("Bearer ${GITHUB_TOKEN}"));
    assert!(!is_variable("${github}"));
}

#[test]
fn proposes_variable_names_in_order() {
    let env = SecretSlot::Env {
        tool: "github".into(),
        key: "GITHUB_TOKEN".into(),
    };
    assert_eq!(
        variable_candidates("support", &env),
        [
            "GITHUB_TOKEN",
            "GITHUB_GITHUB_TOKEN",
            "SUPPORT_GITHUB_GITHUB_TOKEN"
        ]
    );
    let header = SecretSlot::Header {
        tool: "docs".into(),
        header: "X-Api-Key".into(),
    };
    assert_eq!(
        variable_candidates("my-reviewer", &header),
        ["DOCS_X_API_KEY", "MY_REVIEWER_DOCS_X_API_KEY"]
    );
    assert_eq!(
        variable_candidates(
            "reviewer",
            &SecretSlot::Bearer {
                tool: "docs".into()
            }
        ),
        ["DOCS_TOKEN", "REVIEWER_DOCS_TOKEN"]
    );
    let channel = |suffix: &str| SecretSlot::Channel {
        channel: "support".into(),
        suffix: suffix.into(),
    };
    assert_eq!(
        variable_candidates("support", &channel("SLACK_BOT_TOKEN")),
        ["SUPPORT_SLACK_BOT_TOKEN", "SUPPORT_SUPPORT_SLACK_BOT_TOKEN"]
    );
    assert_eq!(
        variable_candidates("main", &channel("TELEGRAM_BOT_TOKEN")),
        [
            "SUPPORT_TELEGRAM_BOT_TOKEN",
            "MAIN_SUPPORT_TELEGRAM_BOT_TOKEN"
        ]
    );
    assert_eq!(var_part("help-desk.v2"), "HELP_DESK_V2");
}

#[test]
fn applies_the_instruction_rule() {
    let rendered = format!("{HEADER}\n\nReview pull requests.\n");
    assert_eq!(instruction_body(&rendered), "Review pull requests.\n");
    assert_eq!(instruction_normal_form(&rendered), rendered);
    assert_eq!(
        instruction_normal_form("Review pull requests."),
        rendered,
        "no header, no trailing newline"
    );
    assert_eq!(
        instruction_normal_form("Review pull requests.\n\n\n"),
        rendered
    );
    assert_eq!(
        instruction_normal_form(&format!("{HEADER}\nReview pull requests.\n")),
        rendered,
        "the empty line after the header is optional"
    );
    assert_eq!(
        instruction_body(&format!("{HEADER}\n\n\nReview.\n")),
        "\nReview.\n",
        "only one empty line goes"
    );
    assert_eq!(
        instruction_normal_form("Review pull requests.\r\n"),
        format!("{HEADER}\n\nReview pull requests.\r\n"),
        "CRLF stays a difference"
    );
    assert_eq!(
        instruction_body(&format!("{HEADER} and more\n")),
        format!("{HEADER} and more\n"),
        "the header is a whole line"
    );
    assert_eq!(instruction_normal_form(HEADER), format!("{HEADER}\n\n\n"));
    let once = instruction_normal_form("x\n\n");
    assert_eq!(instruction_normal_form(&once), once, "idempotent");
}

#[test]
fn writes_role_files_that_render_back_to_the_same_text() {
    assert_eq!(
        role_file("Review pull requests."),
        "Review pull requests.\n"
    );
    assert_eq!(role_file("Review.\n\n"), "Review.\n");
    assert_eq!(
        role_file("---\ntitle: notes\n---\nReview.\n"),
        "---\n---\n---\ntitle: notes\n---\nReview.\n"
    );
}

#[test]
fn reads_a_value_inside_one_block() {
    let text = "SLACK_BOT_TOKEN=xoxb-mine\n# BEGIN escadre:channels.help\nSLACK_BOT_TOKEN=xoxb-help\nSLACK_ALLOWED_USERS=\n# END escadre:channels.help\n# BEGIN escadre:channels.ops\nSLACK_BOT_TOKEN=xoxb-ops\n# END escadre:channels.ops\n";
    let value = |block: &str, name: &str| {
        dotenv::value_in(text, block, name).map(|s| s.expose().to_string())
    };
    assert_eq!(
        value("channels.help", "SLACK_BOT_TOKEN").as_deref(),
        Some("xoxb-help")
    );
    assert_eq!(
        value("channels.ops", "SLACK_BOT_TOKEN").as_deref(),
        Some("xoxb-ops")
    );
    assert_eq!(value("channels.help", "SLACK_ALLOWED_USERS"), None, "empty");
    assert_eq!(value("channels.help", "SLACK_APP_TOKEN"), None);
    assert_eq!(
        dotenv::value(text, "SLACK_BOT_TOKEN").map(|s| s.expose().to_string()),
        Some("xoxb-mine".into()),
        "value still reads outside the blocks only"
    );
}
