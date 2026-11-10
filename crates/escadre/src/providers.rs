use std::sync::Arc;

use escadre_claude_code::ClaudeCode;
use escadre_core::ProviderResolver;
use escadre_provider::{Provider, Result};

/// The providers this binary ships. Task 10 adds community providers from `PATH`.
pub struct Providers {
    builtins: Vec<Arc<dyn Provider>>,
}

impl Providers {
    pub fn new() -> Self {
        Providers {
            builtins: vec![Arc::new(ClaudeCode)],
        }
    }
}

impl ProviderResolver for Providers {
    fn builtins(&self) -> Vec<String> {
        self.builtins.iter().map(|p| p.name().to_string()).collect()
    }

    fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
        Ok(self.builtins.iter().find(|p| p.name() == name).cloned())
    }
}
