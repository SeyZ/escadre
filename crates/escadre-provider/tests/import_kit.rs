//! The rules every provider's `list` shares (M7 spec §4, §7.2, §7.4).
//!
//! Cases that hold a test credential report a failure by case number and expected name only, so
//! no failure output ever shows a value.

use escadre_provider::kit::dotenv;
use escadre_provider::kit::import::{
    HEADER, SecretSlot, agent_name, instruction_body, instruction_normal_form, is_secret_name,
    is_variable, literal_url, literal_value, looks_secret, role_file, secret_flag,
    url_has_credential, var_part, variable_candidates,
};

/// The numbers of the cases `wrong` returns true for.
fn failing<T>(cases: &[T], wrong: impl Fn(&T) -> bool) -> Vec<usize> {
    (0..cases.len()).filter(|&i| wrong(&cases[i])).collect()
}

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
    let secrets = [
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
        "TOKEN2",
        "GITHUB_TOKEN2",
        "API_KEY1",
        "PWD",
        "MYSQL_PWD",
        "DB_PWD",
        "CREDS",
        "AWS_CREDS",
        "apikey",
        "authtoken",
        "accesstoken",
        "apitoken",
        "secretkey",
        "auth.token",
        "db.password",
        "AUTH0_CLIENT_SECRET",
        "Auth0Token",
        "GPG_PASSPHRASE",
        "passphrase",
        "clientsecret",
        "privatekey",
        "refreshtoken",
    ];
    let plain = [
        "PATH",
        "LOG_LEVEL",
        "TOKENIZER",
        "KEYBOARD",
        "PASSAGE",
        "GITHUB_HOST",
        "OAUTH2",
        "PATH2",
        "OLDPWD",
        "AUTH0_DOMAIN",
        "AUTH0_CLIENT_ID",
        "auth0Domain",
        "server.host",
    ];
    let missed: Vec<&str> = secrets
        .into_iter()
        .filter(|name| !is_secret_name(name))
        .collect();
    let flagged: Vec<&str> = plain
        .into_iter()
        .filter(|name| is_secret_name(name))
        .collect();
    assert!(
        missed.is_empty() && flagged.is_empty(),
        "not secret names: {missed:?}; wrongly secret: {flagged:?}"
    );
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
        "APIToken",
        "SSHKey",
        "DBPassword",
        "JWTSecret",
        "GHToken",
        "AWSSecret",
        "XToken",
        "XPassword",
        "XApiKey",
        "MyOAuthToken",
    ]
    .into_iter()
    .filter(|name| !is_secret_name(name))
    .collect::<Vec<_>>();
    let flagged = [
        "tokenizer",
        "Tokenizer",
        "keyboardLayout",
        "authorName",
        "pathPrefix",
        "APIHost",
        "logLevel",
        "mp3Player",
        "utf8Path",
        "OAuthClientId",
        "XHost",
        "myOAuthClientId",
    ]
    .into_iter()
    .filter(|name| is_secret_name(name))
    .collect::<Vec<_>>();
    assert!(
        missed.is_empty() && flagged.is_empty(),
        "not secret names: {missed:?}; wrongly secret: {flagged:?}"
    );
    assert!(
        url_has_credential("https://mcp.example.com/mcp?accessToken=abc"),
        "accessToken in the query"
    );

    assert_eq!(
        literal_value("tools.github.env.LOG_LEVEL"),
        escadre_provider::Diagnostic::warning(
            "import/literal-value",
            "tools.github.env.LOG_LEVEL stays as text in escadre.yaml"
        )
        .with_fix("make it a variable if it's a secret")
    );
    let warned = [
        "https://mcp.example.com/mcp?page=2",
        "https://mcp.example.com/mcp?region=eu&token=${DOCS_TOKEN}",
        "https://mcp.example.com/mcp?sessionid",
    ];
    let wrong = failing(&warned, |url| {
        literal_url("docs", url) != Some(literal_value("tools.docs.url"))
    });
    assert!(wrong.is_empty(), "no warning for cases {wrong:?}");
    let quiet = [
        "https://mcp.example.com/mcp",
        "https://mcp.example.com/mcp?",
        "https://mcp.example.com/mcp?#top",
        "https://mcp.example.com/mcp?page=",
        "https://mcp.example.com/mcp?token=${DOCS_TOKEN}",
        "https://mcp.example.com/mcp#a=1",
    ];
    let wrong = failing(&quiet, |url| literal_url("docs", url).is_some());
    assert!(wrong.is_empty(), "a warning for cases {wrong:?}");
}

#[test]
fn finds_a_secret_passed_as_a_flag() {
    let found = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        secret_flag(&args).map(str::to_string)
    };
    // (args, the answer, the values in them). An answer is a flag, a name, a known header,
    // `url` or a label, and never shares text with a value.
    let refused: &[(&[&str], &str, &[&str])] = &[
        (
            &["-y", "server-github", "--api-key", "sk-test-1"],
            "--api-key",
            &["sk-test-1"],
        ),
        (&["--token=ghp-test-1"], "--token", &["ghp-test-1"]),
        (&["-key", "abc"], "-key", &["abc"]),
        (&["--auth", "Bearer abc"], "--auth", &["Bearer abc"]),
        (
            &["--port", "3000", "--accessToken", "abc"],
            "--accessToken",
            &["abc"],
        ),
        (
            &["--token", "test-${SUFFIX}"],
            "--token",
            &["test-${SUFFIX}"],
        ),
        (
            &["--tokenFile", "/run/secrets/token"],
            "--tokenFile",
            &["/run/secrets/token"],
        ),
        // A flag and its value in one arg.
        (&["--api-key sk-test-1"], "--api-key", &["sk-test-1"]),
        (
            &["--secret-key c2VjcmV0IGtleQ=="],
            "--secret-key",
            &["c2VjcmV0IGtleQ=="],
        ),
        (&["--auth-token sk-test-1"], "--auth-token", &["sk-test-1"]),
        (
            &["--auth-token sk-test-1", "server.js"],
            "--auth-token",
            &["sk-test-1"],
        ),
        (&["--token:abc"], "--token", &["abc"]),
        (&["--secret-key=xyz"], "--secret-key", &["xyz"]),
        // Assignments, headers and urls under neutral flags.
        (
            &["run", "-e", "GITHUB_TOKEN=ghp-test-1", "img"],
            "GITHUB_TOKEN",
            &["ghp-test-1"],
        ),
        (
            &["--env", "GITHUB_TOKEN=ghp-test-1"],
            "GITHUB_TOKEN",
            &["ghp-test-1"],
        ),
        (
            &["--env=GITHUB_TOKEN=ghp-test-1"],
            "GITHUB_TOKEN",
            &["ghp-test-1"],
        ),
        (
            &["GITHUB_TOKEN=ghp-test-1", "npx", "server"],
            "GITHUB_TOKEN",
            &["ghp-test-1"],
        ),
        (
            &[
                "mcp-remote",
                "https://mcp.example.com/sse",
                "--header",
                "Authorization: Bearer sk-test-1",
            ],
            "Authorization",
            &["Bearer sk-test-1"],
        ),
        (&["-H", "X-Api-Key: sk-test-1"], "X-Api-Key", &["sk-test-1"]),
        (
            &["--headers=Authorization:sk-test-1"],
            "Authorization",
            &["sk-test-1"],
        ),
        (
            &["mcp-remote", "https://user:pw@mcp.example.com/sse"],
            "url",
            &["user:pw"],
        ),
        (
            &[
                "mcp-remote",
                "https://mcp.example.com/sse?api_key=sk-test-1",
            ],
            "url",
            &["sk-test-1"],
        ),
        (
            &["--url=https://user:pw@mcp.example.com"],
            "url",
            &["user:pw"],
        ),
        // An acronym before the word, an inline value on a --no- flag, a value starting with -.
        (&["--APIToken", "sk-test-1"], "--APIToken", &["sk-test-1"]),
        (&["--no-token=sk-test-1"], "--no-token", &["sk-test-1"]),
        (&["--token", "-Xy7test"], "--token", &["-Xy7test"]),
        // Dotted keys, a header glued to -H, a one-letter acronym.
        (
            &["--set", "auth.token=sk-test-1"],
            "auth.token",
            &["sk-test-1"],
        ),
        (
            &["--set=auth.token=sk-test-1"],
            "auth.token",
            &["sk-test-1"],
        ),
        (
            &["-HAuthorization: Bearer sk-test-1"],
            "Authorization",
            &["Bearer sk-test-1"],
        ),
        (&["-HX-Api-Key: sk-test-1"], "X-Api-Key", &["sk-test-1"]),
        (
            &["-HX-Api-Key:sk-test-1", "server.js"],
            "X-Api-Key",
            &["sk-test-1"],
        ),
        (&["-HAPI_KEY=sk-test-1"], "-HAPI_KEY", &["sk-test-1"]),
        (&["--XToken", "sk-test-1"], "--XToken", &["sk-test-1"]),
        (
            &["-e", "AUTH0_CLIENT_SECRET=test-1"],
            "AUTH0_CLIENT_SECRET",
            &["test-1"],
        ),
        // Dotted flags, headers in two args, an arg that may be a value, -D properties, comma
        // lists, other header flags and cookies, passphrases.
        (
            &["--redis.password", "hunter2"],
            "--redis.password",
            &["hunter2"],
        ),
        (
            &["-redis.password", "hunter2"],
            "-redis.password",
            &["hunter2"],
        ),
        (
            &["--github.token", "ghp-test-1"],
            "--github.token",
            &["ghp-test-1"],
        ),
        (&["--db.password=x"], "--db.password", &["x"]),
        (
            &[
                "--headers",
                "Authorization",
                "Bearer sk-test-1",
                "http://127.0.0.1:9/sse",
            ],
            "Authorization",
            &["Bearer sk-test-1"],
        ),
        (
            &["-H", "Authorization", "Bearer sk-test-1"],
            "Authorization",
            &["Bearer sk-test-1"],
        ),
        (
            &["--headers", "Cookie", "session=test-1"],
            "Cookie",
            &["session=test-1"],
        ),
        (
            &["--foo", "-Xy7SecretToken", "x"],
            "an argument",
            &["-Xy7SecretToken"],
        ),
        (
            &["--foo", "-abcKeyXyz", "x"],
            "an argument",
            &["-abcKeyXyz"],
        ),
        (&["-Dpassword=hunter2"], "password", &["hunter2"]),
        (&["-Dtoken=test-1"], "token", &["test-1"]),
        (
            &["--set", "image.tag=1,auth.token=test-1"],
            "auth.token",
            &["test-1"],
        ),
        (
            &["--http-header", "Authorization: Bearer test-1"],
            "Authorization",
            &["Bearer test-1"],
        ),
        (
            &["--header", "Cookie: session=test-1"],
            "Cookie",
            &["session=test-1"],
        ),
        (&["--passphrase", "hunter2"], "--passphrase", &["hunter2"]),
        // Text in a value's place is never the answer: an unknown header name, a name that
        // isn't plainly one, a -D or -H arg that may be a flag's value, a user:token pair.
        (
            &["-H", "SuperSecret2024", "x"],
            "a header",
            &["SuperSecret2024", "x"],
        ),
        (
            &["--header", "ghp_aBcKeyXyz9", "x"],
            "a header",
            &["ghp_aBcKeyXyz9"],
        ),
        (
            &["--auth-header", "MyPass123", "server.js"],
            "a header",
            &["MyPass123"],
        ),
        (
            &["--auth-header", "aBcKeyXyZ123", "server.js"],
            "a header",
            &["aBcKeyXyZ123"],
        ),
        (&["--foo", "-DaBcKeyXyZ=,x"], "an argument", &["aBcKeyXyZ"]),
        (&["--foo", "-HaBcKeyXyZ: x"], "a header", &["aBcKeyXyZ"]),
        (
            &["--auth-header", "user:ghp_abcdef"],
            "a header",
            &["user", "ghp_abcdef"],
        ),
        (
            &["--foo", "-Dpassword=hunter2"],
            "an argument",
            &["hunter2"],
        ),
        (
            &["--foo", "MyKeyPass=word99"],
            "an argument",
            &["MyKeyPass", "word99"],
        ),
        (&["2FA_TOKEN=test-1"], "an argument", &["test-1"]),
        (&["AKIA_TOKEN=abc"], "an argument", &["abc"]),
        (&["--token", "x--token"], "an argument", &["x--token"]),
        // A header flag's value is judged on its value part.
        (
            &["--auth-header", "X: hunter2"],
            "--auth-header",
            &["hunter2"],
        ),
        // The value of a two-arg header, and anything after `--`, sit in a value's place.
        (
            &["--headers", "X-Foo", "-aBcKeyXyz", "http://127.0.0.1:9/sse"],
            "an argument",
            &["-aBcKeyXyz"],
        ),
        (
            &["-H", "X-Foo", "-MySecretPass", "x"],
            "an argument",
            &["-MySecretPass"],
        ),
        (
            &["--", "-MySecretPass", "x"],
            "an argument",
            &["-MySecretPass"],
        ),
        (
            &["server.js", "--", "--MySecretPass", "x"],
            "an argument",
            &["--MySecretPass"],
        ),
        // A flag is shown with at most two dashes and up to 64 characters after them.
        (&["---token", "abc"], "an argument", &["abc"]),
        (
            &[
                "--aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-token",
                "abc",
            ],
            "--aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-token",
            &["abc"],
        ),
        (
            &[
                "--aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-token",
                "abc",
            ],
            "an argument",
            &["abc"],
        ),
        // Token prefixes inside headers and -D, and a url through -D.
        (
            &["--header", "X-Foo: Bearer ghp_test1"],
            "a header",
            &["ghp_test1"],
        ),
        (&["-HX-Foo: ghp_test1"], "a header", &["ghp_test1"]),
        (&["-Dfoo=ghp_test1"], "an argument", &["ghp_test1"]),
        (
            &["-Durl=https://user:pw@mcp.example.com"],
            "url",
            &["user:pw"],
        ),
    ];
    let wrong_answers: Vec<(usize, &str)> = failing(refused, |(args, answer, _)| {
        found(args).as_deref() != Some(*answer)
    })
    .into_iter()
    .map(|i| (i, refused[i].1))
    .collect();
    let shares_text = |answer: &str, values: &[&str]| {
        values
            .iter()
            .any(|value| answer.contains(value) || value.contains(answer))
    };
    let leaking = failing(refused, |(args, _, values)| {
        found(args).is_some_and(|answer| shares_text(&answer, values))
    });

    let passed: &[&[&str]] = &[
        &["--api-key", "${API_KEY}"],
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
        &["--api-key", "Bearer ${API_KEY}"],
        &["--auth", "Bearer ${T}"],
        &["--token", "${A}${B}"],
        &["--token=Bearer ${GITHUB_TOKEN}"],
        &["--no-auth", "server.js"],
        &["--token-file", "/run/secrets/token"],
        &["--api-key-path", "/run/secrets/key"],
        &["--secret_file=/run/secrets/secret"],
        &["--auth_path", "/run/secrets/auth"],
        &["--env", "GITHUB_TOKEN=${GITHUB_TOKEN}"],
        &["-e", "LOG_LEVEL=debug"],
        &["GITHUB_TOKEN=${GITHUB_TOKEN}", "npx"],
        &["--header", "Authorization: Bearer ${API_TOKEN}"],
        &["-H", "X-Api-Key:${DOCS_KEY}"],
        &["--header", "Accept: text/event-stream"],
        &[
            "mcp-remote",
            "https://${DOCS_USER}:${DOCS_PASSWORD}@mcp.example.com/sse",
        ],
        &[
            "mcp-remote",
            "https://mcp.example.com/sse?token=${DOCS_TOKEN}",
        ],
        &["-y", "@modelcontextprotocol/server-github"],
        &["--email", "me@example.com"],
        &["--password-stdin", "ghcr.io"],
        &["--auth-mode", "oauth"],
        &["--token-url", "https://mcp.example.com/token"],
        &["--token-uri", "https://mcp.example.com/token"],
        &["--key-type", "ed25519"],
        &["--auth-method", "oauth"],
        &["--token-endpoint", "https://mcp.example.com/token"],
        &["--secret-dir", "/run/secrets"],
        &["--token-limit", "4096"],
        &["--token-count", "3"],
        &["--auth-ttl", "60"],
        &["--auth-timeout", "30"],
        &["--key-size", "2048"],
        &["--secret-length", "32"],
        &["-HAuthorization: Bearer ${API_TOKEN}"],
        &["-HAccept: text/event-stream"],
        &["--set", "replicas=2"],
        &["--set", "auth.token=${AUTH_TOKEN}"],
        &["-e", "AUTH0_DOMAIN=example.auth0.com"],
        &["--server.host", "h"],
        &["--headers", "Authorization", "Bearer ${T}"],
        &["--headers", "Accept", "text/plain"],
        &["--headers", "Authorization", "--verbose"],
        &["--set", "image.tag=1,replicas=2"],
        &["-Dfile.encoding=UTF-8"],
        &["--data", "aBcKeyXyZ=="],
        &["--region", "ASIA"],
        &["--model", "sky-1"],
        // Base64 padding is never an assignment.
        &["--keys", "aBcKeyXyZ==,dEfG=="],
        &["--data", "aBcKeyXyZ== "],
        &["--data", "aBcKeyXyZ=,x"],
        // A header flag's value is judged on its value part.
        &["--auth-header", "X: ${T}"],
        &["--auth-header", "Authorization: Bearer ${T}"],
    ];
    let wrongly_refused = failing(passed, |args| found(args).is_some());

    // A known token prefix is refused wherever it sits, named by a label.
    let prefixes = [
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
    let mut missed_prefixes = Vec::new();
    for prefix in prefixes {
        let token = format!("{prefix}test1");
        let shapes = [
            vec!["--model".to_string(), token.clone()],
            vec![token.clone()],
            vec![format!("--foo={token}")],
            vec![format!("GH={token}")],
            vec!["--foo".to_string(), format!("Bearer {token}")],
        ];
        for (shape, args) in shapes.iter().enumerate() {
            let answer = secret_flag(args);
            if answer != Some("an argument") || answer.is_some_and(|a| shares_text(a, &[&token])) {
                missed_prefixes.push((prefix, shape));
            }
        }
    }
    assert!(
        wrong_answers.is_empty()
            && leaking.is_empty()
            && wrongly_refused.is_empty()
            && missed_prefixes.is_empty(),
        "wrong answers (case, expected): {wrong_answers:?}; answers sharing text with a value \
         (case): {leaking:?}; refused cases: {wrongly_refused:?}; prefixes missed (prefix, \
         shape): {missed_prefixes:?}"
    );
}

/// DECISIONS 80: what a row may quote. Text glued to `Tool(`, `__` or `:` is judged on its own.
#[test]
fn tells_tool_text_that_looks_like_a_secret_from_text_it_can_quote() {
    let hidden = [
        "Bash(API_KEY=abcd1234 npm start)",
        "Bash(AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMIK7MDENG python x)",
        "Bash(TOKEN=abc123 make)",
        "Bash(ghp_abcdef123)",
        "Bash(sk-abcdef123)",
        "WebFetch(domain:ghp_abcdef123.io)",
        "mcp__github__ghp_abcdef123",
        "mcp__nope__x(Bearer ghp_abcdef123)",
        "Bash(curl -H \"Authorization: Bearer ghp_abcdef123\" https://api.github.com)",
        "Bash(curl https://u:p@api.example.com)",
        // Only the whole text keeps a header glued to `-H` with its value after a blank.
        "-HCookie: session=abc123",
        // Glued to `(`: the whole text keeps the url.
        "WebFetch(https://u:p@api.example.com)",
        // Only the parts between blanks keep a second url whole: the whole text reads the first.
        "Bash(curl https://mirror.example.com/a https://user:hunter2@example.com/x)",
        "Bash(export TOKEN=abc123)",
        "Bash(a,ghp_abcdef123)",
        "/home/me/.local/sk-proj-test123/bin/server",
        "sk-test-abc123",
        // DECISIONS 100: a dot separates parts too, in names, rules and values alike.
        "x.ghp_abcdef123",
        "mcp__github__x.ghp_abcdef123",
        "${X.ghp_abcdef123}",
        "notes.npm_debug",
        // A known prefix that holds a dot, alone, inside a rule, after `__` and after a dot.
        "ya29.abcdefgh",
        "Bash(ya29.abcdefgh)",
        "mcp__github__ya29.abcdefgh",
        "WebFetch(domain:ya29.abcdefgh)",
        "/home/me/ya29.abcdefgh/bin",
        "Bash(a,ya29.abcdefgh)",
        "x.ya29.abcdefgh",
        "mcp__github__x.ya29.abcdefgh",
        // A flag whose name holds dots: only the segments, unsplit, keep it with its value.
        "Bash(--app.db.password s3cretvalue)",
        // DECISIONS 106: each `_`-joined tail is judged on its own.
        "github_ghp_abcdef123",
        "github_x_sk-abcdef123",
        "github_ya29.abcdefgh",
        // `$`, `{`, `}`, `[` and `]` separate parts, and a `:-` default loses its `-`.
        "${X:-ghp_abcdef123}",
        "${X:-sk-abcdef123}",
        "{ghp_abcdef123}",
        "[ghp_abcdef123]",
        "a[0]ghp_abcdef123",
        "$ghp_abcdef123",
        "/opt/{ghp_abcdef123}/s",
        "{x.ya29.abcdefgh}",
        "${X:-x_ghp_abcdef123}",
        // DECISIONS 107: a known prefix anywhere it starts a word, whatever comes before.
        "x-ghp_abcdef123",
        "x*ghp_abcdef123",
        "x|ghp_abcdef123",
        "x;ghp_abcdef123",
        "x@ghp_abcdef123",
        "x+ghp_abcdef123",
        "x#ghp_abcdef123",
        "github_*ghp_abcdef123",
        "!sk-abcdef123",
        "x&ya29.abcdefgh",
        "x~AKIAABCDEFGHIJKLMNOP",
    ];
    let shown = [
        "Bash(npm run test *)",
        "Read(./.env)",
        "Read(./src/**)",
        "mcp__jira__search",
        "acceptEdits",
        "/usr/local/bin/node",
        "/opt/homebrew/bin/npx",
        "/home/me/.npm-global/bin/server",
        "Edit(/src/auth/token.ts)",
        "Read(./secrets/password.txt)",
        "Bash(gh pr view:*)",
        "WebFetch(domain:github.com)",
        "Bash(git push --force:*)",
        "Bash(curl https://api.github.com)",
        "Bash(npm run build, npm test)",
        "foo.bar",
        "LOG.LEVEL",
        "X.Team",
        "github.com",
        // DECISIONS 106: ordinary snake_case, braces, brackets and defaults stay shown.
        "get_pull_request",
        "merge_pull_request",
        "github_get_pull_request",
        "external_directory",
        "GITHUB_PERSONAL_ACCESS_TOKEN",
        "${GITHUB_TOKEN}",
        "Bearer ${DOCS_TOKEN}",
        "${API_URL:-https://api.example.com}",
        "{env:GITHUB_TOKEN}",
        "{file:./token}",
        "tools.github.args[0]",
        "--token ${API_TOKEN}",
        // DECISIONS 107: a prefix inside a word, or with nothing after it, isn't a token.
        "mask-ghp",
        "task-sk-",
        "desk-top",
        "github_get_pull_request",
        "flashk-abc",
        "chunk_size",
        "sk_test_123",
    ];
    assert_eq!(
        failing(&hidden, |t| !looks_secret(t)),
        Vec::<usize>::new(),
        "shown"
    );
    assert_eq!(
        failing(&shown, |t| looks_secret(t)),
        Vec::<usize>::new(),
        "hidden"
    );
}

#[test]
fn finds_credentials_in_urls() {
    assert!(
        url_has_credential("https://user:pw@mcp.example.com/mcp"),
        "user and password"
    );
    assert!(
        url_has_credential("https://tok@mcp.example.com"),
        "a user only"
    );
    assert!(
        url_has_credential("https://mcp.example.com/mcp?api_key=abc&x=1"),
        "api_key"
    );
    assert!(
        url_has_credential("https://mcp.example.com/?TOKEN=abc#top"),
        "TOKEN"
    );
    assert!(
        url_has_credential("https://user:${DOCS_PASSWORD}@mcp.example.com"),
        "a literal user next to a variable"
    );
    assert!(
        url_has_credential("https://${DOCS_USER}:pw@mcp.example.com"),
        "a literal password next to a variable"
    );
    assert!(!url_has_credential("https://mcp.example.com/mcp?page=2"));
    assert!(!url_has_credential(
        "https://mcp.example.com/mcp?token=${DOCS_TOKEN}"
    ));
    assert!(!url_has_credential("https://${DOCS_USER}@mcp.example.com"));
    assert!(!url_has_credential(
        "https://${DOCS_USER}:${DOCS_PASSWORD}@mcp.example.com"
    ));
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
fn proposes_only_valid_variable_names() {
    let env = |tool: &str, key: &str| SecretSlot::Env {
        tool: tool.into(),
        key: key.into(),
    };
    assert_eq!(
        variable_candidates("support", &env("github", "2FA_TOKEN")),
        ["_2FA_TOKEN", "GITHUB_2FA_TOKEN", "SUPPORT_GITHUB_2FA_TOKEN"],
        "a leading digit gets a _ in front"
    );
    assert_eq!(
        variable_candidates("support", &env("github", "")),
        ["GITHUB_", "SUPPORT_GITHUB_"],
        "never an empty name"
    );
    assert_eq!(
        variable_candidates(
            "support",
            &SecretSlot::Bearer {
                tool: "1password".into()
            }
        ),
        ["_1PASSWORD_TOKEN", "SUPPORT_1PASSWORD_TOKEN"]
    );
    for slot in [
        env("github", "2FA_TOKEN"),
        env("github", ""),
        env("", ""),
        env("-", "é"),
        SecretSlot::Header {
            tool: "9".into(),
            header: "".into(),
        },
    ] {
        for name in variable_candidates("support", &slot) {
            assert!(is_variable(&format!("${{{name}}}")), "{name:?}");
        }
    }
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
    let text = "SLACK_BOT_TOKEN=xoxb-mine\n# BEGIN escadre:channels.help\nSLACK_BOT_TOKEN=xoxb-help\nSLACK_ALLOWED_USERS=\n# END escadre:channels.help\n# BEGIN escadre:channels.ops\nSLACK_BOT_TOKEN=xoxb-ops\n# END escadre:channels.ops\nSLACK_APP_TOKEN=xapp-mine\n";
    let value = |block: &str, name: &str| {
        dotenv::value_in(text, block, name).map(|s| s.expose().to_string())
    };
    assert!(
        value("channels.help", "SLACK_BOT_TOKEN").as_deref() == Some("xoxb-help"),
        "SLACK_BOT_TOKEN in channels.help"
    );
    assert!(
        value("channels.ops", "SLACK_BOT_TOKEN").as_deref() == Some("xoxb-ops"),
        "SLACK_BOT_TOKEN in channels.ops"
    );
    assert!(
        value("channels.help", "SLACK_ALLOWED_USERS").is_none(),
        "empty"
    );
    assert!(
        value("channels.help", "SLACK_APP_TOKEN").is_none(),
        "SLACK_APP_TOKEN is set only after the blocks"
    );
    assert!(
        dotenv::value(text, "SLACK_APP_TOKEN").is_some(),
        "SLACK_APP_TOKEN is set outside the blocks"
    );
    assert!(
        dotenv::value(text, "SLACK_BOT_TOKEN").map(|s| s.expose().to_string())
            == Some("xoxb-mine".into()),
        "value still reads outside the blocks only"
    );
}
