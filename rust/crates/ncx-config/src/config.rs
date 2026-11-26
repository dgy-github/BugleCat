//! Config struct, defaults, and validation — Rust port of the `Config` dataclass
//! in `nanocodex/config.py`.

use std::collections::HashMap;
use std::path::PathBuf;

pub const DEFAULT_BASE_URL: &str = "https://api.deepseek.com/v1";
pub const DEFAULT_MODEL: &str = "deepseek-chat";
pub const DEFAULT_MODELS: &[&str] = &["deepseek-v4-pro", "deepseek-chat", "deepseek-reasoner"];
pub const VALID_PRICE_CURRENCIES: &[&str] = &["CNY", "USD"];

pub const VALID_SANDBOX_MODES: &[&str] = &["read-only", "workspace-write", "danger-full-access"];
pub const VALID_APPROVAL_POLICIES: &[&str] = &["untrusted", "on-failure", "on-request", "never"];
pub const VALID_HOOK_EVENTS: &[&str] = &["pre_tool", "post_tool", "user_prompt", "stop"];

/// Claude-Code-style permission modes (the GUI's single permission selector).
pub const VALID_PERMISSION_MODES: &[&str] = &["plan", "default", "accept-edits", "bypass"];

/// Valid modes for online compounding feedback (`[feedback] memory` / `routing`).
pub const VALID_FEEDBACK_MODES: &[&str] = &["off", "shadow", "on"];
pub const VALID_JEV_MODES: &[&str] = &["off", "shadow", "enforce"];
/// OS-level sandbox for shell commands: `"enforce"` runs them in a Windows
/// AppContainer that the OS holds to the sandbox policy.
pub const VALID_OS_SANDBOX_MODES: &[&str] = &["off", "enforce"];

/// Map a CC permission mode to the underlying knobs:
/// `(sandbox_mode, approval_policy, require_edit_approval, plan_mode)`.
/// Unknown modes fall back to the gentle `accept-edits` behavior.
pub fn permission_mode_to_knobs(mode: &str) -> (&'static str, &'static str, bool, bool) {
    match mode {
        "plan" => ("read-only", "never", false, true),
        "default" => ("workspace-write", "untrusted", true, false),
        "bypass" => ("danger-full-access", "never", false, false),
        _ => ("workspace-write", "untrusted", false, false), // accept-edits
    }
}

/// Derive a permission mode from the legacy `sandbox_mode` knob — migration for
/// configs written before `permission_mode` existed (keeps prior behavior).
pub fn derive_permission_mode(sandbox_mode: &str) -> &'static str {
    match sandbox_mode {
        "danger-full-access" => "bypass",
        "read-only" => "plan",
        _ => "accept-edits",
    }
}

/// An MCP server to connect on startup, loaded from `~/.nanocodex/mcp.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerConfig {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
}

/// Project-level deterministic hook. Hooks are configured from `[[hooks]]` in
/// `~/.nanocodex/config.toml` and executed around tool calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookConfig {
    pub event: String,
    /// Tool matcher: `*`, an exact tool name, or a `|`/`,` separated list.
    pub matcher: String,
    pub command: String,
    pub timeout_s: i64,
}

/// Resolved runtime configuration — mirrors the Python `Config` dataclass.
///
/// The API key is never logged or printed; use [`Config::redacted`] for
/// display-safe snapshots.
#[derive(Debug, Clone)]
pub struct Config {
    pub api_key: String,
    /// Saved direct DeepSeek credential for provider switching.
    pub deepseek_api_key: String,
    /// Saved Yunmo relay credential for provider switching.
    pub yunmo_api_key: String,
    pub base_url: String,
    /// Wire protocol for the active text provider: openai or anthropic.
    pub provider_protocol: String,
    /// Stable ID of the active custom provider route, or `legacy` for presets.
    pub active_provider_id: String,
    pub model: String,
    /// Optional cheaper/faster model for sub-agent workers (flash+pro tiering).
    /// Empty = sub-agents use `model`. Shares base_url/api_key with the main model.
    pub fast_model: String,
    pub sandbox_mode: String,
    pub approval_policy: String,
    /// CC-style permission mode (plan / default / accept-edits / bypass). The GUI's
    /// single selector; maps to sandbox_mode + approval_policy + edit/plan gating.
    pub permission_mode: String,
    pub reasoning_effort: String,
    /// Vision endpoint for image-bearing turns (empty = same vendor as main model).
    pub vl_base_url: String,
    pub vl_api_key: String,
    pub vl_model: String,
    /// Opt-in local plugin that routes attachments through the configured Alibaba vision model.
    pub alibaba_attachment_parser_enabled: bool,
    /// Alibaba Cloud Model Studio Token Plan credential (`sk-sp-*`).
    pub dashscope_token_plan_key: String,
    /// Alibaba Cloud Model Studio workspace credential (`sk-ws-*`) used by media skills.
    pub dashscope_workspace_key: String,
    /// Volcengine ARK key for Seedance video rendering (storyboard).
    pub ark_api_key: String,
    /// Web search backend: "duckduckgo" (default, keyless) or "tavily".
    pub search_provider: String,
    /// API key for the keyed search backend (Tavily). Empty = fall back to DDG.
    pub search_api_key: String,
    pub workspace: PathBuf,
    pub writable_roots: Vec<PathBuf>,
    pub network_access: bool,
    pub max_iterations: i64,
    pub max_tool_calls: i64,
    pub max_parallel_tool_calls: i64,
    pub orchestrator_workers: i64,
    pub orchestrator_high_workers: i64,
    pub orchestrator_verify_retries: i64,
    pub orchestrator_max_depth: i64,
    pub orchestrator_max_subtasks: i64,
    pub timeout_s: i64,
    /// SDK retry count for transient errors (408/409/429/5xx); default 3.
    pub max_retries: i64,
    pub context_token_budget: i64,
    pub context_window: i64,
    pub context_edit_enabled: bool,
    pub context_edit_max_chars: i64,
    pub context_edit_keep_recent_messages: i64,
    pub context_edit_max_tool_result_chars: i64,
    pub available_models: Vec<String>,
    /// Cost estimate rates: price per 1,000,000 tokens (input / output), in the
    /// user's currency. 0 = unknown (the GUI then shows only token counts).
    pub price_in: f64,
    pub price_out: f64,
    /// Currency used for local cost estimates. Kept in the provider's original
    /// currency so no unstable exchange-rate conversion is needed.
    pub price_currency: String,
    /// Online compounding feedback mode for project memory (`"off" | "shadow" | "on"`).
    pub feedback_memory: String,
    /// Online compounding feedback mode for orchestrator routing (`"off" | "shadow" | "on"`).
    pub feedback_routing: String,
    /// Pre-commit claim verification (Jev) mode (`"off" | "shadow" | "enforce"`).
    pub jev_mode: String,
    /// OS-level sandbox for shell commands (`"off" | "enforce"`, default off).
    pub os_sandbox: String,
    /// Active scoped agent selector (`ncx-scope/v1` id or `.toml` path; empty = unrestricted).
    pub scope: String,
    pub hooks: Vec<HookConfig>,
    /// MCP servers loaded from `~/.nanocodex/mcp.toml`.
    pub mcp_servers: Vec<McpServerConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            api_key: String::new(),
            deepseek_api_key: String::new(),
            yunmo_api_key: String::new(),
            base_url: DEFAULT_BASE_URL.to_string(),
            provider_protocol: "openai".to_string(),
            active_provider_id: "legacy".to_string(),
            model: DEFAULT_MODEL.to_string(),
            fast_model: String::new(),
            sandbox_mode: "workspace-write".to_string(),
            approval_policy: "on-request".to_string(),
            permission_mode: "accept-edits".to_string(),
            reasoning_effort: "auto".to_string(),
            vl_base_url: String::new(),
            vl_api_key: String::new(),
            vl_model: String::new(),
            alibaba_attachment_parser_enabled: false,
            dashscope_token_plan_key: String::new(),
            dashscope_workspace_key: String::new(),
            ark_api_key: String::new(),
            search_provider: "duckduckgo".to_string(),
            search_api_key: String::new(),
            workspace: std::env::current_dir().unwrap_or_default(),
            writable_roots: vec![],
            network_access: false,
            max_iterations: 150,
            max_tool_calls: 300,
            max_parallel_tool_calls: 8,
            orchestrator_workers: 2,
            orchestrator_high_workers: 3,
            orchestrator_verify_retries: 1,
            orchestrator_max_depth: 1,
            orchestrator_max_subtasks: 6,
            timeout_s: 120,
            max_retries: 3,
            context_token_budget: 512_000,
            context_window: 1_048_576,
            context_edit_enabled: true,
            context_edit_max_chars: 120_000,
            context_edit_keep_recent_messages: 30,
            context_edit_max_tool_result_chars: 4_000,
            available_models: DEFAULT_MODELS.iter().map(|s| s.to_string()).collect(),
            price_in: 0.0,
            price_out: 0.0,
            price_currency: "CNY".to_string(),
            feedback_memory: "shadow".to_string(),
            feedback_routing: "shadow".to_string(),
            jev_mode: "off".to_string(),
            os_sandbox: "off".to_string(),
            scope: String::new(),
            hooks: vec![],
            mcp_servers: vec![],
        }
    }
}

/// True when `base_url` points to a loopback/local HTTP(S) inference server
/// (`localhost`, `127.x.x.x`, `[::1]`, `0.0.0.0`), which commonly requires no API key.
pub fn is_local_base_url(base_url: &str) -> bool {
    let Ok(url) = url::Url::parse(base_url.trim()) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(url::Host::Domain(domain)) => {
            domain.eq_ignore_ascii_case("localhost")
                || domain.to_ascii_lowercase().ends_with(".localhost")
        }
        None => false,
    }
}

impl Config {
    /// Validate required/enum fields; returns `ConfigError` on first violation.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.api_key.trim().is_empty() && !is_local_base_url(&self.base_url) {
            return Err(ConfigError(
                "No API key found. Set DEEPSEEK_API_KEY or add api_key to \
                 ~/.nanocodex/config.toml."
                    .to_string(),
            ));
        }
        if !VALID_SANDBOX_MODES.contains(&self.sandbox_mode.as_str()) {
            return Err(ConfigError(format!(
                "Invalid sandbox_mode {:?}; expected one of {:?}.",
                self.sandbox_mode, VALID_SANDBOX_MODES
            )));
        }
        if !VALID_APPROVAL_POLICIES.contains(&self.approval_policy.as_str()) {
            return Err(ConfigError(format!(
                "Invalid approval_policy {:?}; expected one of {:?}.",
                self.approval_policy, VALID_APPROVAL_POLICIES
            )));
        }
        if !VALID_PERMISSION_MODES.contains(&self.permission_mode.as_str()) {
            return Err(ConfigError(format!(
                "Invalid permission_mode {:?}; expected one of {:?}.",
                self.permission_mode, VALID_PERMISSION_MODES
            )));
        }
        if !VALID_PRICE_CURRENCIES.contains(&self.price_currency.as_str()) {
            return Err(ConfigError(format!(
                "Invalid price_currency {:?}; expected one of {:?}.",
                self.price_currency, VALID_PRICE_CURRENCIES
            )));
        }
        if !VALID_FEEDBACK_MODES.contains(&self.feedback_memory.as_str()) {
            return Err(ConfigError(format!(
                "Invalid feedback_memory {:?}; expected one of {:?}.",
                self.feedback_memory, VALID_FEEDBACK_MODES
            )));
        }
        if !VALID_FEEDBACK_MODES.contains(&self.feedback_routing.as_str()) {
            return Err(ConfigError(format!(
                "Invalid feedback_routing {:?}; expected one of {:?}.",
                self.feedback_routing, VALID_FEEDBACK_MODES
            )));
        }
        if !VALID_JEV_MODES.contains(&self.jev_mode.as_str()) {
            return Err(ConfigError(format!(
                "Invalid jev_mode {:?}; expected one of {:?}.",
                self.jev_mode, VALID_JEV_MODES
            )));
        }
        if !VALID_OS_SANDBOX_MODES.contains(&self.os_sandbox.as_str()) {
            return Err(ConfigError(format!(
                "Invalid os_sandbox {:?}; expected one of {:?}.",
                self.os_sandbox, VALID_OS_SANDBOX_MODES
            )));
        }
        if !(1..=128).contains(&self.max_parallel_tool_calls) {
            return Err(ConfigError(format!(
                "Invalid max_parallel_tool_calls {}; expected an integer from 1 to 128.",
                self.max_parallel_tool_calls
            )));
        }
        validate_orchestrator_budget(self)?;
        for (idx, hook) in self.hooks.iter().enumerate() {
            if !VALID_HOOK_EVENTS.contains(&hook.event.as_str()) {
                return Err(ConfigError(format!(
                    "Invalid hooks[{idx}].event {:?}; expected one of {:?}.",
                    hook.event, VALID_HOOK_EVENTS
                )));
            }
            if hook.command.trim().is_empty() {
                return Err(ConfigError(format!(
                    "Invalid hooks[{idx}].command: command must not be empty."
                )));
            }
            if hook.timeout_s <= 0 {
                return Err(ConfigError(format!(
                    "Invalid hooks[{idx}].timeout_s: expected a positive integer."
                )));
            }
        }
        Ok(())
    }

    /// Display-safe snapshot: API keys are masked to `****<last4>`.
    pub fn redacted(&self) -> HashMap<&'static str, String> {
        let mask = |key: &str| -> String {
            if key.is_empty() {
                return "(unset)".to_string();
            }
            let tail = if key.len() >= 4 {
                &key[key.len() - 4..]
            } else {
                ""
            };
            format!("****{tail}")
        };
        let mut m = HashMap::new();
        m.insert("api_key", mask(&self.api_key));
        m.insert("deepseek_api_key", mask(&self.deepseek_api_key));
        m.insert("yunmo_api_key", mask(&self.yunmo_api_key));
        m.insert("base_url", self.base_url.clone());
        m.insert("provider_protocol", self.provider_protocol.clone());
        m.insert("active_provider_id", self.active_provider_id.clone());
        m.insert("model", self.model.clone());
        m.insert("sandbox_mode", self.sandbox_mode.clone());
        m.insert("os_sandbox", self.os_sandbox.clone());
        m.insert("approval_policy", self.approval_policy.clone());
        m.insert("permission_mode", self.permission_mode.clone());
        m.insert("reasoning_effort", self.reasoning_effort.clone());
        m.insert("vl_base_url", self.vl_base_url.clone());
        m.insert("vl_api_key", mask(&self.vl_api_key));
        m.insert("vl_model", self.vl_model.clone());
        m.insert(
            "dashscope_token_plan_key",
            mask(&self.dashscope_token_plan_key),
        );
        m.insert(
            "dashscope_workspace_key",
            mask(&self.dashscope_workspace_key),
        );
        m.insert("ark_api_key", mask(&self.ark_api_key));
        m.insert("workspace", self.workspace.to_string_lossy().to_string());
        insert_redacted_runtime_budget(&mut m, self);
        m.insert("timeout_s", self.timeout_s.to_string());
        m.insert("max_retries", self.max_retries.to_string());
        m.insert(
            "context_edit_enabled",
            self.context_edit_enabled.to_string(),
        );
        m.insert(
            "context_edit_max_chars",
            self.context_edit_max_chars.to_string(),
        );
        m.insert(
            "context_edit_keep_recent_messages",
            self.context_edit_keep_recent_messages.to_string(),
        );
        m.insert(
            "context_edit_max_tool_result_chars",
            self.context_edit_max_tool_result_chars.to_string(),
        );
        m.insert("hooks", self.hooks.len().to_string());
        m
    }
}

fn validate_orchestrator_budget(config: &Config) -> Result<(), ConfigError> {
    for (name, value, min, max) in [
        ("orchestrator_workers", config.orchestrator_workers, 1, 4),
        (
            "orchestrator_high_workers",
            config.orchestrator_high_workers,
            1,
            6,
        ),
        (
            "orchestrator_verify_retries",
            config.orchestrator_verify_retries,
            0,
            3,
        ),
        (
            "orchestrator_max_depth",
            config.orchestrator_max_depth,
            0,
            2,
        ),
        (
            "orchestrator_max_subtasks",
            config.orchestrator_max_subtasks,
            1,
            12,
        ),
    ] {
        if !(min..=max).contains(&value) {
            return Err(ConfigError(format!(
                "Invalid {name} {value}; expected an integer from {min} to {max}."
            )));
        }
    }
    Ok(())
}

fn insert_redacted_runtime_budget(map: &mut HashMap<&'static str, String>, config: &Config) {
    for (name, value) in [
        ("max_iterations", config.max_iterations),
        ("max_tool_calls", config.max_tool_calls),
        ("max_parallel_tool_calls", config.max_parallel_tool_calls),
        ("orchestrator_workers", config.orchestrator_workers),
        (
            "orchestrator_high_workers",
            config.orchestrator_high_workers,
        ),
        (
            "orchestrator_verify_retries",
            config.orchestrator_verify_retries,
        ),
        ("orchestrator_max_depth", config.orchestrator_max_depth),
        (
            "orchestrator_max_subtasks",
            config.orchestrator_max_subtasks,
        ),
    ] {
        map.insert(name, value.to_string());
    }
}

/// Configuration error — mirrors `ConfigError(RuntimeError)` in Python.
#[derive(Debug, Clone)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_mode_maps_to_knobs() {
        assert_eq!(
            permission_mode_to_knobs("plan"),
            ("read-only", "never", false, true)
        );
        assert_eq!(
            permission_mode_to_knobs("default"),
            ("workspace-write", "untrusted", true, false)
        );
        assert_eq!(
            permission_mode_to_knobs("accept-edits"),
            ("workspace-write", "untrusted", false, false)
        );
        assert_eq!(
            permission_mode_to_knobs("bypass"),
            ("danger-full-access", "never", false, false)
        );
        // Unknown modes fall back to accept-edits behavior.
        assert_eq!(
            permission_mode_to_knobs("nonsense"),
            ("workspace-write", "untrusted", false, false)
        );
    }

    #[test]
    fn derive_permission_mode_migrates_legacy_sandbox() {
        assert_eq!(derive_permission_mode("danger-full-access"), "bypass");
        assert_eq!(derive_permission_mode("read-only"), "plan");
        assert_eq!(derive_permission_mode("workspace-write"), "accept-edits");
    }

    #[test]
    fn default_permission_mode_is_valid() {
        let default = Config::default();
        assert!(VALID_PERMISSION_MODES.contains(&default.permission_mode.as_str()));
        assert_eq!(default.max_parallel_tool_calls, 8);
        Config {
            api_key: "k".into(),
            ..Config::default()
        }
        .validate()
        .expect("default permission_mode validates");
    }

    #[test]
    fn parallel_tool_limit_must_be_bounded() {
        for invalid in [0, 129] {
            let cfg = Config {
                api_key: "k".into(),
                max_parallel_tool_calls: invalid,
                ..Config::default()
            };
            let err = cfg.validate().unwrap_err();
            assert!(err.to_string().contains("max_parallel_tool_calls"));
        }
    }

    #[test]
    fn orchestrator_budget_defaults_and_bounds_are_validated() {
        let defaults = Config::default();
        assert_eq!(
            (
                defaults.orchestrator_workers,
                defaults.orchestrator_high_workers,
                defaults.orchestrator_verify_retries,
                defaults.orchestrator_max_depth,
                defaults.orchestrator_max_subtasks,
            ),
            (2, 3, 1, 1, 6)
        );
        type ConfigMutator = fn(&mut Config);
        let invalid_cases: [(&str, ConfigMutator); 5] = [
            ("orchestrator_workers", |cfg: &mut Config| {
                cfg.orchestrator_workers = 5
            }),
            ("orchestrator_high_workers", |cfg: &mut Config| {
                cfg.orchestrator_high_workers = 0
            }),
            ("orchestrator_verify_retries", |cfg: &mut Config| {
                cfg.orchestrator_verify_retries = 4
            }),
            ("orchestrator_max_depth", |cfg: &mut Config| {
                cfg.orchestrator_max_depth = 3
            }),
            ("orchestrator_max_subtasks", |cfg: &mut Config| {
                cfg.orchestrator_max_subtasks = 13
            }),
        ];
        for (name, mutate) in invalid_cases {
            let mut cfg = Config {
                api_key: "k".into(),
                ..Config::default()
            };
            mutate(&mut cfg);
            assert!(cfg.validate().unwrap_err().to_string().contains(name));
        }
    }

    #[test]
    fn local_loopback_endpoints_validate_without_api_key() {
        for local_url in [
            "http://127.0.0.1:8080/v1",
            "http://localhost:11434/v1",
            "http://[::1]:8000/v1",
            "http://0.0.0.0:1234/v1",
        ] {
            assert!(is_local_base_url(local_url), "{local_url}");
            let cfg = Config {
                api_key: String::new(),
                base_url: local_url.into(),
                model: "qwen3-8b".into(),
                ..Config::default()
            };
            cfg.validate().expect(local_url);
        }

        for remote_url in [
            "https://api.deepseek.com/v1",
            "https://openrouter.ai/api/v1",
            "ftp://127.0.0.1:8080/v1",
        ] {
            assert!(!is_local_base_url(remote_url), "{remote_url}");
            let cfg = Config {
                api_key: String::new(),
                base_url: remote_url.into(),
                ..Config::default()
            };
            assert!(cfg.validate().is_err(), "{remote_url}");
        }
    }
}
