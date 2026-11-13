//! API services and accounts (M6 spec §3.1, §4.2): where a built-in API provider's key goes.
//! Only `crates/escadre` registers services, for built-in providers only, so no plugin can choose
//! the URL a key is sent to or which variable is sent.

/// How the key is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiAuth {
    /// `authorization: Bearer <key>`.
    Bearer,
}

/// One built-in provider's API: its default base URL, the variable that overrides it, its
/// default key variable and how the key is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApiService {
    /// `claude-managed-agents`.
    pub provider: &'static str,
    /// `https://api.anthropic.com`.
    pub base_url: &'static str,
    /// `ESCADRE_ANTHROPIC_BASE_URL`.
    pub base_url_env: &'static str,
    /// `ANTHROPIC_API_KEY`: the default account's key.
    pub key_env: &'static str,
    pub auth: ApiAuth,
}

/// The API services a command knows, in registration order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registry {
    services: Vec<ApiService>,
}

impl Registry {
    pub fn new() -> Registry {
        Registry::default()
    }

    /// Makes `service.provider` an API provider. A later registration for the same provider
    /// replaces the earlier one.
    pub fn register_api(&mut self, service: ApiService) {
        self.services.retain(|s| s.provider != service.provider);
        self.services.push(service);
    }

    /// The service of `provider`, when it's an API provider.
    pub fn service(&self, provider: &str) -> Option<ApiService> {
        self.services
            .iter()
            .find(|s| s.provider == provider)
            .copied()
    }

    pub fn services(&self) -> &[ApiService] {
        &self.services
    }
}
