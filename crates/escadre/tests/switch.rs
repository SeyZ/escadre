//! Switching an agent between the two built-in providers through the core engine, on a recording
//! file system: every file of the new provider is written before any file of the old one goes.

use std::collections::BTreeMap;
use std::sync::Arc;

use escadre_claude_code::ClaudeCode;
use escadre_codex::Codex;
use escadre_core::{ProviderResolver, ResolvedAgent, State, apply_plan, compute_plan};
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, BuiltinRight, HostInfo, Provider, ProviderContext, Result, Right, Rights,
};
use tempfile::TempDir;

struct Builtins(Vec<Arc<dyn Provider>>);

impl ProviderResolver for Builtins {
    fn builtins(&self) -> Vec<String> {
        self.0.iter().map(|p| p.name().to_string()).collect()
    }
    fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
        Ok(self.0.iter().find(|p| p.name() == name).cloned())
    }
}

/// `reviewer` in `/home/test/ws` on `provider`, allowed to read and denied the shell.
fn reviewer(provider: &Arc<dyn Provider>) -> ResolvedAgent {
    let spec = AgentSpec {
        name: "reviewer".into(),
        provider: provider.name().into(),
        model: None,
        workspace: Some("/home/test/ws".into()),
        role: "Review pull requests.\n".into(),
        skills: vec![],
        tools: vec![],
        rights: Rights {
            allow: vec![Right::Builtin(BuiltinRight::FilesRead)],
            ask: vec![],
            deny: vec![Right::Builtin(BuiltinRight::Shell)],
        },
        budget: None,
        ..Default::default()
    };
    let host = HostInfo {
        home: "/home/test".into(),
        env: BTreeMap::new(),
    };
    ResolvedAgent {
        materialized: Vec::new(),
        resources: provider.render(&spec, &host).unwrap(),
        spec,
        provider: provider.clone(),
        target: None,
        owner: None,
        audience: Default::default(),
    }
}

#[test]
fn writes_every_new_file_before_removing_any_old_one_both_ways() {
    let fs = MemoryFs::new();
    fs.set("/home/test/ws/notes.md", "mine\n");
    fs.set("/home/test/.codex/config.toml", "model = \"o3\"\n");
    let dir = TempDir::new().unwrap();
    let claude: Arc<dyn Provider> = Arc::new(ClaudeCode);
    let codex: Arc<dyn Provider> = Arc::new(Codex);
    let providers = Builtins(vec![claude.clone(), codex.clone()]);
    let ctx = ProviderContext {
        env_present: Default::default(),
        fs: &fs,
        home: "/home/test".into(),
        env: BTreeMap::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    // Plans and applies `agent`, returning the new state and the operations it ran.
    let run = |agent: ResolvedAgent, state: &State| {
        let before = fs.ops().len();
        let out = compute_plan(&[agent], state, &providers, &ctx);
        assert_eq!(out.diagnostics, vec![]);
        let next = apply_plan(&out.plan, state, dir.path(), &providers, &ctx, &mut |_| {}).unwrap();
        (next, fs.ops()[before..].to_vec())
    };

    let (state, _) = run(reviewer(&claude), &State::empty());
    let (state, ops) = run(reviewer(&codex), &state);
    assert_eq!(
        ops,
        [
            "write /home/test/ws/AGENTS.md",
            "write /home/test/ws/.codex/config.toml",
            "write /home/test/.codex/config.toml",
            "remove /home/test/ws/CLAUDE.md",
            "remove /home/test/ws/.claude/settings.json",
        ]
    );
    assert_eq!(state.agents["reviewer"].provider, "codex");
    assert_eq!(state.agents["reviewer"].retiring, None);

    let (state, ops) = run(reviewer(&claude), &state);
    assert_eq!(
        ops,
        [
            "write /home/test/ws/CLAUDE.md",
            "write /home/test/ws/.claude/settings.json",
            "remove /home/test/ws/AGENTS.md",
            "remove /home/test/ws/.codex/config.toml",
            // Taking the trust block out of your config rewrites the rest of it.
            "write /home/test/.codex/config.toml",
        ]
    );
    assert_eq!(state.agents["reviewer"].provider, "claude-code");
    let files = fs.files();
    assert_eq!(
        files.keys().collect::<Vec<_>>(),
        [
            "/home/test/.codex/config.toml",
            "/home/test/ws/.claude/settings.json",
            "/home/test/ws/CLAUDE.md",
            "/home/test/ws/notes.md",
        ]
    );
    assert_eq!(files["/home/test/.codex/config.toml"], "model = \"o3\"\n");
}
