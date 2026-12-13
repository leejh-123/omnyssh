//! The agent loop: model round → tools → model round, bounded and observable.
//!
//! Deliberately lives in the core crate with no Tauri and no terminal in it, for
//! three reasons:
//!
//! 1. the loop, the tool dispatch and the policy gate are the risky part, so they
//!    are unit-tested against a scripted model and a fake shell — no network, no
//!    SSH, no window;
//! 2. the desktop panel only has to supply the two host-side traits below, which
//!    makes the GUI layer thin;
//! 3. the TUI can drive the same engine later without a rewrite.
//!
//! Two tools exist today, both scoped to the one host the panel is bound to:
//! `run_command` (goes through the approval policy) and `terminal_snapshot`
//! (read-only). Anything that needs a second host, a file upload or a key is
//! deliberately absent.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::config::AiConfig;
use super::message::{AssistantTurn, ChatMessage, Role, Usage};
use super::policy::{self, ApprovalMode, Verdict};
use super::provider::{tool_definition, AiError, LlmClient};

/// Rough token estimate: ~4 ASCII chars or ~1 CJK char per token. Good enough for a
/// context budget; no tokenizer is shipped, and a slight overestimate only trims a
/// little more history than strictly necessary.
fn estimate_tokens(text: &str) -> usize {
    let mut ascii = 0usize;
    let mut wide = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            wide += 1;
        }
    }
    ascii / 4 + wide
}

fn message_tokens(message: &ChatMessage) -> usize {
    let mut tokens = message.content.as_deref().map(estimate_tokens).unwrap_or(0);
    for call in &message.tool_calls {
        tokens += estimate_tokens(&call.function.name) + estimate_tokens(&call.function.arguments);
    }
    tokens + 4 // per-message framing overhead
}

/// What one command produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub output: String,
    pub exit_code: i32,
}

/// The host the panel is bound to, as the engine needs it. Implemented by the GUI
/// over its PTY tap; a fake in the tests.
pub trait HostShell: Send + Sync {
    /// Run one command and wait for its end marker (or the timeout).
    fn run_command<'a>(
        &'a self,
        command: &'a str,
        timeout: Duration,
    ) -> Pin<Box<dyn Future<Output = Result<CommandOutput, String>> + Send + 'a>>;

    /// The last `max_lines` of the user's screen.
    fn snapshot(&self, max_lines: usize) -> String;
}

/// A command waiting on a human.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCall {
    pub call_id: String,
    pub tool: String,
    pub command: String,
    /// Why it stopped: the policy's classification, for the card's subtitle.
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    AllowOnce,
    /// Allow this command shape for the rest of the turn (the GUI remembers it).
    AllowHost,
    Deny,
}

/// The confirmation UI, as the engine needs it.
pub trait Approver: Send + Sync {
    fn approve<'a>(
        &'a self,
        call: PendingCall,
    ) -> Pin<Box<dyn Future<Output = Decision> + Send + 'a>>;
}

/// Everything the panel displays, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// A chunk of the model's prose.
    Text(String),
    /// A tool is about to run (or was refused).
    ToolCall {
        call_id: String,
        tool: String,
        command: Option<String>,
        needs_approval: bool,
        blocked: Option<String>,
    },
    ToolResult {
        call_id: String,
        ok: bool,
        output: String,
        exit_code: Option<i32>,
        denied: bool,
    },
    Done {
        total_tokens: Option<u64>,
    },
}

/// Where events go. The GUI emits an IPC event per call; the tests collect them.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: AgentEvent);
}

/// The boxed future one model round returns.
pub type ChatFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(AssistantTurn, Option<Usage>), AiError>> + Send + 'a>>;

/// The model, as the engine needs it. `LlmClient` is the real one; tests script it.
pub trait ChatModel: Send + Sync {
    fn chat<'a>(&'a self, messages: &'a [ChatMessage], tools: &'a [Value]) -> ChatFuture<'a>;

    /// Same round, but text deltas are handed to `on_text` as they arrive so the
    /// panel can type them out. The default forwards the whole answer at once, so a
    /// model that cannot stream still works.
    fn chat_stream<'a>(
        &'a self,
        messages: &'a [ChatMessage],
        tools: &'a [Value],
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        let full = self.chat(messages, tools);
        Box::pin(async move {
            let (turn, usage) = full.await?;
            if let Some(text) = turn.content.as_deref() {
                if !text.is_empty() {
                    on_text(text);
                }
            }
            Ok((turn, usage))
        })
    }
}

impl ChatModel for LlmClient {
    fn chat<'a>(&'a self, messages: &'a [ChatMessage], tools: &'a [Value]) -> ChatFuture<'a> {
        Box::pin(LlmClient::chat(self, messages, tools))
    }

    fn chat_stream<'a>(
        &'a self,
        messages: &'a [ChatMessage],
        tools: &'a [Value],
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(LlmClient::chat_stream(self, messages, tools, on_text))
    }
}

pub struct AgentEngine {
    model: Arc<dyn ChatModel>,
    pub approval: ApprovalMode,
    pub max_tool_rounds: u32,
    pub command_timeout: Duration,
    pub system_prompt: String,
    /// Max tokens of conversation (system + history) sent each round; 0 = unlimited.
    pub context_limit: usize,
}

impl AgentEngine {
    pub fn new(model: Arc<dyn ChatModel>, cfg: &AiConfig, system_prompt: String) -> Self {
        Self {
            model,
            approval: cfg.approval,
            max_tool_rounds: cfg.max_tool_rounds.clamp(1, 32),
            command_timeout: Duration::from_secs(cfg.command_timeout_secs.clamp(5, 3600)),
            system_prompt,
            context_limit: cfg.context_limit as usize,
        }
    }

    /// The slice of `history` that fits the configured context budget. The budget is
    /// approximate (character-based, no tokenizer), counts the system prompt, and is
    /// applied at whole *user turn* boundaries so a tool call is never separated from
    /// its result. The most recent turn is always kept even if it alone overshoots.
    fn history_within_budget(&self, history: &[ChatMessage]) -> Vec<ChatMessage> {
        if self.context_limit == 0 {
            return history.to_vec();
        }
        let budget = self
            .context_limit
            .saturating_sub(estimate_tokens(&self.system_prompt));
        let starts: Vec<usize> = history
            .iter()
            .enumerate()
            .filter(|(_, message)| message.role == Role::User)
            .map(|(index, _)| index)
            .collect();
        let Some(&last) = starts.last() else {
            return history.to_vec();
        };
        let mut start = last;
        let mut used: usize = history[start..].iter().map(message_tokens).sum();
        for &s in starts.iter().rev().skip(1) {
            let segment: usize = history[s..start].iter().map(message_tokens).sum();
            if used + segment > budget {
                break;
            }
            used += segment;
            start = s;
        }
        history[start..].to_vec()
    }

    /// Run one user turn to completion, appending to `history` as it goes so the
    /// next turn has the full context.
    pub async fn run_turn(
        &self,
        shell: &dyn HostShell,
        approver: &dyn Approver,
        sink: &dyn EventSink,
        history: &mut Vec<ChatMessage>,
        user_text: impl Into<String>,
    ) -> Result<(), AiError> {
        history.push(ChatMessage::user(user_text.into()));
        let mut total_tokens = 0u64;
        let mut saw_usage = false;

        for _round in 0..=self.max_tool_rounds {
            let mut messages = Vec::with_capacity(history.len() + 1);
            messages.push(ChatMessage::system(self.system_prompt.clone()));
            messages.extend(self.history_within_budget(history));

            // Stream the prose out as it is written; `streamed` records whether any
            // delta arrived, so a non-streaming model still shows its whole answer.
            let mut streamed = false;
            let (turn, usage) = {
                let mut emit = |chunk: &str| {
                    if !chunk.is_empty() {
                        streamed = true;
                        sink.emit(AgentEvent::Text(chunk.to_string()));
                    }
                };
                self.model
                    .chat_stream(&messages, &tool_schemas(), &mut emit)
                    .await?
            };
            if let Some(usage) = usage {
                total_tokens += usage.total_tokens;
                saw_usage = true;
            }

            if turn.tool_calls.is_empty() {
                if !streamed {
                    if let Some(text) = turn.content.clone().filter(|t| !t.trim().is_empty()) {
                        sink.emit(AgentEvent::Text(text));
                    }
                }
                if let Some(text) = turn.content.clone().filter(|t| !t.trim().is_empty()) {
                    history.push(ChatMessage::assistant(text));
                }
                sink.emit(AgentEvent::Done {
                    total_tokens: saw_usage.then_some(total_tokens),
                });
                return Ok(());
            }

            history.push(ChatMessage::assistant_with_tools(
                turn.content.clone(),
                turn.tool_calls.clone(),
            ));
            for call in &turn.tool_calls {
                let message = self
                    .run_call(
                        shell,
                        approver,
                        sink,
                        &call.id,
                        &call.function.name,
                        &call.function.arguments,
                    )
                    .await;
                history.push(message);
            }
        }

        Err(AiError::Protocol(format!(
            "stopped after {} tool rounds without a final answer",
            self.max_tool_rounds
        )))
    }

    /// Execute one tool call into the message that goes back to the model.
    async fn run_call(
        &self,
        shell: &dyn HostShell,
        approver: &dyn Approver,
        sink: &dyn EventSink,
        call_id: &str,
        tool: &str,
        arguments: &str,
    ) -> ChatMessage {
        let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);

        match tool {
            "run_command" => {
                let command = args
                    .get("command")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|c| !c.is_empty());
                let Some(command) = command else {
                    return ChatMessage::tool(
                        call_id,
                        tool,
                        "error: run_command needs a non-empty `command`",
                    );
                };

                match policy::classify(self.approval, command) {
                    Verdict::Blocked(why) => {
                        sink.emit(AgentEvent::ToolCall {
                            call_id: call_id.to_string(),
                            tool: tool.to_string(),
                            command: Some(command.to_string()),
                            needs_approval: false,
                            blocked: Some(why.to_string()),
                        });
                        sink.emit(AgentEvent::ToolResult {
                            call_id: call_id.to_string(),
                            ok: false,
                            output: format!("refused: {why}"),
                            exit_code: None,
                            denied: false,
                        });
                        ChatMessage::tool(
                            call_id,
                            tool,
                            format!("refused by policy: {why}. Do not retry this command."),
                        )
                    }
                    verdict => {
                        let needs_approval = matches!(verdict, Verdict::NeedsApproval);
                        sink.emit(AgentEvent::ToolCall {
                            call_id: call_id.to_string(),
                            tool: tool.to_string(),
                            command: Some(command.to_string()),
                            needs_approval,
                            blocked: None,
                        });
                        if needs_approval {
                            let decision = approver
                                .approve(PendingCall {
                                    call_id: call_id.to_string(),
                                    tool: tool.to_string(),
                                    command: command.to_string(),
                                    reason: "changes state on the server".to_string(),
                                })
                                .await;
                            if decision == Decision::Deny {
                                sink.emit(AgentEvent::ToolResult {
                                    call_id: call_id.to_string(),
                                    ok: false,
                                    output: "the user denied this command".to_string(),
                                    exit_code: None,
                                    denied: true,
                                });
                                return ChatMessage::tool(
                                    call_id,
                                    tool,
                                    "the user denied this command; do not retry it unchanged. \
                                     Ask what they would prefer instead.",
                                );
                            }
                        }

                        let timeout = args
                            .get("timeout_secs")
                            .and_then(Value::as_u64)
                            .map(|s| Duration::from_secs(s.clamp(1, 3600)))
                            .unwrap_or(self.command_timeout);

                        match shell.run_command(command, timeout).await {
                            Ok(out) => {
                                sink.emit(AgentEvent::ToolResult {
                                    call_id: call_id.to_string(),
                                    ok: out.exit_code == 0,
                                    output: out.output.clone(),
                                    exit_code: Some(out.exit_code),
                                    denied: false,
                                });
                                ChatMessage::tool(
                                    call_id,
                                    tool,
                                    format!("exit code: {}\n{}", out.exit_code, out.output),
                                )
                            }
                            Err(e) => {
                                sink.emit(AgentEvent::ToolResult {
                                    call_id: call_id.to_string(),
                                    ok: false,
                                    output: e.clone(),
                                    exit_code: None,
                                    denied: false,
                                });
                                ChatMessage::tool(
                                    call_id,
                                    tool,
                                    format!("error running the command: {e}"),
                                )
                            }
                        }
                    }
                }
            }
            "terminal_snapshot" => {
                let lines = args
                    .get("lines")
                    .and_then(Value::as_u64)
                    .map(|n| n.clamp(1, 500) as usize)
                    .unwrap_or(80);
                let snapshot = shell.snapshot(lines);
                sink.emit(AgentEvent::ToolCall {
                    call_id: call_id.to_string(),
                    tool: tool.to_string(),
                    command: None,
                    needs_approval: false,
                    blocked: None,
                });
                sink.emit(AgentEvent::ToolResult {
                    call_id: call_id.to_string(),
                    ok: true,
                    output: snapshot.clone(),
                    exit_code: None,
                    denied: false,
                });
                ChatMessage::tool(call_id, tool, snapshot)
            }
            other => ChatMessage::tool(
                call_id,
                other,
                format!(
                    "error: unknown tool `{other}`. Available: run_command, terminal_snapshot."
                ),
            ),
        }
    }
}

/// The tool definitions sent with every request.
pub fn tool_schemas() -> Vec<Value> {
    vec![
        tool_definition(
            "run_command",
            "Run one shell command on the connected host and return its output and exit code. \
             The command runs in the user's own shell, so it sees their working directory and \
             environment.",
            json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "The exact shell command to run" },
                    "timeout_secs": { "type": "integer", "description": "Seconds before the command is interrupted (default 60)" }
                },
                "required": ["command"]
            }),
        ),
        tool_definition(
            "terminal_snapshot",
            "Read the last lines currently displayed in the user's terminal, e.g. to see an \
             error they are asking about without re-running anything.",
            json!({
                "type": "object",
                "properties": {
                    "lines": { "type": "integer", "description": "How many lines to read (default 80, max 500)" }
                }
            }),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// A model that replays a fixed script.
    struct ScriptedModel {
        turns: Mutex<VecDeque<AssistantTurn>>,
    }

    impl ScriptedModel {
        fn new(turns: Vec<AssistantTurn>) -> Self {
            Self {
                turns: Mutex::new(turns.into()),
            }
        }
    }

    impl ChatModel for ScriptedModel {
        fn chat<'a>(&'a self, _messages: &'a [ChatMessage], _tools: &'a [Value]) -> ChatFuture<'a> {
            Box::pin(async move {
                let next = self.turns.lock().unwrap().pop_front();
                Ok((
                    next.unwrap_or_default(),
                    Some(Usage {
                        total_tokens: 7,
                        ..Usage::default()
                    }),
                ))
            })
        }
    }

    /// A shell that records commands and answers from a script.
    struct FakeShell {
        answers: Mutex<VecDeque<Result<CommandOutput, String>>>,
        ran: Mutex<Vec<(String, Duration)>>,
        screen: String,
    }

    impl HostShell for FakeShell {
        fn run_command<'a>(
            &'a self,
            command: &'a str,
            timeout: Duration,
        ) -> Pin<Box<dyn Future<Output = Result<CommandOutput, String>> + Send + 'a>> {
            self.ran
                .lock()
                .unwrap()
                .push((command.to_string(), timeout));
            let answer = self
                .answers
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(CommandOutput {
                    output: String::new(),
                    exit_code: 0,
                }));
            Box::pin(async move { answer })
        }

        fn snapshot(&self, _max_lines: usize) -> String {
            self.screen.clone()
        }
    }

    struct Yes;
    impl Approver for Yes {
        fn approve<'a>(
            &'a self,
            _call: PendingCall,
        ) -> Pin<Box<dyn Future<Output = Decision> + Send + 'a>> {
            Box::pin(async { Decision::AllowOnce })
        }
    }

    struct No;
    impl Approver for No {
        fn approve<'a>(
            &'a self,
            _call: PendingCall,
        ) -> Pin<Box<dyn Future<Output = Decision> + Send + 'a>> {
            Box::pin(async { Decision::Deny })
        }
    }

    #[derive(Default)]
    struct Events(Mutex<Vec<AgentEvent>>);
    impl EventSink for Events {
        fn emit(&self, event: AgentEvent) {
            self.0.lock().unwrap().push(event);
        }
    }
    impl Events {
        fn take(&self) -> Vec<AgentEvent> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }
    }

    fn text(t: &str) -> AssistantTurn {
        AssistantTurn {
            content: Some(t.to_string()),
            tool_calls: Vec::new(),
        }
    }

    fn call(id: &str, name: &str, args: Value) -> AssistantTurn {
        AssistantTurn {
            content: None,
            tool_calls: vec![super::super::message::ToolCall {
                id: id.to_string(),
                kind: "function".to_string(),
                function: super::super::message::FunctionCall {
                    name: name.to_string(),
                    arguments: args.to_string(),
                },
            }],
        }
    }

    fn engine(model: ScriptedModel, approval: ApprovalMode) -> AgentEngine {
        let cfg = AiConfig {
            approval,
            max_tool_rounds: 6,
            command_timeout_secs: 60,
            ..AiConfig::default()
        };
        AgentEngine::new(Arc::new(model), &cfg, "SYSTEM".to_string())
    }

    fn shell() -> FakeShell {
        FakeShell {
            answers: Mutex::new(VecDeque::new()),
            ran: Mutex::new(Vec::new()),
            screen: "$ uptime\n 16:00:00 up 3 days".to_string(),
        }
    }

    #[tokio::test]
    async fn a_read_only_command_runs_without_asking_and_the_answer_follows() {
        let model = ScriptedModel::new(vec![
            call("c1", "run_command", json!({"command": "uptime"})),
            text("Up 3 days."),
        ]);
        let shell = shell();
        shell.answers.lock().unwrap().push_back(Ok(CommandOutput {
            output: " 16:00 up 3 days".into(),
            exit_code: 0,
        }));
        let events = Events::default();
        let mut history = Vec::new();

        engine(model, ApprovalMode::Ask)
            .run_turn(&shell, &Yes, &events, &mut history, "is it up?")
            .await
            .unwrap();

        assert_eq!(shell.ran.lock().unwrap().len(), 1);
        assert_eq!(shell.ran.lock().unwrap()[0].0, "uptime");
        assert_eq!(
            events.take(),
            vec![
                AgentEvent::ToolCall {
                    call_id: "c1".into(),
                    tool: "run_command".into(),
                    command: Some("uptime".into()),
                    needs_approval: false,
                    blocked: None,
                },
                AgentEvent::ToolResult {
                    call_id: "c1".into(),
                    ok: true,
                    output: " 16:00 up 3 days".into(),
                    exit_code: Some(0),
                    denied: false,
                },
                AgentEvent::Text("Up 3 days.".into()),
                AgentEvent::Done {
                    total_tokens: Some(14),
                },
            ]
        );
        // History: user, assistant(tool call), tool, assistant(answer).
        assert_eq!(history.len(), 4);
        assert_eq!(history[2].role, super::super::message::Role::Tool);
        assert_eq!(history[2].tool_call_id.as_deref(), Some("c1"));
    }

    #[tokio::test]
    async fn a_state_changing_command_is_denied_and_never_reaches_the_shell() {
        let model = ScriptedModel::new(vec![
            call(
                "c2",
                "run_command",
                json!({"command": "systemctl restart nginx"}),
            ),
            text("Understood, I won't restart it."),
        ]);
        let shell = shell();
        let events = Events::default();
        let mut history = Vec::new();

        engine(model, ApprovalMode::Ask)
            .run_turn(&shell, &No, &events, &mut history, "restart nginx")
            .await
            .unwrap();

        assert!(shell.ran.lock().unwrap().is_empty(), "denied: no execution");
        let sent = events.take();
        assert!(matches!(
            &sent[0],
            AgentEvent::ToolCall {
                needs_approval: true,
                ..
            }
        ));
        assert!(matches!(
            &sent[1],
            AgentEvent::ToolResult {
                denied: true,
                ok: false,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn a_blocked_command_is_refused_before_any_approval() {
        let model = ScriptedModel::new(vec![
            call("c3", "run_command", json!({"command": "rm -rf /"})),
            text("Refused."),
        ]);
        let shell = shell();
        let events = Events::default();
        let mut history = Vec::new();

        engine(model, ApprovalMode::Auto)
            .run_turn(&shell, &Yes, &events, &mut history, "wipe it")
            .await
            .unwrap();

        assert!(shell.ran.lock().unwrap().is_empty());
        let sent = events.take();
        assert!(matches!(
            &sent[0],
            AgentEvent::ToolCall {
                blocked: Some(_),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn read_only_mode_refuses_a_write_without_asking() {
        let model = ScriptedModel::new(vec![
            call(
                "c4",
                "run_command",
                json!({"command": "apt-get install -y nginx"}),
            ),
            text("Not in read-only mode."),
        ]);
        let shell = shell();
        let events = Events::default();
        let mut history = Vec::new();

        engine(model, ApprovalMode::ReadOnly)
            .run_turn(&shell, &Yes, &events, &mut history, "install nginx")
            .await
            .unwrap();

        assert!(shell.ran.lock().unwrap().is_empty());
        assert!(matches!(
            &events.take()[0],
            AgentEvent::ToolCall {
                blocked: Some(_),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn the_snapshot_tool_reads_the_screen_without_running_anything() {
        let model = ScriptedModel::new(vec![
            call("c5", "terminal_snapshot", json!({"lines": 10})),
            text("I see the uptime."),
        ]);
        let shell = shell();
        let events = Events::default();
        let mut history = Vec::new();

        engine(model, ApprovalMode::Ask)
            .run_turn(
                &shell,
                &Yes,
                &events,
                &mut history,
                "what does my screen say?",
            )
            .await
            .unwrap();

        assert!(shell.ran.lock().unwrap().is_empty());
        let sent = events.take();
        assert!(
            matches!(&sent[1], AgentEvent::ToolResult { output, .. } if output.contains("up 3 days"))
        );
    }

    #[tokio::test]
    async fn an_unknown_tool_goes_back_to_the_model_as_an_error() {
        let model = ScriptedModel::new(vec![call("c6", "upload_file", json!({})), text("Sorry.")]);
        let shell = shell();
        let events = Events::default();
        let mut history = Vec::new();

        engine(model, ApprovalMode::Ask)
            .run_turn(&shell, &Yes, &events, &mut history, "upload x")
            .await
            .unwrap();

        let tool_msg = history
            .iter()
            .find(|m| m.role == super::super::message::Role::Tool)
            .expect("a tool message");
        assert!(tool_msg
            .content
            .as_deref()
            .unwrap()
            .contains("unknown tool"));
        // No card: the panel shows nothing for a tool it does not know.
        assert!(!events
            .take()
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCall { .. })));
    }

    #[tokio::test]
    async fn a_model_that_never_answers_hits_the_round_limit() {
        // Always asks for a command; never concludes.
        let model = ScriptedModel::new(vec![
            call("c7", "run_command", json!({"command": "uptime"})),
            call("c8", "run_command", json!({"command": "uptime"})),
            call("c9", "run_command", json!({"command": "uptime"})),
            call("c10", "run_command", json!({"command": "uptime"})),
        ]);
        let shell = shell();
        let events = Events::default();
        let mut history = Vec::new();

        let mut e = engine(model, ApprovalMode::Ask);
        e.max_tool_rounds = 2;
        let err = e
            .run_turn(&shell, &Yes, &events, &mut history, "loop forever")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("tool rounds"));
    }

    #[tokio::test]
    async fn a_finished_turn_leaves_the_user_message_at_the_front_of_history() {
        let model = ScriptedModel::new(vec![text("hi")]);
        let shell = shell();
        let events = Events::default();
        let mut history = Vec::new();
        engine(model, ApprovalMode::Ask)
            .run_turn(&shell, &Yes, &events, &mut history, "hello")
            .await
            .unwrap();
        assert_eq!(history[0].role, super::super::message::Role::User);
        assert_eq!(history[0].content.as_deref(), Some("hello"));
        // The system prompt is prepended per request, never stored in history.
        assert!(history
            .iter()
            .all(|m| m.role != super::super::message::Role::System));
        assert!(events
            .take()
            .iter()
            .any(|e| matches!(e, AgentEvent::Done { .. })));
    }

    /// A model that streams its answer in two deltas.
    struct ChunkedModel;

    impl ChatModel for ChunkedModel {
        fn chat<'a>(&'a self, _m: &'a [ChatMessage], _t: &'a [Value]) -> ChatFuture<'a> {
            Box::pin(async { unreachable!("the engine streams") })
        }

        fn chat_stream<'a>(
            &'a self,
            _m: &'a [ChatMessage],
            _t: &'a [Value],
            on_text: &'a mut (dyn FnMut(&str) + Send),
        ) -> ChatFuture<'a> {
            Box::pin(async move {
                on_text("Hel");
                on_text("lo");
                Ok((
                    AssistantTurn {
                        content: Some("Hello".to_string()),
                        tool_calls: Vec::new(),
                    },
                    None,
                ))
            })
        }
    }

    #[tokio::test]
    async fn a_streamed_answer_reaches_the_panel_in_chunks() {
        let shell = shell();
        let events = Events::default();
        let mut history = Vec::new();
        let cfg = AiConfig {
            approval: ApprovalMode::Ask,
            ..AiConfig::default()
        };
        let engine = AgentEngine::new(Arc::new(ChunkedModel), &cfg, "SYSTEM".to_string());

        engine
            .run_turn(&shell, &Yes, &events, &mut history, "hi")
            .await
            .unwrap();

        assert_eq!(
            events.take(),
            vec![
                AgentEvent::Text("Hel".into()),
                AgentEvent::Text("lo".into()),
                AgentEvent::Done { total_tokens: None },
            ]
        );
        assert_eq!(history.last().unwrap().content.as_deref(), Some("Hello"));
    }
}
