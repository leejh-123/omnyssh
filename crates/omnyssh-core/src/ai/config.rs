//! `ai.toml` — the agent's endpoint, model and the gate it runs behind.
//!
//! Sits beside `config.toml`/`hosts.toml` in the per-user config directory and is
//! written 0600 on Unix, the same way `hosts.toml` is. The key is plain text in
//! that file — the same trade-off the app already makes for saved login passwords
//! — and it never crosses the IPC boundary back to the frontend: commands expose
//! `hasKey` plus a masked tail, and `save` accepts a key but never returns one.
//!
//! Defaults point at an open model (DeepSeek's hosted API); a local Ollama needs
//! only `base_url = "http://localhost:11434/v1"` and no key.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::policy::ApprovalMode;
use crate::utils::fsx::atomic_write;
use crate::utils::platform;

/// Hosted endpoint of an open-weights model. Any OpenAI-compatible server works.
pub const DEFAULT_BASE_URL: &str = "https://api.deepseek.com/v1";
pub const DEFAULT_MODEL: &str = "deepseek-chat";

/// Upper bound on `max_tool_rounds`, so a model that loops cannot spin forever.
pub const MAX_ROUNDS_LIMIT: u32 = 32;

/// How hard the model should "think" before answering, for endpoints that accept an
/// OpenAI-style `reasoning_effort` (o-series, some Qwen / vLLM builds). `Off` omits
/// the field entirely, so providers that do not know it are never sent it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    #[default]
    Off,
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    /// Master switch. Off until the user configures an endpoint.
    pub enabled: bool,
    /// Base URL *without* `/chat/completions`.
    pub base_url: String,
    pub model: String,
    /// Bearer token. May be empty for a local endpoint.
    pub api_key: String,
    pub temperature: f32,
    /// Cap on tokens generated for one reply; 0 lets the provider decide.
    pub max_tokens: u32,
    /// Token budget for the conversation sent each round (system prompt + history);
    /// 0 means unlimited. Oldest whole turns are dropped first when it is exceeded.
    pub context_limit: u32,
    /// Reasoning effort for models that expose an OpenAI-style `reasoning_effort`.
    pub reasoning_effort: ReasoningEffort,
    /// Model rounds per user turn, tool calls included.
    pub max_tool_rounds: u32,
    /// How long one shell command may run before the panel times it out.
    pub command_timeout_secs: u64,
    pub approval: ApprovalMode,
    /// Appended to the built-in system prompt (house rules, language, ...).
    pub system_extra: String,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: DEFAULT_BASE_URL.to_string(),
            model: DEFAULT_MODEL.to_string(),
            api_key: String::new(),
            temperature: 0.2,
            max_tokens: 0,
            context_limit: 0,
            reasoning_effort: ReasoningEffort::Off,
            max_tool_rounds: 8,
            command_timeout_secs: 60,
            approval: ApprovalMode::Ask,
            system_extra: String::new(),
        }
    }
}

impl AiConfig {
    /// Every place the config may live, best first. `OMNYSSH_AI_CONFIG` wins when
    /// set; then the per-user config dir; then the directory the binary runs from
    /// (a sandboxed session often has read-only access to the profile directories
    /// but a writable workspace / install dir).
    pub fn candidate_paths() -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Some(custom) = std::env::var_os("OMNYSSH_AI_CONFIG") {
            paths.push(PathBuf::from(custom));
        }
        if let Some(dir) = platform::app_config_dir() {
            paths.push(dir.join("ai.toml"));
        }
        if let Some(local) = dirs::data_local_dir() {
            paths.push(local.join("omnyssh").join("ai.toml"));
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                paths.push(dir.join("ai.toml"));
            }
        }
        paths
    }

    /// The path new settings go to by default (kept for display and for the tests).
    pub fn path() -> Option<PathBuf> {
        Self::candidate_paths().into_iter().next()
    }

    /// Load the first config file that exists and parses. Missing files just move on;
    /// a malformed one is logged and the next candidate is tried, so one broken copy
    /// never hides a good one.
    pub fn load() -> Self {
        for path in Self::candidate_paths() {
            match std::fs::read_to_string(&path) {
                Ok(text) => match toml::from_str::<AiConfig>(&text) {
                    Ok(cfg) => return cfg,
                    Err(e) => tracing::warn!("{} parse error, trying next: {e}", path.display()),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::warn!("{} read error: {e}", path.display()),
            }
        }
        Self::default()
    }

    /// Persist atomically (temp file + rename) to the first candidate that accepts a
    /// write, and lock the file down on Unix. Returns the path actually written.
    pub fn save(&self) -> anyhow::Result<PathBuf> {
        let mut failures = Vec::new();
        for path in Self::candidate_paths() {
            let attempt = (|| -> anyhow::Result<()> {
                let content = toml::to_string_pretty(self)?;
                atomic_write(&path, content.as_bytes())?;
                Ok(())
            })();
            match attempt {
                Ok(()) => return Ok(path),
                Err(e) => failures.push(format!("{}: {e}", path.display())),
            }
        }
        anyhow::bail!(
            "could not write ai.toml to any config location ({})",
            failures.join("; ")
        )
    }

    pub fn has_key(&self) -> bool {
        !self.api_key.trim().is_empty()
    }

    /// `sk-ab…wxyz` — enough to recognise the key, not enough to use it.
    pub fn masked_key(&self) -> String {
        let key = self.api_key.trim();
        if key.is_empty() {
            return String::new();
        }
        let chars: Vec<char> = key.chars().collect();
        if chars.len() <= 8 {
            return "•".repeat(chars.len());
        }
        let head: String = chars[..4].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}…{tail}")
    }

    pub fn is_local_endpoint(&self) -> bool {
        let url = self.base_url.to_ascii_lowercase();
        url.contains("localhost") || url.contains("127.0.0.1") || url.contains("[::1]")
    }

    /// The base URL without a trailing slash, so joining the path is unambiguous.
    pub fn base_url_normalized(&self) -> String {
        self.base_url.trim().trim_end_matches('/').to_string()
    }

    /// Checks the invariants a request depends on. The message is user-facing.
    pub fn validate(&self) -> Result<(), String> {
        let base = self.base_url_normalized();
        if !(base.starts_with("http://") || base.starts_with("https://")) {
            return Err("The endpoint must start with http:// or https://".into());
        }
        if self.model.trim().is_empty() {
            return Err("Pick a model name".into());
        }
        if !self.is_local_endpoint() && !self.has_key() {
            return Err("Add an API key, or point the endpoint at a local server".into());
        }
        if !(0.0..=2.0).contains(&self.temperature) {
            return Err("Temperature must be between 0 and 2".into());
        }
        if self.max_tokens > 200_000 {
            return Err("Max output tokens must be 200000 or less".into());
        }
        if self.context_limit > 2_000_000 {
            return Err("Context limit must be 2000000 or less".into());
        }
        if self.max_tool_rounds == 0 || self.max_tool_rounds > MAX_ROUNDS_LIMIT {
            return Err(format!("Tool rounds must be 1–{MAX_ROUNDS_LIMIT}"));
        }
        if !(5..=3600).contains(&self.command_timeout_secs) {
            return Err("Command timeout must be 5–3600 seconds".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_config_is_valid_except_for_the_missing_key() {
        let cfg = AiConfig::default();
        assert_eq!(
            cfg.validate().unwrap_err(),
            "Add an API key, or point the endpoint at a local server"
        );
        let with_key = AiConfig {
            api_key: "sk-test".into(),
            ..cfg
        };
        assert!(with_key.validate().is_ok());
    }

    #[test]
    fn a_local_endpoint_needs_no_key() {
        let cfg = AiConfig {
            base_url: "http://localhost:11434/v1".into(),
            ..AiConfig::default()
        };
        assert!(cfg.is_local_endpoint());
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn the_key_is_masked_to_its_ends() {
        let cfg = AiConfig {
            api_key: "sk-abcd1234wxyz".into(),
            ..AiConfig::default()
        };
        assert_eq!(cfg.masked_key(), "sk-a…wxyz");
        let short = AiConfig {
            api_key: "abc".into(),
            ..AiConfig::default()
        };
        assert_eq!(short.masked_key(), "•••");
    }

    #[test]
    fn a_trailing_slash_is_normalised_away() {
        let cfg = AiConfig {
            base_url: "https://api.deepseek.com/v1/".into(),
            ..AiConfig::default()
        };
        assert_eq!(cfg.base_url_normalized(), "https://api.deepseek.com/v1");
    }

    #[test]
    fn bad_values_are_rejected_with_a_reason() {
        let mut cfg = AiConfig {
            api_key: "k".into(),
            ..AiConfig::default()
        };
        cfg.base_url = "api.deepseek.com".into();
        assert!(cfg.validate().unwrap_err().contains("http://"));
        cfg.base_url = "https://x/v1".into();
        cfg.model = "  ".into();
        assert!(cfg.validate().unwrap_err().contains("model"));
        cfg.model = "m".into();
        cfg.max_tool_rounds = 0;
        assert!(cfg.validate().unwrap_err().contains("rounds"));
        cfg.max_tool_rounds = 3;
        cfg.command_timeout_secs = 1;
        assert!(cfg.validate().unwrap_err().contains("timeout"));
    }

    #[test]
    fn toml_round_trip_keeps_the_approval_mode() {
        let cfg = AiConfig {
            approval: ApprovalMode::ReadOnly,
            ..AiConfig::default()
        };
        let text = toml::to_string_pretty(&cfg).unwrap();
        assert!(text.contains("approval = \"read_only\""), "{text}");
        let back: AiConfig = toml::from_str(&text).unwrap();
        assert_eq!(back.approval, ApprovalMode::ReadOnly);
    }
}
