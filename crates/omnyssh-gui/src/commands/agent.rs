//! The AI assistant's commands and its run task (plan A: the agent types into the
//! tab's own PTY, so the user sees every command and shares the shell's state).
//!
//! The engine in `omnyssh_core::ai::engine` owns the loop and the policy. This file
//! only supplies the three host-side pieces it asks for:
//!
//! - [`GuiShell`]    — write a command and watch the PTY output for its end marker
//! - [`GuiApprover`] — show the confirmation card and wait for `agent_approve`
//! - [`GuiSink`]     — turn engine events into typed IPC events
//!
//! One turn per tab at a time; `agent_cancel` drops the turn future, which closes
//! the pending approval and releases the tab.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Manager, State};
use tauri_specta::Event;
use tokio::sync::watch;

use omnyssh_core::ai::config::AiConfig;
use omnyssh_core::ai::engine::{
    AgentEngine, AgentEvent, Approver, CommandOutput, Decision, EventSink, HostShell, PendingCall,
};
use omnyssh_core::ai::message::ChatMessage;
use omnyssh_core::ai::prompt::{system_prompt, HostContext};
use omnyssh_core::ai::protocol;
use omnyssh_core::ai::provider::LlmClient;

use crate::dto::{AgentMessageDto, AiConfigDto, AiConfigInputDto};
use crate::error::CommandError;
use crate::events;
use crate::state::GuiState;

/// Wait this long for the user to answer a confirmation before refusing the call.
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);

/// A per-process counter mixed into the marker nonce, so two runs in the same
/// nanosecond still never share one.
static NONCE: AtomicU64 = AtomicU64::new(0);

fn nonce() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}{:x}", nanos, NONCE.fetch_add(1, Ordering::Relaxed))
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// Read the assistant settings. The key comes back masked, or empty.
#[tauri::command]
#[specta::specta]
pub async fn agent_config_get() -> Result<AiConfigDto, CommandError> {
    let cfg = tauri::async_runtime::spawn_blocking(AiConfig::load)
        .await
        .map_err(|e| CommandError {
            message: format!("config load task failed: {e}"),
        })?;
    Ok(AiConfigDto::from(&cfg))
}

/// Save the assistant settings. An omitted `apiKey` keeps the stored key; an empty
/// one clears it. Validation only applies while the assistant is enabled, so the
/// user can save a half-filled form and finish it later.
#[tauri::command]
#[specta::specta]
pub async fn agent_config_save(input: AiConfigInputDto) -> Result<AiConfigDto, CommandError> {
    tauri::async_runtime::spawn_blocking(move || -> Result<AiConfigDto, String> {
        let cfg = input.apply_to(AiConfig::load());
        if cfg.enabled {
            cfg.validate()?;
        }
        cfg.save().map_err(|e| e.to_string())?;
        Ok(AiConfigDto::from(&cfg))
    })
    .await
    .map_err(|e| CommandError {
        message: format!("config save task failed: {e}"),
    })?
    .map_err(|message| CommandError { message })
}

/// Send one tiny completion to prove the endpoint, model and key work together.
#[tauri::command]
#[specta::specta]
pub async fn agent_test_connection() -> Result<String, CommandError> {
    let cfg = tauri::async_runtime::spawn_blocking(AiConfig::load)
        .await
        .map_err(|e| CommandError {
            message: format!("config load task failed: {e}"),
        })?;
    cfg.validate().map_err(|message| CommandError { message })?;
    let client = LlmClient::new(&cfg).map_err(|e| CommandError {
        message: e.to_string(),
    })?;
    let messages = vec![ChatMessage::user("Reply with the single word: OK")];
    let (turn, _) = client
        .chat(&messages, &[])
        .await
        .map_err(|e| CommandError {
            message: e.to_string(),
        })?;
    Ok(turn.content.unwrap_or_default())
}

// ---------------------------------------------------------------------------
// Turns
// ---------------------------------------------------------------------------

/// Start a turn for `session_id`. Returns the run id the frontend uses to cancel.
#[tauri::command]
#[specta::specta]
pub async fn agent_send(
    app: AppHandle,
    state: State<'_, GuiState>,
    session_id: u64,
    text: String,
) -> Result<u64, CommandError> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(CommandError {
            message: "Type a question first.".to_string(),
        });
    }
    let cfg = tauri::async_runtime::spawn_blocking(AiConfig::load)
        .await
        .map_err(|e| CommandError {
            message: format!("config load task failed: {e}"),
        })?;
    if !cfg.enabled {
        return Err(CommandError {
            message: "The assistant is off. Turn it on in Settings → Assistant.".to_string(),
        });
    }
    cfg.validate().map_err(|message| CommandError { message })?;
    if state.session_host(session_id).is_none() {
        return Err(CommandError {
            message: "Open a terminal first — the assistant works inside its tab.".to_string(),
        });
    }
    let (run, cancel) = state
        .begin_agent_run(session_id)
        .map_err(|message| CommandError { message })?;
    tauri::async_runtime::spawn(run_agent(app, session_id, run, text, cancel));
    Ok(run)
}

/// Stop a run: the turn future is dropped, any pending confirmation is released.
#[tauri::command]
#[specta::specta]
pub fn agent_cancel(state: State<'_, GuiState>, run_id: u64) -> Result<(), CommandError> {
    if state.cancel_agent_run(run_id) {
        Ok(())
    } else {
        Err(CommandError {
            message: "That turn already finished.".to_string(),
        })
    }
}

/// Answer a pending confirmation: `allow_once`, `allow_host` or `deny`.
#[tauri::command]
#[specta::specta]
pub fn agent_approve(
    state: State<'_, GuiState>,
    call_id: String,
    decision: String,
) -> Result<(), CommandError> {
    let decision = match decision.as_str() {
        "allow_once" => Decision::AllowOnce,
        "allow_host" => Decision::AllowHost,
        "deny" => Decision::Deny,
        other => {
            return Err(CommandError {
                message: format!("unknown decision '{other}'"),
            })
        }
    };
    if state.resolve_approval(&call_id, decision) {
        Ok(())
    } else {
        Err(CommandError {
            message: "That confirmation is no longer waiting.".to_string(),
        })
    }
}

/// The conversation so far for a tab, for a panel that reloaded.
#[tauri::command]
#[specta::specta]
pub fn agent_history(
    state: State<'_, GuiState>,
    session_id: u64,
) -> Result<Vec<AgentMessageDto>, CommandError> {
    Ok(state
        .agent_history(session_id)
        .iter()
        .map(AgentMessageDto::from)
        .collect())
}

/// Forget the conversation for a tab (a fresh start, not a new connection).
#[tauri::command]
#[specta::specta]
pub fn agent_reset(state: State<'_, GuiState>, session_id: u64) -> Result<(), CommandError> {
    state.clear_agent_history(session_id);
    Ok(())
}

/// The turn task: build the engine, run it, then persist the conversation and
/// release the tab. Cancellation drops the future, which is what actually stops it.
async fn run_agent(
    app: AppHandle,
    session: u64,
    run: u64,
    text: String,
    mut cancel: watch::Receiver<bool>,
) {
    let state = app.state::<GuiState>();
    let Some(inner) = state.inner_of(session) else {
        emit_error(
            &app,
            session,
            run,
            "The terminal closed before the assistant could answer.".into(),
        );
        return;
    };
    let host = state
        .session_host(session)
        .and_then(|name| state.host_by_name(&name));

    let context = HostContext {
        name: host.as_ref().map(|h| h.name.clone()).unwrap_or_default(),
        hostname: host
            .as_ref()
            .map(|h| h.hostname.clone())
            .unwrap_or_default(),
        user: host.as_ref().map(|h| h.user.clone()).unwrap_or_default(),
        os: None,
        services: Vec::new(),
        terminal_tail: Some(state.snapshot_screen(inner, 200)).filter(|s| !s.trim().is_empty()),
    };
    let cfg = AiConfig::load();
    let prompt = system_prompt(&context, cfg.approval, &cfg.system_extra);
    let client = match LlmClient::new(&cfg) {
        Ok(client) => client,
        Err(e) => {
            emit_error(&app, session, run, e.to_string());
            state.end_agent_run(session, run);
            return;
        }
    };
    let engine = AgentEngine::new(Arc::new(client), &cfg, prompt);
    let shell = GuiShell {
        app: app.clone(),
        session,
    };
    let approver = GuiApprover {
        app: app.clone(),
        session,
    };
    let sink = GuiSink {
        app: app.clone(),
        session,
        run,
    };

    let mut history = state.agent_history(session);
    // Scoped so the borrow of `history` ends with the future, before it is stored.
    let outcome = {
        let turn = engine.run_turn(&shell, &approver, &sink, &mut history, text);
        tokio::pin!(turn);
        tokio::select! {
            result = &mut turn => Some(result),
            _ = cancel.changed() => None,
        }
    };
    state.set_agent_history(session, history);
    state.end_agent_run(session, run);

    match outcome {
        None => emit_error(&app, session, run, "Cancelled.".into()),
        Some(Ok(())) => {}
        Some(Err(e)) => emit_error(&app, session, run, e.to_string()),
    }
}

fn emit_error(app: &AppHandle, session: u64, run: u64, message: String) {
    let _ = events::AgentError {
        run_id: run,
        session_id: session,
        message,
    }
    .emit(app);
}

// ---------------------------------------------------------------------------
// The three host-side pieces the engine calls
// ---------------------------------------------------------------------------

struct GuiShell {
    app: AppHandle,
    session: u64,
}

impl HostShell for GuiShell {
    fn run_command<'a>(
        &'a self,
        command: &'a str,
        timeout: Duration,
    ) -> Pin<Box<dyn Future<Output = Result<CommandOutput, String>> + Send + 'a>> {
        let app = self.app.clone();
        let command = command.to_string();
        Box::pin(async move { exec_in_terminal(&app, self.session, &command, timeout).await })
    }

    fn snapshot(&self, max_lines: usize) -> String {
        let state = self.app.state::<GuiState>();
        state
            .inner_of(self.session)
            .map(|inner| state.snapshot_screen(inner, max_lines))
            .unwrap_or_default()
    }
}

/// Type one wrapped command into the tab's shell and read the stream until the end
/// marker. Times out by interrupting the command with Ctrl-C, so a hung command does
/// not hold the turn forever.
async fn exec_in_terminal(
    app: &AppHandle,
    session: u64,
    command: &str,
    timeout: Duration,
) -> Result<CommandOutput, String> {
    let state = app.state::<GuiState>();
    let inner = state
        .inner_of(session)
        .ok_or_else(|| "the terminal is no longer open".to_string())?;

    let nonce = nonce();
    let marker = protocol::marker(&nonce);
    let wrapped = protocol::wrap(command, &nonce);

    // Subscribe before writing: the first bytes may arrive immediately.
    let mut rx = state.tap_terminal_output(inner);
    state.write_inner(inner, format!("{wrapped}\r").as_bytes());

    let deadline = tokio::time::Instant::now() + timeout;
    let mut buffer = String::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            state.write_inner(inner, b"\x03");
            return Err(format!(
                "no result after {}s — the command is still running (sent Ctrl-C). \
                 Commands that take over the screen (vim, top, less) cannot be run by the assistant.",
                timeout.as_secs()
            ));
        }
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Some(bytes)) => {
                buffer.push_str(&String::from_utf8_lossy(&bytes));
                if let Some(found) = protocol::extract(&marker, &buffer) {
                    return Ok(CommandOutput {
                        output: protocol::strip_echoed_command(command, &found.output),
                        exit_code: found.exit_code,
                    });
                }
            }
            Ok(None) => return Err("the terminal closed while the command was running".to_string()),
            Err(_) => {
                state.write_inner(inner, b"\x03");
                return Err(format!(
                    "no result after {}s — the command is still running (sent Ctrl-C)",
                    timeout.as_secs()
                ));
            }
        }
    }
}

struct GuiApprover {
    app: AppHandle,
    session: u64,
}

impl Approver for GuiApprover {
    fn approve<'a>(
        &'a self,
        call: PendingCall,
    ) -> Pin<Box<dyn Future<Output = Decision> + Send + 'a>> {
        Box::pin(async move {
            let state = self.app.state::<GuiState>();
            // "Allow for this host" already said yes to exactly this command.
            if state.agent_command_allowed(self.session, &call.command) {
                return Decision::AllowOnce;
            }
            let rx = state.register_approval(call.call_id.clone());
            match tokio::time::timeout(APPROVAL_TIMEOUT, rx).await {
                Ok(Ok(Decision::AllowHost)) => {
                    state.remember_agent_command(self.session, &call.command);
                    Decision::AllowOnce
                }
                Ok(Ok(decision)) => decision,
                // Timed out or the channel closed (run cancelled): refuse.
                _ => Decision::Deny,
            }
        })
    }
}

struct GuiSink {
    app: AppHandle,
    session: u64,
    run: u64,
}

impl EventSink for GuiSink {
    fn emit(&self, event: AgentEvent) {
        let (session, run) = (self.session, self.run);
        match event {
            AgentEvent::Text(text) => {
                let _ = events::AgentDelta {
                    run_id: run,
                    session_id: session,
                    text,
                }
                .emit(&self.app);
            }
            AgentEvent::ToolCall {
                call_id,
                tool,
                command,
                needs_approval,
                blocked,
            } => {
                let _ = events::AgentToolCall {
                    run_id: run,
                    session_id: session,
                    call_id,
                    tool,
                    command,
                    needs_approval,
                    blocked,
                }
                .emit(&self.app);
            }
            AgentEvent::ToolResult {
                call_id,
                ok,
                output,
                exit_code,
                denied,
            } => {
                let _ = events::AgentToolResult {
                    run_id: run,
                    session_id: session,
                    call_id,
                    ok,
                    output,
                    exit_code,
                    denied,
                }
                .emit(&self.app);
            }
            AgentEvent::Done { total_tokens } => {
                let _ = events::AgentDone {
                    run_id: run,
                    session_id: session,
                    total_tokens,
                }
                .emit(&self.app);
            }
        }
    }
}
