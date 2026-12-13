//! The AI agent engine: model access, conversation types, the command-safety
//! policy, and the PTY end-marker protocol the desktop agent panel drives.
//!
//! Frontend-agnostic like the rest of this crate. The client speaks the
//! OpenAI-compatible chat-completions wire format, so any compatible endpoint —
//! DeepSeek, Qwen, a local vLLM, or Ollama's `/v1` bridge — works without code
//! changes. No model, tokenizer or inference is implemented here on purpose:
//! the model is whichever open one the user points the app at.
//!
//! Modules:
//! - [`config`]   — `ai.toml`: endpoint, model, key, approval mode
//! - [`message`]  — wire-shaped conversation types (1:1 with the schema)
//! - [`provider`] — the HTTP client and the reply parser
//! - [`policy`]   — what the agent may run unattended, and what it may never run
//! - [`protocol`] — how one command is run inside the user's shell and closed out
//! - [`prompt`]   — the system prompt built from the host's context

pub mod config;
pub mod engine;
pub mod message;
pub mod policy;
pub mod prompt;
pub mod protocol;
pub mod provider;
