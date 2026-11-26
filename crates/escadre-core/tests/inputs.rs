//! Digests of each agent's config inputs (M9 spec §7.8): one `sha256-<hex>` per key of
//! `INPUT_KEYS`, of the compact JSON of what the config says, never of a value, a home or an
//! absolute path; recorded by `apply` with the agent in phase 1 and, for agents the plan leaves
//! unchanged, in one bookkeeping save after phase 4, only when the file uses team features (§3.3).

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use common::{
    CLOUD, FakeProvider, FakeResolver, MemoryFs, MemoryHosts, cloud, config_path, ctx_for, fake,
    listener, resolver, state_for, write_config,
};
use escadre_core::{
    AgentAction, INPUT_KEYS, LoadedConfig, PlanInputs, PlanOutput, ResolvedAgent, ResourceState,
    State, apply_plan, compute_plan_with, hash_content, inputs, load_config, read_state,
    resolve_config, write_state,
};
use escadre_provider::{HostInfo, Secret};
use indexmap::IndexMap;
use tempfile::TempDir;

/// Every input key set for `reviewer`, on one host; `builder` on two hosts and `helper` on this
/// machine, with none of the others; `researcher` and `analyst` in two accounts of the API
/// provider `cloud`.
const CONFIG: &str = r#"version: 1
targets:
  ops:
    hosts: [deploy@ops-1.internal:2222]
  fleet:
    hosts: [builder@ci-1.internal, ci-2.internal:2200]
  team:
    api_key: ${TEAM_API_KEY}
tools:
  github:
    command: npx
    args: [-y, "@modelcontextprotocol/server-github"]
    env:
      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}
  docs:
    url: https://mcp.example.com/mcp
    headers:
      Authorization: Bearer ${DOCS_TOKEN}
channels:
  support:
    type: slack
    token: ${SLACK_BOT_TOKEN}
    app_token: ${SLACK_APP_TOKEN}
    channel: C0123456789
  alerts:
    type: telegram
    token: ${ALERTS_BOT_TOKEN}
    users: [123456789]
agents:
  reviewer:
    provider: fake
    owner: "@alice"
    on: ops
    workspace: ~/agents/reviewer
    model: anthropic/claude-opus-4-6
    role: ./roles/reviewer.md
    skills: [./skills/code-review]
    tools: [github, docs]
    listens: [support, alerts]
    budget: 50usd/month
  builder:
    provider: fake
    on: fleet
    workspace: ~/agents/builder
    role: ./roles/helper.md
  helper:
    provider: fake
    role: ./roles/helper.md
  researcher:
    provider: cloud
    role: ./roles/helper.md
  analyst:
    provider: cloud
    on: team
    role: ./roles/helper.md
"#;

/// `CONFIG` written another way: sections, agents, tools and channels in another order, keys
/// reordered inside every entry, flow lists as block lists and back, values quoted or not,
/// a Telegram ID as a string, and paths without `./`.
const LAYOUT: &str = r#"agents:
  analyst: {role: roles/helper.md, on: team, provider: cloud}
  researcher: {role: "roles/helper.md", provider: "cloud"}
  helper:
    role: 'roles/helper.md'
    provider: fake
  builder: {workspace: "~/agents/builder", role: ./roles/helper.md, on: fleet, provider: fake}
  reviewer:
    budget: "50usd/month"
    listens:
      - support
      - alerts
    tools:
      - github
      - docs
    skills:
      - skills/code-review
    role: roles/reviewer.md
    model: "anthropic/claude-opus-4-6"
    workspace: "~/agents/reviewer"
    on: ops
    owner: '@alice'
    provider: fake
channels:
  alerts: {users: ["123456789"], token: "${ALERTS_BOT_TOKEN}", type: telegram}
  support:
    channel: "C0123456789"
    app_token: ${SLACK_APP_TOKEN}
    token: "${SLACK_BOT_TOKEN}"
    type: slack
tools:
  docs:
    headers: {Authorization: "Bearer ${DOCS_TOKEN}"}
    url: "https://mcp.example.com/mcp"
  github:
    env: {GITHUB_PERSONAL_ACCESS_TOKEN: "${GITHUB_TOKEN}"}
    args:
      - "-y"
      - '@modelcontextprotocol/server-github'
    command: npx
targets:
  team: {api_key: "${TEAM_API_KEY}"}
  fleet:
    hosts:
      - "builder@ci-1.internal"
      - ci-2.internal:2200
  ops: {hosts: ["deploy@ops-1.internal:2222"]}
version: 1
"#;

const REVIEWER_ROLE: &str = "---\nname: reviewer\n---\nReview pull requests.\n";
const SKILL_MD: &str =
    "---\nname: code-review\ndescription: Review a diff.\n---\n\nList each bug.\n";

fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("roles/reviewer.md", REVIEWER_ROLE),
        ("roles/helper.md", "Help out.\n"),
        ("skills/code-review/SKILL.md", SKILL_MD),
        ("skills/code-review/scripts/check.sh", "#!/bin/sh\nexit 0\n"),
    ]
}

/// What each key hashes for `reviewer`: the compact JSON, then its digest.
const REVIEWER: [(&str, &str, &str); 8] = [
    (
        "model",
        r#""anthropic/claude-opus-4-6""#,
        "sha256-1957dd4c9004176c9dd033bdf8056a2dfc5392d75e75ab46868fe00c535e074a",
    ),
    (
        "workspace",
        r#""~/agents/reviewer""#,
        "sha256-5e5839a15e538b3dd3ef13aeada3d7e33d88565f511377b89dd3cfa162f14d92",
    ),
    (
        "role",
        r#""Review pull requests.\n""#,
        "sha256-3fa7301fdca8ebab479707990c59c554f17f83426b4c68ed1e575607e47f3d78",
    ),
    (
        "skills",
        r##"[{"name":"code-review","files":[{"path":"SKILL.md","content":"---\nname: code-review\ndescription: Review a diff.\n---\n\nList each bug.\n"},{"path":"scripts/check.sh","content":"#!/bin/sh\nexit 0\n"}]}]"##,
        "sha256-2773b7d3455247d71d33f6f3463e94250ef3f908a6f2d44cc9d3d1de327e0c84",
    ),
    (
        "tools",
        r#"[{"transport":"stdio","name":"github","command":"npx","args":["-y","@modelcontextprotocol/server-github"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_TOKEN}"}},{"transport":"http","name":"docs","url":"https://mcp.example.com/mcp","headers":{"Authorization":"Bearer ${DOCS_TOKEN}"}}]"#,
        "sha256-bcc163956bbd36945ede80621682a1e6a471910f364d36ee6dbb6e99c27b9040",
    ),
    (
        "channels",
        r#"[{"type":"slack","name":"support","token":"SLACK_BOT_TOKEN","appToken":"SLACK_APP_TOKEN","channel":"C0123456789"},{"type":"telegram","name":"alerts","token":"ALERTS_BOT_TOKEN","users":["123456789"]}]"#,
        "sha256-272e171509f96299c96d05fcdc4cd28a87481b02c8b6c2bad23c001bfb8424b4",
    ),
    (
        "budget",
        r#""50usd/month""#,
        "sha256-1888cbc41ccbe926bc7c6a160b34a4f7e8829411c85835a12827392a5eb72810",
    ),
    (
        "hosts",
        r#"["deploy@ops-1.internal:2222"]"#,
        "sha256-d311930a97eebf900e359ea153f31a2a5476db19624a90207da3f3e7c2e78ade",
    ),
];

const NULL: &str = "sha256-74234e98afe7498fb5daf1f36ac2d78acc339464f950703b8c019892f982b90b";
const EMPTY: &str = "sha256-4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";
const HELPER_ROLE: &str = "sha256-b4fe5c17d23b22c79d084f23359e489b17e72cb4e1642818b873af0baa34fe8b";
/// `["builder@ci-1.internal","ci-2.internal:2200"]`
const FLEET: &str = "sha256-90c73104e5dce3eddebf945e13d75658a351409c2fcbc4ae557d46e1b6879ab7";
/// `"~/agents/builder"`
const BUILDER_WORKSPACE: &str =
    "sha256-7779af7893e5406c41b848035639b282e6f2e13d230d443226d83d33212ee318";
const LOCAL: &str = "sha256-410f56ffc397313bc96deb8d6ac150e99a6d2bfadcc832a6c2b1d4fbd4f96545";
const CLOUD_KEY: &str = "sha256-b68383eae3821562b17a038eec89ae7a36ad13e707503e99acba79e09ace320e";
const TEAM_KEY: &str = "sha256-944fd45565fd1b3ab6fdcaf573e59cace37628d137252ae029c7b1c806fdb0d6";

/// A value no digest may depend on.
const CANARY: &str = "canary-7f3e9b2d41";

fn providers() -> FakeResolver {
    resolver([listener().arc(), cloud().arc()]).with_api(CLOUD)
}

/// `yaml` and `files` in a new temp dir, loaded without diagnostics.
fn load(yaml: &str, files: &[(&str, &str)]) -> (TempDir, LoadedConfig) {
    let dir = write_config(yaml, files);
    let loaded = load_config(&config_path(&dir), "escadre.yaml");
    assert_eq!(loaded.diagnostics, vec![]);
    (dir, loaded.config.unwrap())
}

/// `config` resolved for a machine whose home is `home` and whose environment is `env`.
fn resolve(
    config: &LoadedConfig,
    providers: &FakeResolver,
    home: &str,
    env: &[(&str, &str)],
) -> Vec<ResolvedAgent> {
    let host = HostInfo {
        home: home.into(),
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    };
    let resolution = resolve_config(config, providers, &host);
    assert_eq!(resolution.all_diagnostics(), vec![]);
    resolution.agents
}

/// The inputs of every agent of `config` resolved for a machine whose home is `home`, by agent.
fn digests_of(config: &LoadedConfig, home: &str) -> IndexMap<String, IndexMap<String, String>> {
    let providers = providers();
    resolve(config, &providers, home, &[])
        .iter()
        .map(|a| (a.spec.name.clone(), inputs(a, config, &providers)))
        .collect()
}

/// `digests_of` `yaml` with `files`, in a new directory.
fn digests(yaml: &str, files: &[(&str, &str)]) -> IndexMap<String, IndexMap<String, String>> {
    let (_dir, config) = load(yaml, files);
    digests_of(&config, "/home/test")
}

fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// An agent with no model, workspace, skill, tool, channel or budget, placed at `hosts`.
fn bare(role: &str, hosts: &str) -> IndexMap<String, String> {
    map(&[
        ("model", NULL),
        ("workspace", NULL),
        ("role", role),
        ("skills", EMPTY),
        ("tools", EMPTY),
        ("channels", EMPTY),
        ("budget", NULL),
        ("hosts", hosts),
    ])
}

#[test]
fn pins_each_input_digest_for_a_fixture_config() {
    assert_eq!(
        INPUT_KEYS,
        &[
            "model",
            "workspace",
            "role",
            "skills",
            "tools",
            "channels",
            "budget",
            "hosts"
        ]
    );
    let reviewer: IndexMap<String, String> = REVIEWER
        .iter()
        .map(|(key, json, digest)| {
            assert_eq!(hash_content(json), *digest, "{key} hashes {json}");
            (key.to_string(), digest.to_string())
        })
        .collect();
    let mut builder = bare(HELPER_ROLE, FLEET);
    builder.insert("workspace".into(), BUILDER_WORKSPACE.into());
    let expected: IndexMap<String, IndexMap<String, String>> = [
        ("reviewer", reviewer),
        ("builder", builder),
        ("helper", bare(HELPER_ROLE, LOCAL)),
        ("researcher", bare(HELPER_ROLE, CLOUD_KEY)),
        ("analyst", bare(HELPER_ROLE, TEAM_KEY)),
    ]
    .into_iter()
    .map(|(name, inputs)| (name.to_string(), inputs))
    .collect();

    // Two checkouts in two directories, each resolved for two homes: the same digests.
    for _ in 0..2 {
        let (_dir, config) = load(CONFIG, &files());
        for home in ["/home/alice", "/Users/bob"] {
            let found = digests_of(&config, home);
            assert_eq!(found, expected);
            let keys: Vec<&str> = found["reviewer"].keys().map(String::as_str).collect();
            assert_eq!(keys, INPUT_KEYS);
        }
    }
}

/// `files()` with `from` replaced by `to` in the file at `path` (`escadre.yaml` is the config).
fn edited(path: &str, from: &str, to: &str) -> (String, Vec<(String, String)>) {
    let edit = |p: &str, text: &str| {
        assert!(p != path || text.contains(from), "{from} isn't in {path}");
        match p == path {
            true => text.replace(from, to),
            false => text.to_string(),
        }
    };
    let yaml = edit("escadre.yaml", CONFIG);
    let files = files()
        .into_iter()
        .map(|(p, text)| (p.to_string(), edit(p, text)))
        .collect();
    (yaml, files)
}

#[test]
fn changes_only_the_digest_of_the_key_that_changed() {
    let before = digests(CONFIG, &files())["reviewer"].clone();
    let cases = [
        (
            "escadre.yaml",
            "model: anthropic/claude-opus-4-6",
            "model: anthropic/claude-sonnet-4-5",
            Some("model"),
        ),
        (
            "escadre.yaml",
            "workspace: ~/agents/reviewer",
            "workspace: ~/agents/review",
            Some("workspace"),
        ),
        (
            "roles/reviewer.md",
            "Review pull requests.",
            "Review pull requests carefully.",
            Some("role"),
        ),
        (
            "skills/code-review/scripts/check.sh",
            "exit 0",
            "exit 1",
            Some("skills"),
        ),
        (
            "escadre.yaml",
            "Bearer ${DOCS_TOKEN}",
            "Token ${DOCS_TOKEN}",
            Some("tools"),
        ),
        (
            "escadre.yaml",
            "users: [123456789]",
            "users: [987654321]",
            Some("channels"),
        ),
        (
            "escadre.yaml",
            "budget: 50usd/month",
            "budget: 80usd/month",
            Some("budget"),
        ),
        (
            "escadre.yaml",
            "deploy@ops-1.internal:2222]",
            "deploy@ops-1.internal:2200]",
            Some("hosts"),
        ),
        // The role's front matter is stripped, and owner and rights are compared as recorded.
        (
            "roles/reviewer.md",
            "name: reviewer",
            "name: careful-reviewer",
            None,
        ),
        ("escadre.yaml", "owner: \"@alice\"", "owner: \"@bob\"", None),
        (
            "escadre.yaml",
            "    budget: 50usd/month\n",
            "    budget: 50usd/month\n    rights:\n      deny: [shell]\n",
            None,
        ),
    ];
    for (path, from, to, key) in cases {
        let (yaml, files) = edited(path, from, to);
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        let after = digests(&yaml, &files)["reviewer"].clone();
        let changed: Vec<&str> = INPUT_KEYS
            .iter()
            .copied()
            .filter(|k| before[*k] != after[*k])
            .collect();
        assert_eq!(changed, key.into_iter().collect::<Vec<_>>(), "{to}");
    }
}

#[test]
fn gives_the_same_digests_for_a_config_written_in_two_layouts() {
    let block = digests(CONFIG, &files());
    let other = digests(LAYOUT, &files());
    for (name, inputs) in &block {
        assert_eq!(&other[name], inputs, "{name}");
    }
    assert_eq!(other.len(), block.len());
}

#[test]
fn never_hashes_a_value_or_lets_one_into_a_spec_it_hashes() {
    let (_dir, config) = load(CONFIG, &files());
    let providers = providers();
    let vars = [
        "GITHUB_TOKEN",
        "DOCS_TOKEN",
        "SLACK_BOT_TOKEN",
        "SLACK_APP_TOKEN",
        "ALERTS_BOT_TOKEN",
    ];
    let env: Vec<(&str, &str)> = vars.iter().map(|v| (*v, CANARY)).collect();
    let agents = resolve(&config, &providers, "/home/test", &env);
    let reviewer = agents.iter().find(|a| a.spec.name == "reviewer").unwrap();
    // What `inputs` reads holds placeholders and `${NAME}` text only.
    assert!(!format!("{:?}", reviewer.spec).contains(CANARY));
    let placeholders: BTreeMap<String, Secret> =
        ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN", "ALERTS_BOT_TOKEN"]
            .iter()
            .map(|n| (n.to_string(), Secret::placeholder(n)))
            .collect();
    assert_eq!(reviewer.spec.vars, placeholders);

    // A plan with every value set records the same digests as without any.
    let hosts = MemoryHosts::new(&[
        "deploy@ops-1.internal:2222",
        "builder@ci-1.internal",
        "ci-2.internal:2200",
    ]);
    let with_values = PlanInputs {
        values: vars
            .iter()
            .map(|v| (v.to_string(), CANARY.into()))
            .collect(),
        refuse_handovers: false,
        for_apply: false,
        config: Some(&config),
        ..PlanInputs::default()
    };
    let out = compute_plan_with(&agents, &State::empty(), &providers, &hosts, &with_values);
    assert_eq!(out.diagnostics, vec![]);
    let change = out
        .plan
        .changes
        .iter()
        .find(|c| c.agent == "reviewer")
        .unwrap();
    assert_eq!(change.next_inputs, inputs(reviewer, &config, &providers));
    assert_eq!(change.next_inputs["tools"], REVIEWER[4].2);
    assert!(!format!("{:?}", change.next_inputs).contains(CANARY));
}

/// `reviewer`, `@alice`'s private agent on `fake`, listening to her direct messages.
const PRIVATE: &str = r#"people:
  "@alice":
    slack: U024BE7LH
channels:
  alice-dm:
    type: slack
    token: ${ALICE_BOT_TOKEN}
    app_token: ${ALICE_APP_TOKEN}
    users: [U024BE7LH]
    dm_only: true
agents:
  reviewer:
    provider: fake
    owner: "@alice"
    audience: private
    role: ./roles/reviewer.md
    listens: [alice-dm]
"#;

/// `PRIVATE` without owner, audience or people: no team feature left.
const SHARED: &str = r#"channels:
  alice-dm:
    type: slack
    token: ${ALICE_BOT_TOKEN}
    app_token: ${ALICE_APP_TOKEN}
    users: [U024BE7LH]
    dm_only: true
agents:
  reviewer:
    provider: fake
    role: ./roles/reviewer.md
    listens: [alice-dm]
"#;

/// `yaml` planned against `state` on this machine (`fs`), with both Slack tokens set.
fn plan_on(yaml: &str, state: &State, fs: &MemoryFs) -> (TempDir, LoadedConfig, PlanOutput) {
    let (dir, config) = load(yaml, &[("roles/reviewer.md", REVIEWER_ROLE)]);
    let providers = resolver([listener().arc()]);
    let agents = resolve(&config, &providers, "/home/test", &[]);
    let values: BTreeMap<String, String> =
        [("ALICE_BOT_TOKEN", "xoxb-1"), ("ALICE_APP_TOKEN", "xapp-1")]
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect();
    let plan_inputs = PlanInputs {
        values,
        refuse_handovers: false,
        for_apply: true,
        config: Some(&config),
        ..PlanInputs::default()
    };
    let out = compute_plan_with(&agents, state, &providers, &ctx_for(fs), &plan_inputs);
    assert_eq!(out.diagnostics, vec![]);
    (dir, config, out)
}

fn saved(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(".escadre/state.json")).unwrap()
}

/// The `reviewer` record `PRIVATE` or `SHARED` applies, `extra` lines after its `listens`.
fn record(owner: &str, extra: &str) -> String {
    let placeholder = |n: &str| Secret::placeholder(n).expose().to_string();
    let channel = format!(
        "ALICE_BOT_TOKEN={}\nALICE_APP_TOKEN={}\n",
        placeholder("ALICE_BOT_TOKEN"),
        placeholder("ALICE_APP_TOKEN")
    );
    format!(
        r#"{{
  "version": 1,
  "agents": {{
    "reviewer": {{
      "provider": "fake",
{owner}      "rights": {{
        "allow": [],
        "ask": [],
        "deny": []
      }},
      "listens": [
        "alice-dm"
      ],
{extra}      "resources": {{
        "mem:/reviewer/role": {{
          "label": "role",
          "hash": "{role}"
        }},
        "mem:/reviewer/channels/alice-dm": {{
          "label": "channels/alice-dm",
          "channel": "alice-dm",
          "bot": "ALICE_BOT_TOKEN",
          "vars": [
            "ALICE_BOT_TOKEN",
            "ALICE_APP_TOKEN"
          ],
          "hash": "{channel}"
        }}
      }}
    }}
  }}
}}
"#,
        role = hash_content("Review pull requests.\n"),
        channel = hash_content(&channel),
    )
}

#[test]
fn records_inputs_with_the_agent_in_phase_one_after_listens() {
    let fs = MemoryFs::new();
    let (dir, _config, out) = plan_on(PRIVATE, &State::empty(), &fs);
    assert_eq!(out.plan.changes.len(), 1);
    assert_eq!(out.plan.changes[0].action, AgentAction::Create);
    assert!(out.plan.refresh.is_empty());
    let providers = resolver([listener().arc()]);
    apply_plan(
        &out.plan,
        &State::empty(),
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();
    // `channels` hashes `[{"type":"slack","name":"alice-dm","token":"ALICE_BOT_TOKEN",
    // "appToken":"ALICE_APP_TOKEN","users":["U024BE7LH"],"dmOnly":true}]`, on one line.
    let inputs = r#"      "inputs": {
        "model": "sha256-74234e98afe7498fb5daf1f36ac2d78acc339464f950703b8c019892f982b90b",
        "workspace": "sha256-74234e98afe7498fb5daf1f36ac2d78acc339464f950703b8c019892f982b90b",
        "role": "sha256-3fa7301fdca8ebab479707990c59c554f17f83426b4c68ed1e575607e47f3d78",
        "skills": "sha256-4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945",
        "tools": "sha256-4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945",
        "channels": "sha256-15b6eb81d7d71fdfa914ce22d79e636f483d3af9cd4c2aee1329fe20c60a4351",
        "budget": "sha256-74234e98afe7498fb5daf1f36ac2d78acc339464f950703b8c019892f982b90b",
        "hosts": "sha256-410f56ffc397313bc96deb8d6ac150e99a6d2bfadcc832a6c2b1d4fbd4f96545"
      },
"#;
    let owner = "      \"owner\": \"@alice\",\n      \"audience\": \"private\",\n";
    assert_eq!(saved(dir.path()), record(owner, inputs));
}

#[test]
fn records_no_inputs_without_team_features() {
    let fs = MemoryFs::new();
    let (dir, _config, out) = plan_on(SHARED, &State::empty(), &fs);
    assert_eq!(out.plan.changes.len(), 1);
    assert!(out.plan.changes[0].next_inputs.is_empty());
    let providers = resolver([listener().arc()]);
    let state = apply_plan(
        &out.plan,
        &State::empty(),
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();
    // M8's bytes.
    assert_eq!(saved(dir.path()), record("", ""));

    // Its record has no inputs, and nothing asks for them.
    let (_dir, _config, again) = plan_on(SHARED, &state, &fs);
    assert_eq!(again.plan.changes, vec![]);
    assert!(again.plan.refresh.is_empty());

    // A record from when the file had team features keeps what it holds.
    let mut state = state;
    state.agents["reviewer"].inputs = [("model".to_string(), EMPTY.to_string())].into();
    let (_dir, _config, again) = plan_on(SHARED, &state, &fs);
    assert_eq!(again.plan.changes, vec![]);
    assert!(again.plan.refresh.is_empty());
}

/// `reviewer`, `triager` and `helper` on `fake`, each with an owner.
const OWNED: &str = r#"agents:
  reviewer:
    provider: fake
    owner: "@alice"
    role: ./roles/reviewer.md
  triager:
    provider: fake
    owner: bob@acme.com
    role: ./roles/triager.md
  helper:
    provider: fake
    owner: "@acme/platform"
    role: ./roles/helper.md
"#;

fn owned_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("roles/reviewer.md", "Review pull requests.\n"),
        ("roles/triager.md", "Triage issues.\n"),
        ("roles/helper.md", "Help out.\n"),
    ]
}

/// `OWNED` with `provider`, applied by hand into `fs`, and its config.
struct Fleet {
    dir: TempDir,
    config: LoadedConfig,
    providers: FakeResolver,
    agents: Vec<ResolvedAgent>,
    /// Each record with its owner and its inputs as `inputs` computes them now.
    state: State,
}

fn fleet(provider: FakeProvider, fs: &MemoryFs) -> Fleet {
    let (dir, config) = load(OWNED, &owned_files());
    let providers = resolver([provider.arc()]);
    let agents = resolve(&config, &providers, "/home/test", &[]);
    let mut state = state_for(&agents, fs);
    for agent in &agents {
        let record = state.agents.get_mut(&agent.spec.name).unwrap();
        record.owner = agent.owner.clone();
        record.inputs = inputs(agent, &config, &providers);
    }
    Fleet {
        dir,
        config,
        providers,
        agents,
        state,
    }
}

impl Fleet {
    fn plan(&self, state: &State, fs: &MemoryFs) -> PlanOutput {
        let plan_inputs = PlanInputs {
            config: Some(&self.config),
            ..PlanInputs::default()
        };
        let out = compute_plan_with(
            &self.agents,
            state,
            &self.providers,
            &ctx_for(fs),
            &plan_inputs,
        );
        assert_eq!(out.diagnostics, vec![]);
        out
    }

    fn current(&self, name: &str) -> IndexMap<String, String> {
        self.state.agents[name].inputs.clone()
    }
}

#[test]
fn refreshes_an_unchanged_agents_missing_or_stale_inputs_in_one_save() {
    let fs = MemoryFs::new();
    let f = fleet(fake(), &fs);
    let mut state = f.state.clone();
    state.agents["reviewer"].inputs.clear();
    state.agents["triager"]
        .inputs
        .insert("role".into(), hash_content("\"Triage bugs.\\n\""));
    let out = f.plan(&state, &fs);
    assert_eq!(out.plan.changes, vec![]);
    let expected: IndexMap<String, IndexMap<String, String>> = ["reviewer", "triager"]
        .iter()
        .map(|n| (n.to_string(), f.current(n)))
        .collect();
    assert_eq!(out.plan.refresh, expected);

    // One save, and nothing on the hosts.
    let probe = f.dir.path().join("probe");
    std::fs::create_dir_all(f.dir.path().join(".escadre")).unwrap();
    std::fs::write(&probe, "").unwrap();
    std::fs::hard_link(&probe, f.dir.path().join(".escadre/state.json.tmp")).unwrap();
    let files = fs.files();
    let next = apply_plan(
        &out.plan,
        &state,
        f.dir.path(),
        &f.providers,
        &ctx_for(&fs),
        &mut |_| panic!("no change runs"),
    )
    .unwrap();
    assert_eq!(fs.ops(), Vec::<String>::new());
    assert_eq!(fs.files(), files);
    let inode = |path: &Path| std::fs::metadata(path).unwrap().ino();
    assert_eq!(
        inode(&f.dir.path().join(".escadre/state.json")),
        inode(&probe),
        "saved more than once"
    );
    assert_eq!(next, f.state);
    assert_eq!(read_state(f.dir.path()).unwrap(), f.state);
}

#[test]
fn saves_nothing_when_no_record_needs_refreshing() {
    let fs = MemoryFs::new();
    let f = fleet(fake(), &fs);
    let out = f.plan(&f.state, &fs);
    assert_eq!(out.plan.changes, vec![]);
    assert!(out.plan.refresh.is_empty());
    let next = apply_plan(
        &out.plan,
        &f.state,
        f.dir.path(),
        &f.providers,
        &ctx_for(&fs),
        &mut |_| panic!("no change runs"),
    )
    .unwrap();
    assert_eq!(next, f.state);
    assert!(!f.dir.path().join(".escadre").exists());
}

#[test]
fn refreshes_after_the_last_phase_and_never_when_a_phase_fails() {
    for failing in [false, true] {
        let fs = MemoryFs::new();
        let provider = match failing {
            true => fake().failing_removes_for("legacy"),
            false => fake(),
        };
        let f = fleet(provider, &fs);
        let mut state = f.state.clone();
        state.agents["reviewer"].inputs.clear();
        // `legacy` left the config: phase 4 destroys it.
        fs.set("mem:/legacy/role", "Retired.\n");
        let mut legacy = state.agents["helper"].clone();
        legacy.resources = [(
            "mem:/legacy/role".to_string(),
            ResourceState {
                label: "role".into(),
                hash: hash_content("Retired.\n"),
                ..Default::default()
            },
        )]
        .into_iter()
        .collect();
        state.agents.insert("legacy".into(), legacy);
        write_state(f.dir.path(), &state).unwrap();
        let out = f.plan(&state, &fs);
        let actions: Vec<(&str, AgentAction)> = out
            .plan
            .changes
            .iter()
            .map(|c| (c.agent.as_str(), c.action))
            .collect();
        assert_eq!(actions, [("legacy", AgentAction::Destroy)]);
        assert_eq!(out.plan.refresh.keys().collect::<Vec<_>>(), ["reviewer"]);
        let result = apply_plan(
            &out.plan,
            &state,
            f.dir.path(),
            &f.providers,
            &ctx_for(&fs),
            &mut |_| {},
        );
        let on_disk = read_state(f.dir.path()).unwrap();
        match failing {
            false => {
                assert_eq!(result.unwrap(), f.state);
                assert_eq!(on_disk, f.state);
            }
            true => {
                assert!(result.is_err());
                assert_eq!(on_disk, state);
            }
        }
    }
}

#[test]
fn saves_a_stale_hash_with_the_inputs_in_the_same_save_when_nothing_changes() {
    let fs = MemoryFs::new();
    let f = fleet(fake(), &fs);
    let mut state = f.state.clone();
    state.agents["reviewer"].inputs.clear();
    // The file already holds what the config says, but its record says otherwise.
    let id = "mem:/reviewer/role";
    let hash = |state: &State| state.agents["reviewer"].resources[id].hash.clone();
    let recorded = hash(&f.state);
    state.agents["reviewer"].resources[id].hash = hash_content("Edited by hand.\n");
    let out = f.plan(&state, &fs);
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(out.plan.stale_hashes.len(), 1);
    assert_eq!(out.plan.refresh.keys().collect::<Vec<_>>(), ["reviewer"]);

    let probe = f.dir.path().join("probe");
    std::fs::create_dir_all(f.dir.path().join(".escadre")).unwrap();
    std::fs::write(&probe, "").unwrap();
    std::fs::hard_link(&probe, f.dir.path().join(".escadre/state.json.tmp")).unwrap();
    let next = apply_plan(
        &out.plan,
        &state,
        f.dir.path(),
        &f.providers,
        &ctx_for(&fs),
        &mut |_| panic!("no change runs"),
    )
    .unwrap();
    let inode = |path: &Path| std::fs::metadata(path).unwrap().ino();
    assert_eq!(
        inode(&f.dir.path().join(".escadre/state.json")),
        inode(&probe),
        "saved more than once"
    );
    assert_eq!(hash(&next), recorded);
    assert_eq!(next, f.state);
    assert_eq!(read_state(f.dir.path()).unwrap(), f.state);
}
