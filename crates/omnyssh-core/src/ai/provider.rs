//! The OpenAI-compatible chat-completions client.
//!
//! One `POST {base_url}/chat/completions` per round, bearer auth, JSON in and out.
//! No model, no tokenizer, no agent loop: those belong to the server and to the
//! caller. Keeping the client this thin is what makes "use an open model" a
//! configuration change — DeepSeek, Qwen, vLLM, llama.cpp and Ollama's `/v1`
//! bridge all speak this shape.
//!
//! Replies are parsed by [`parse_reply`], a pure function, so every variation
//! (missing `content`, arguments as an object, absent `usage`) is pinned by a
//! test rather than discovered against a live endpoint.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{json, Value};

use super::config::{AiConfig, ReasoningEffort};
use super::message::{AssistantTurn, ChatMessage, FunctionCall, ToolCall, Usage};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_ERROR_BODY: usize = 400;

#[derive(Debug, thiserror::Error)]
pub enum AiError {
    /// The settings do not form a usable request (message is user-facing).
    #[error("{0}")]
    Config(String),
    /// The endpoint could not be reached at all.
    #[error("could not reach the model endpoint: {0}")]
    Transport(String),
    /// The endpoint answered, with an error.
    #[error("the model endpoint returned an error: {0}")]
    Http(String),
    /// The endpoint answered with something that is not a chat reply.
    #[error("the model's reply could not be read: {0}")]
    Protocol(String),
}

pub struct LlmClient {
    http: reqwest::Client,
    url: String,
    api_key: String,
    model: String,
    temperature: f32,
    max_tokens: u32,
    reasoning_effort: ReasoningEffort,
}

impl LlmClient {
    pub fn new(cfg: &AiConfig) -> Result<Self, AiError> {
        cfg.validate().map_err(AiError::Config)?;
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent(concat!("OmnySSH/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| AiError::Transport(e.to_string()))?;
        Ok(Self {
            http,
            url: format!("{}/chat/completions", cfg.base_url_normalized()),
            api_key: cfg.api_key.trim().to_string(),
            model: cfg.model.trim().to_string(),
            temperature: cfg.temperature,
            max_tokens: cfg.max_tokens,
            reasoning_effort: cfg.reasoning_effort,
        })
    }

    /// One round: the model writes an answer, or asks for tools first.
    pub async fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[Value],
    ) -> Result<(AssistantTurn, Option<Usage>), AiError> {
        let body = self.request_body(messages, tools, false);

        let mut request = self.http.post(&self.url).json(&body);
        if !self.api_key.is_empty() {
            request = request.bearer_auth(&self.api_key);
        }

        let response = request
            .send()
            .await
            .map_err(|e| AiError::Transport(e.to_string()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| AiError::Transport(e.to_string()))?;
        if !status.is_success() {
            return Err(AiError::Http(format!(
                "HTTP {} — {}",
                status.as_u16(),
                truncate(&text, MAX_ERROR_BODY)
            )));
        }
        let reply: Value =
            serde_json::from_str(&text).map_err(|e| AiError::Protocol(e.to_string()))?;
        parse_reply(&reply)
    }

    /// One round, streamed: text deltas are handed to `on_text` as they arrive, and
    /// the assembled turn (text + tool calls) is returned at the end. Tool-call
    /// fragments arrive split across events, so they are reassembled by index.
    pub async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[Value],
        on_text: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(AssistantTurn, Option<Usage>), AiError> {
        let body = self.request_body(messages, tools, true);

        let mut request = self.http.post(&self.url).json(&body);
        if !self.api_key.is_empty() {
            request = request.bearer_auth(&self.api_key);
        }

        let mut response = request
            .send()
            .await
            .map_err(|e| AiError::Transport(e.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            let text = response
                .text()
                .await
                .map_err(|e| AiError::Transport(e.to_string()))?;
            return Err(AiError::Http(format!(
                "HTTP {} — {}",
                status.as_u16(),
                truncate(&text, MAX_ERROR_BODY)
            )));
        }

        let mut acc = StreamAccumulator::default();
        let mut pending = String::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| AiError::Transport(e.to_string()))?
        {
            pending.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(newline) = pending.find('\n') {
                let line: String = pending.drain(..=newline).collect();
                if let Some(delta) = sse_payload(&line) {
                    let before = acc.content().len();
                    acc.feed(delta);
                    let grown = &acc.content()[before..];
                    if !grown.is_empty() {
                        on_text(grown);
                    }
                }
            }
        }
        // A provider that ends without a final newline still gets its last event read.
        if let Some(delta) = sse_payload(&pending) {
            let before = acc.content().len();
            acc.feed(delta);
            let grown = &acc.content()[before..];
            if !grown.is_empty() {
                on_text(grown);
            }
        }

        Ok(acc.finish())
    }

    fn request_body(&self, messages: &[ChatMessage], tools: &[Value], stream: bool) -> Value {
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            "temperature": self.temperature,
            "stream": stream,
        });
        if self.max_tokens > 0 {
            body["max_tokens"] = json!(self.max_tokens);
        }
        match self.reasoning_effort {
            ReasoningEffort::Off => {}
            ReasoningEffort::Low => body["reasoning_effort"] = json!("low"),
            ReasoningEffort::Medium => body["reasoning_effort"] = json!("medium"),
            ReasoningEffort::High => body["reasoning_effort"] = json!("high"),
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
            body["tool_choice"] = json!("auto");
        }
        body
    }
}

/// The `data:` payload of one SSE line, or `None` for blank lines, comments and the
/// `[DONE]` sentinel.
fn sse_payload(line: &str) -> Option<&str> {
    let line = line.trim_end_matches(['\r', '\n']);
    let data = line.strip_prefix("data:")?.trim_start();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    Some(data)
}

/// Folds streamed `delta` objects into one [`AssistantTurn`]. Kept separate from the
/// HTTP client so the reassembly of split tool-call fragments is unit-tested.
#[derive(Debug, Default)]
pub struct StreamAccumulator {
    content: String,
    tool_calls: BTreeMap<usize, ToolCall>,
    usage: Option<Usage>,
}

impl StreamAccumulator {
    pub fn content(&self) -> &str {
        &self.content
    }

    /// Fold one `data:` JSON payload in.
    pub fn feed(&mut self, payload: &str) {
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        if let Some(usage) = value.get("usage").and_then(parse_usage) {
            self.usage = Some(usage);
        }
        let Some(delta) = value
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("delta"))
        else {
            return;
        };
        if let Some(text) = delta.get("content").and_then(Value::as_str) {
            self.content.push_str(text);
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let entry = self.tool_calls.entry(index).or_insert_with(|| ToolCall {
                    kind: "function".to_string(),
                    ..ToolCall::default()
                });
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        entry.id = id.to_string();
                    }
                }
                if let Some(function) = call.get("function") {
                    if let Some(name) = function.get("name").and_then(Value::as_str) {
                        entry.function.name.push_str(name);
                    }
                    if let Some(args) = function.get("arguments").and_then(Value::as_str) {
                        entry.function.arguments.push_str(args);
                    }
                }
            }
        }
    }

    pub fn finish(self) -> (AssistantTurn, Option<Usage>) {
        let mut tool_calls = Vec::new();
        for (index, mut call) in self.tool_calls {
            if call.id.is_empty() {
                call.id = format!("call_{index}");
            }
            tool_calls.push(call);
        }
        let content = (!self.content.trim().is_empty()).then_some(self.content);
        (
            AssistantTurn {
                content,
                tool_calls,
            },
            self.usage,
        )
    }
}

/// A tool definition in the shape `tools[]` expects.
pub fn tool_definition(name: &str, description: &str, parameters: Value) -> Value {
    json!({
        "type": "function",
        "function": { "name": name, "description": description, "parameters": parameters }
    })
}

fn parse_usage(usage: &Value) -> Option<Usage> {
    Some(Usage {
        prompt_tokens: usage
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        completion_tokens: usage
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_tokens: usage
            .get("total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    })
}

/// Read `choices[0].message` into our types. Pure.
pub fn parse_reply(reply: &Value) -> Result<(AssistantTurn, Option<Usage>), AiError> {
    let choice = reply
        .get("choices")
        .and_then(|c| c.get(0))
        .ok_or_else(|| AiError::Protocol("no choices in the reply".into()))?;
    let message = choice
        .get("message")
        .ok_or_else(|| AiError::Protocol("no message in the reply".into()))?;

    let content = message
        .get("content")
        .and_then(|c| c.as_str())
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty());

    let mut tool_calls = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(|c| c.as_array()) {
        for (index, call) in calls.iter().enumerate() {
            let function = call
                .get("function")
                .ok_or_else(|| AiError::Protocol("a tool call without a function".into()))?;
            let name = function
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or_default()
                .to_string();
            if name.is_empty() {
                return Err(AiError::Protocol("a tool call without a name".into()));
            }
            // Some servers send `arguments` as a JSON object instead of a string.
            let arguments = match function.get("arguments") {
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
                None => "{}".to_string(),
            };
            let id = call
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{index}"));
            tool_calls.push(ToolCall {
                id,
                kind: "function".to_string(),
                function: FunctionCall { name, arguments },
            });
        }
    }

    if content.is_none() && tool_calls.is_empty() {
        return Err(AiError::Protocol(
            "the reply had neither text nor a tool call".into(),
        ));
    }

    let usage = reply.get("usage").and_then(parse_usage);

    Ok((
        AssistantTurn {
            content,
            tool_calls,
        },
        usage,
    ))
}

/// Cap an error body so a provider's HTML error page cannot flood the UI or log.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_text_reply_parses() {
        let reply = json!({
            "choices": [{ "message": { "role": "assistant", "content": "All fine." } }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 3, "total_tokens": 13 }
        });
        let (turn, usage) = parse_reply(&reply).unwrap();
        assert_eq!(turn.content.as_deref(), Some("All fine."));
        assert!(turn.tool_calls.is_empty());
        assert_eq!(usage.unwrap().total_tokens, 13);
    }

    #[test]
    fn a_tool_call_reply_parses_with_object_arguments() {
        let reply = json!({
            "choices": [{ "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_9",
                    "type": "function",
                    "function": { "name": "run_command", "arguments": { "command": "uptime" } }
                }]
            }}]
        });
        let (turn, usage) = parse_reply(&reply).unwrap();
        assert!(turn.content.is_none());
        assert_eq!(turn.tool_calls.len(), 1);
        let call = &turn.tool_calls[0];
        assert_eq!(call.id, "call_9");
        assert_eq!(call.function.name, "run_command");
        assert!(call.function.arguments.contains("\"uptime\""));
        assert!(usage.is_none());
    }

    #[test]
    fn a_missing_id_gets_a_synthetic_one() {
        let reply = json!({
            "choices": [{ "message": {
                "tool_calls": [{ "function": { "name": "run_command", "arguments": "{}" } }]
            }}]
        });
        let (turn, _) = parse_reply(&reply).unwrap();
        assert_eq!(turn.tool_calls[0].id, "call_0");
    }

    #[test]
    fn an_empty_reply_is_a_protocol_error() {
        let reply = json!({ "choices": [{ "message": { "content": "   " } }] });
        assert!(matches!(parse_reply(&reply), Err(AiError::Protocol(_))));
        assert!(matches!(parse_reply(&json!({})), Err(AiError::Protocol(_))));
    }

    #[test]
    fn a_tool_definition_has_the_expected_shape() {
        let tool = tool_definition(
            "run_command",
            "Run a shell command",
            json!({ "type": "object", "properties": { "command": { "type": "string" } } }),
        );
        assert_eq!(tool["type"], "function");
        assert_eq!(tool["function"]["name"], "run_command");
        assert_eq!(tool["function"]["parameters"]["type"], "object");
    }

    #[test]
    fn a_huge_error_body_is_capped() {
        let long = "x".repeat(2000);
        let cut = truncate(&long, 400);
        assert_eq!(cut.chars().count(), 401); // 400 + the ellipsis
    }

    #[test]
    fn sse_payload_reads_data_lines_only() {
        assert_eq!(sse_payload("data: {\"a\":1}\n"), Some("{\"a\":1}"));
        assert_eq!(sse_payload("data:[DONE]"), None);
        assert_eq!(sse_payload(": keep-alive"), None);
        assert_eq!(sse_payload(""), None);
    }

    #[test]
    fn a_streamed_reply_reassembles_text_and_split_tool_arguments() {
        let mut acc = StreamAccumulator::default();
        // Text arrives in two deltas.
        acc.feed(r#"{"choices":[{"delta":{"content":"Hel"}}]}"#);
        acc.feed(r#"{"choices":[{"delta":{"content":"lo"}}]}"#);
        assert_eq!(acc.content(), "Hello");
        // A tool call whose id/name arrive first and arguments arrive in pieces.
        acc.feed(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_7","function":{"name":"run_command","arguments":"{\"comm"}}]}}]}"#,
        );
        acc.feed(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"and\":\"uptime\"}"}}]}}]}"#,
        );
        acc.feed(
            r#"{"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":2,"total_tokens":7}}"#,
        );

        let (turn, usage) = acc.finish();
        assert_eq!(turn.content.as_deref(), Some("Hello"));
        assert_eq!(turn.tool_calls.len(), 1);
        assert_eq!(turn.tool_calls[0].id, "call_7");
        assert_eq!(turn.tool_calls[0].function.name, "run_command");
        assert_eq!(
            turn.tool_calls[0].function.arguments,
            r#"{"command":"uptime"}"#
        );
        assert_eq!(usage.unwrap().total_tokens, 7);
    }

    #[test]
    fn a_streamed_tool_call_without_an_id_gets_a_synthetic_one() {
        let mut acc = StreamAccumulator::default();
        acc.feed(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":2,"function":{"name":"terminal_snapshot","arguments":"{}"}}]}}]}"#,
        );
        let (turn, _) = acc.finish();
        assert_eq!(turn.tool_calls[0].id, "call_2");
        assert!(turn.content.is_none());
    }

    #[test]
    fn malformed_stream_frames_are_ignored_not_fatal() {
        let mut acc = StreamAccumulator::default();
        acc.feed("not json");
        acc.feed(r#"{"choices":[{"delta":{"content":"ok"}}]}"#);
        assert_eq!(acc.content(), "ok");
    }
}
