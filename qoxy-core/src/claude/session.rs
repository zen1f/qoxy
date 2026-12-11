//! Claude 单次请求会话句柄（[`ClaudeSession`]）与响应流归还封装（[`ClaudeChatStream`]）

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use async_trait::async_trait;
use futures_util::Stream;
use qoxy_provider as provider;

use super::pool::{ClaudePool, Route, Session as PoolSession, detect_stream};
use crate::session::{ChatSession, Session};

const UNSUPPORTED_ROOT_SCHEMA_KEYWORDS: [&str; 4] = ["oneOf", "anyOf", "allOf", "not"];

/// 实体 ClaudeChatStream（私有）：包装上游事件流，流结束或 Drop 时把独占的 Claude 会话归还至 [`ClaudePool`]
struct ClaudeChatStream {
    pool: Arc<ClaudePool>,
    inner: provider::ChatStream,
    session: Option<PoolSession>,
    upstream_model: provider::Model,
}

/// 实体 ClaudeSession（私有）：独占单个 Claude 会话，负责首段流路由识别、失效重放与响应流归还绑定
pub(super) struct ClaudeSession {
    pool: Arc<ClaudePool>,
    session: PoolSession,
}

impl ClaudeSession {
    pub(super) fn new(pool: Arc<ClaudePool>, session: PoolSession) -> Self {
        Self { pool, session }
    }
}

#[async_trait]
impl Session for ClaudeSession {
    fn id(&self) -> &str {
        self.session.id()
    }

    async fn stream_chat(self: Box<Self>, mut req: provider::ChatRequest) -> Result<provider::ChatStream, provider::ProviderError> {
        normalize_tool_schemas(&mut req.tools);

        let upstream_model = req.model.clone();
        let initial_stream = ChatSession::from(&self.session).send(req.clone()).await?;
        match detect_stream(initial_stream).await? {
            Route::Unknown(stream) => {
                tracing::warn!(session_id = %self.session.id(), "claude stream ended without a response id");
                return Ok(Box::pin(ClaudeChatStream::new(stream, self.pool, self.session, upstream_model)));
            }
            Route::Claude(stream) => {
                return Ok(Box::pin(ClaudeChatStream::new(stream, self.pool, self.session, upstream_model)));
            }
            Route::OpenAi(_) => {
                tracing::warn!(session_id = %self.session.id(), "claude session routed to OpenAI; discarding and replaying once");
            }
        }

        let old_id = self.session.id().to_owned();
        let replacement = self.pool.open_claude_session(&upstream_model).await?;
        let replay_stream = ChatSession::from(&replacement).send(req).await?;

        match detect_stream(replay_stream).await? {
            Route::Claude(stream) => {
                tracing::info!(old_session_id = %old_id, new_session_id = %replacement.id(), "replayed request on new claude session");
                Ok(Box::pin(ClaudeChatStream::new(stream, self.pool, replacement, upstream_model)))
            }
            Route::OpenAi(_) => {
                tracing::error!(session_id = %replacement.id(), "claude replay still routed to OpenAI");
                Err(provider::ProviderError::InvalidResponse("claude replay still routed to OpenAI channel".to_string()))
            }
            Route::Unknown(stream) => {
                tracing::warn!(session_id = %replacement.id(), "claude stream ended without a response id");
                Ok(Box::pin(ClaudeChatStream::new(stream, self.pool, replacement, upstream_model)))
            }
        }
    }
}

impl ClaudeChatStream {
    fn new(inner: provider::ChatStream, pool: Arc<ClaudePool>, session: PoolSession, upstream_model: provider::Model) -> Self {
        Self {
            pool,
            inner,
            upstream_model,
            session: Some(session),
        }
    }
}

impl Stream for ClaudeChatStream {
    type Item = Result<provider::ChatEvent, provider::ProviderError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let next = this.inner.as_mut().poll_next(cx);
        if matches!(next, Poll::Ready(None))
            && let Some(session) = this.session.take()
        {
            this.pool.return_session(session, this.upstream_model.clone());
        }
        next
    }
}

impl Drop for ClaudeChatStream {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            self.pool.return_session(session, self.upstream_model.clone());
        }
    }
}

/// 展平工具顶层 `oneOf` / `anyOf` / `allOf` / `not` 以兼容 Claude `input_schema` 校验，并将移除的分支约束追加到 `description`
fn normalize_tool_schemas(tools: &mut [serde_json::Value]) {
    for tool in tools {
        normalize_tool_schema(tool);
    }
}

fn normalize_tool_schema(tool: &mut serde_json::Value) {
    let Some(function) = tool.get_mut("function").and_then(serde_json::Value::as_object_mut) else {
        return;
    };
    let Some(schema) = function.get_mut("parameters").and_then(serde_json::Value::as_object_mut) else {
        return;
    };
    if !UNSUPPORTED_ROOT_SCHEMA_KEYWORDS.iter().any(|k| schema.contains_key(*k)) {
        return;
    }

    let mut properties = take_object_map(schema, "properties");
    let mut required = take_string_array(schema, "required");
    let mut constraints = Vec::new();

    if let Some(serde_json::Value::Array(branches)) = schema.remove("allOf") {
        merge_branch_properties(&branches, &mut properties);
        extend_unique(&mut required, collect_required_union(&branches));
    }

    for keyword in ["oneOf", "anyOf"] {
        let Some(serde_json::Value::Array(branches)) = schema.remove(keyword) else {
            continue;
        };

        merge_branch_properties(&branches, &mut properties);
        extend_unique(&mut required, collect_required_intersection(&branches));

        if let Some(line) = format_branch_constraint(keyword, &branches) {
            constraints.push(line);
        }
    }

    schema.remove("not");
    schema.entry("type").or_insert_with(|| serde_json::Value::String("object".to_owned()));
    schema.insert("properties".to_owned(), serde_json::Value::Object(properties));
    if !required.is_empty() {
        let required_values = required.into_iter().map(serde_json::Value::String).collect();
        schema.insert("required".to_owned(), serde_json::Value::Array(required_values));
    }

    append_schema_constraints(function, &constraints);
}

fn take_object_map(schema: &mut serde_json::Map<String, serde_json::Value>, key: &str) -> serde_json::Map<String, serde_json::Value> {
    match schema.remove(key) {
        Some(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    }
}

fn take_string_array(schema: &mut serde_json::Map<String, serde_json::Value>, key: &str) -> Vec<String> {
    let Some(serde_json::Value::Array(values)) = schema.remove(key) else {
        return Vec::new();
    };

    values.into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

fn branch_required_fields(branch: &serde_json::Value) -> Vec<String> {
    let Some(values) = branch.get("required").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };

    values.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

fn merge_branch_properties(branches: &[serde_json::Value], target: &mut serde_json::Map<String, serde_json::Value>) {
    for branch in branches {
        let Some(props) = branch.get("properties").and_then(serde_json::Value::as_object) else {
            continue;
        };

        for (name, field_schema) in props {
            target.entry(name.clone()).or_insert_with(|| field_schema.clone());
        }
    }
}

fn collect_required_union(branches: &[serde_json::Value]) -> Vec<String> {
    let mut union = Vec::new();
    for branch in branches {
        extend_unique(&mut union, branch_required_fields(branch));
    }
    union
}

fn collect_required_intersection(branches: &[serde_json::Value]) -> Vec<String> {
    let Some((first, rest)) = branches.split_first() else {
        return Vec::new();
    };

    let mut common = branch_required_fields(first);
    for branch in rest {
        let fields = branch_required_fields(branch);
        common.retain(|name| fields.iter().any(|candidate| candidate == name));
        if common.is_empty() {
            break;
        }
    }
    common
}

fn format_branch_constraint(keyword: &str, branches: &[serde_json::Value]) -> Option<String> {
    let mut labels = Vec::new();
    for branch in branches {
        let required = branch_required_fields(branch);
        if !required.is_empty() {
            labels.push(format!("[{}]", required.join(", ")));
            continue;
        }

        let Some(props) = branch.get("properties").and_then(serde_json::Value::as_object) else {
            continue;
        };
        if props.is_empty() {
            continue;
        }

        let prop_names: Vec<&str> = props.keys().map(String::as_str).collect();
        labels.push(format!("[{}]", prop_names.join(", ")));
    }

    if labels.is_empty() {
        return None;
    }

    Some(format!("Parameter constraint ({keyword}): {}", labels.join(" | ")))
}

fn append_schema_constraints(function: &mut serde_json::Map<String, serde_json::Value>, constraints: &[String]) {
    if constraints.is_empty() {
        return;
    }

    let suffix = constraints.join("\n");
    let existing = function.get("description").and_then(serde_json::Value::as_str).unwrap_or("");
    let updated = if existing.is_empty() { suffix } else { format!("{existing}\n{suffix}") };
    function.insert("description".to_owned(), serde_json::Value::String(updated));
}

fn extend_unique(target: &mut Vec<String>, fields: Vec<String>) {
    for field in fields {
        if !target.contains(&field) {
            target.push(field);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_tool_schemas_flattens_root_combinators_and_preserves_nested_ones() {
        let mut tools = vec![
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "computer_click",
                    "description": "Click screen",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "target": {
                                "oneOf": [
                                    {"type": "object", "properties": {"scope": {"const": "screen"}}},
                                    {"type": "object", "properties": {"scope": {"const": "app"}}}
                                ]
                            }
                        },
                        "required": ["target"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "computer_resolve_app",
                    "description": "Resolve one macOS app.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "pid": {"type": "integer"},
                            "bundle_id": {"type": "string"},
                            "app_path": {"type": "string"},
                            "app_name": {"type": "string"}
                        },
                        "oneOf": [
                            {"required": ["pid"]},
                            {"required": ["bundle_id"]},
                            {"required": ["app_path"]},
                            {"required": ["app_name"]}
                        ]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "lookup",
                    "description": "",
                    "parameters": {
                        "anyOf": [
                            {"type": "object", "properties": {"id": {"type": "string"}, "email": {"type": "string"}}, "required": ["id", "email"]},
                            {"type": "object", "properties": {"id": {"type": "string"}, "phone": {"type": "string"}}, "required": ["id", "phone"]}
                        ]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "update",
                    "description": "Update item",
                    "parameters": {
                        "allOf": [
                            {"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"]},
                            {"type": "object", "properties": {"b": {"type": "integer"}}, "required": ["b"]}
                        ],
                        "not": {"required": ["forbidden"]}
                    }
                }
            }),
        ];

        normalize_tool_schemas(&mut tools);

        assert_eq!(tools[0]["function"]["description"], "Click screen");
        assert!(tools[0]["function"]["parameters"]["properties"]["target"].get("oneOf").is_some());

        assert_eq!(tools[1]["function"]["description"], "Resolve one macOS app.\nParameter constraint (oneOf): [pid] | [bundle_id] | [app_path] | [app_name]");
        assert!(tools[1]["function"]["parameters"].get("oneOf").is_none());
        assert!(tools[1]["function"]["parameters"].get("required").is_none());
        assert_eq!(tools[1]["function"]["parameters"]["type"], "object");
        assert!(tools[1]["function"]["parameters"]["properties"].get("pid").is_some());
        assert!(tools[1]["function"]["parameters"]["properties"].get("app_name").is_some());

        assert_eq!(tools[2]["function"]["description"], "Parameter constraint (anyOf): [id, email] | [id, phone]");
        assert_eq!(tools[2]["function"]["parameters"]["type"], "object");
        assert_eq!(tools[2]["function"]["parameters"]["required"], serde_json::json!(["id"]));
        assert!(tools[2]["function"]["parameters"]["properties"].get("email").is_some());
        assert!(tools[2]["function"]["parameters"]["properties"].get("phone").is_some());

        assert_eq!(tools[3]["function"]["description"], "Update item");
        assert!(tools[3]["function"]["parameters"].get("allOf").is_none());
        assert!(tools[3]["function"]["parameters"].get("not").is_none());
        assert_eq!(tools[3]["function"]["parameters"]["required"], serde_json::json!(["a", "b"]));
        assert!(tools[3]["function"]["parameters"]["properties"].get("a").is_some());
        assert!(tools[3]["function"]["parameters"]["properties"].get("b").is_some());
    }
}
