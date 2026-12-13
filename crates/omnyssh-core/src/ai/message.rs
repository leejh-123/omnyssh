//! Wire-shaped conversation types, kept 1:1 with the chat-completions schema so a
//! message serialises straight into a request and back out of a reply without a
//! translation layer.
//!
//! `serde` skips the fields a role does not use, which is what providers expect:
//! an assistant message with tool calls carries no `tool_call_id`, a tool result
//! carries one and no `tool_calls`, and so on.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// One function call the model asked for.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FunctionCall {
    /// The tool name, e.g. `run_command`.
    pub name: String,
    /// The arguments, as a JSON string exactly as the model produced it.
    pub arguments: String,
}

/// A tool call as it travels in an assistant message and is echoed back.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolCall {
    /// Provider-assigned id; the tool result echoes it back.
    #[serde(default)]
    pub id: String,
    /// Always `"function"` today; kept on the wire for compatibility.
    #[serde(rename = "type", default = "function_type")]
    pub kind: String,
    #[serde(default)]
    pub function: FunctionCall,
}

fn function_type() -> String {
    "function".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Some providers want the tool name on the result message too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self::text(Role::System, content)
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::text(Role::User, content)
    }

    fn text(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
        }
    }

    /// A plain assistant answer, replayed into the history.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::text(Role::Assistant, content)
    }

    /// The assistant turn that requested tool calls, replayed into the history so
    /// the model sees what it asked for.
    pub fn assistant_with_tools(content: Option<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content,
            tool_calls,
            tool_call_id: None,
            name: None,
        }
    }

    /// The result of one tool call.
    pub fn tool(
        call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: Role::Tool,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.into()),
            name: Some(name.into()),
        }
    }
}

/// What one model round returned.
#[derive(Debug, Clone, Default)]
pub struct AssistantTurn {
    /// The prose answer, when the model wrote one.
    pub content: Option<String>,
    /// The calls it wants run before it can answer.
    pub tool_calls: Vec<ToolCall>,
}

/// Token accounting, when the provider reports it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_message_carries_only_role_and_content() {
        let json = serde_json::to_value(ChatMessage::user("hi")).unwrap();
        assert_eq!(json, serde_json::json!({ "role": "user", "content": "hi" }));
    }

    #[test]
    fn an_assistant_tool_call_round_trips() {
        let msg = ChatMessage::assistant_with_tools(
            None,
            vec![ToolCall {
                id: "call_1".into(),
                kind: "function".into(),
                function: FunctionCall {
                    name: "run_command".into(),
                    arguments: r#"{"command":"uptime"}"#.into(),
                },
            }],
        );
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(json["role"], "assistant");
        assert!(json.get("content").is_none(), "no empty content field");
        assert_eq!(json["tool_calls"][0]["id"], "call_1");
        assert_eq!(json["tool_calls"][0]["type"], "function");
        assert_eq!(json["tool_calls"][0]["function"]["name"], "run_command");
    }

    #[test]
    fn a_tool_result_echoes_the_call_id() {
        let json = serde_json::to_value(ChatMessage::tool("call_1", "run_command", "ok")).unwrap();
        assert_eq!(json["role"], "tool");
        assert_eq!(json["tool_call_id"], "call_1");
        assert_eq!(json["name"], "run_command");
    }

    #[test]
    fn a_reply_without_a_type_field_still_parses() {
        // Some compatible servers omit `type` on tool calls.
        let msg: ToolCall =
            serde_json::from_str(r#"{"id":"c","function":{"name":"f","arguments":"{}"}}"#).unwrap();
        assert_eq!(msg.kind, "function");
    }
}
