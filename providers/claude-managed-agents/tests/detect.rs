//! `detect` and `ping` (M7 spec §5).

mod common;

use common::ctx;
use escadre_claude_managed_agents::ClaudeManagedAgents;
use escadre_claude_managed_agents::testing::FakeAccount;
use escadre_provider::http::Method;
use escadre_provider::testing::FakeProbe;
use escadre_provider::{DetectContext, Detection, Diagnostic, Error, Provider};

#[test]
fn counts_an_account_as_installed_when_its_key_is_set() {
    let account = FakeAccount::new();
    let probe = FakeProbe::new();
    let provider = ClaudeManagedAgents::default();
    // The core's context once the key is known, transport included; detecting drops it.
    let detection = provider.detect(&DetectContext::new(
        ctx(&account, "ANTHROPIC_API_KEY"),
        &probe,
    ));
    assert_eq!(
        detection,
        Detection {
            installed: true,
            version: None,
            diagnostics: vec![],
        }
    );
    let mut unset = ctx(&account, "ANTHROPIC_API_KEY");
    unset.env_present.clear();
    unset.http = None;
    assert_eq!(
        provider.detect(&DetectContext::new(unset, &probe)),
        Detection::default()
    );
    let mut nowhere = ctx(&account, "ANTHROPIC_API_KEY");
    nowhere.account = None;
    assert_eq!(
        provider.detect(&DetectContext::new(nowhere, &probe)),
        Detection::default()
    );
    assert!(probe.calls().is_empty() && account.requests().is_empty());
}

#[test]
fn leaves_the_base_url_warning_to_the_core() {
    let account = FakeAccount::new();
    let probe = FakeProbe::new();
    let mut host = ctx(&account, "ANTHROPIC_API_KEY");
    host.account.as_mut().unwrap().base_url = "http://127.0.0.1:4010".into();
    assert_eq!(
        ClaudeManagedAgents::default().detect(&DetectContext::new(host, &probe)),
        Detection {
            installed: true,
            version: None,
            diagnostics: vec![],
        },
        "only the core knows the API's base URL and the variable that overrides it"
    );
}

#[test]
fn pings_with_one_read_that_never_reaches_a_model() {
    let account = FakeAccount::new();
    let provider = ClaudeManagedAgents::default();
    assert_eq!(provider.ping(&ctx(&account, "ANTHROPIC_API_KEY")), Ok(()));
    assert_eq!(account.calls(), ["GET /v1/agents?limit=1"]);
    assert_eq!(
        account.requests()[0].headers,
        [
            ("anthropic-version".to_string(), "2026-10-21".to_string()),
            ("accept".to_string(), "application/json".to_string()),
            (
                "anthropic-beta".to_string(),
                "managed-agents-2026-04-01".to_string()
            ),
        ]
    );
    account.fail(Method::Get, "/v1/agents", 401, "invalid x-api-key");
    assert_eq!(
        provider.ping(&ctx(&account, "PROD_ANTHROPIC_API_KEY")),
        Err(Error::from(
            Diagnostic::error(
                "claude-managed-agents/unauthorized",
                "the Claude API rejected the key in PROD_ANTHROPIC_API_KEY"
            )
            .with_fix("check its value in your environment or .env")
        ))
    );
    assert_eq!(
        account.calls(),
        ["GET /v1/agents?limit=1"; 2],
        "each ping sends its one GET"
    );
}
