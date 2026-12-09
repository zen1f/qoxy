//! 聊天补全：`/v1/chat/completions` 的请求体、响应体、流式 chunk、SSE 编码与 service 契约

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use async_trait::async_trait;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use futures_util::Stream;
use pin_project_lite::pin_project;
use serde::{Deserialize, Serialize};
use tracing::Span;

use crate::ApiError;

/// SSE 流结束标记
pub const DONE: &str = "[DONE]";

/// 聊天补全 chunk 流（`stream=true` 时使用，保留 `Result` 以支持建流后上游错误转 SSE error 帧）
pub type ChunkStream = Pin<Box<dyn Stream<Item = Result<ChatCompletionChunk, ApiError>> + Send>>;

/// 流式附加选项
#[derive(Debug, Clone, Default, Deserialize)]
pub struct StreamOptions {
    /// 是否在流尾附带用量统计
    #[serde(default)]
    pub include_usage: bool,
}

/// 停止词参数（支持单字符串或数组）
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum StopSequences {
    /// 单个停止词
    Single(String),
    /// 多个停止词
    Multiple(Vec<String>),
}

/// 图片地址描述
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageUrl {
    /// 图片 URL 或 base64 Data URI
    pub url: String,
    /// 可选清晰度等级
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// 多模态消息内容块
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    /// 文本块
    Text {
        /// 文本正文
        text: String,
    },
    /// 图片 URL 块
    ImageUrl {
        /// 图片地址信息
        image_url: ImageUrl,
    },
}

/// 消息内容（纯文本或分块数组）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    /// 纯文本
    Text(String),
    /// 多模态内容块数组
    Parts(Vec<ContentPart>),
}

/// 工具调用函数名与 JSON 参数
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionCall {
    /// 函数名
    pub name: String,
    /// JSON 参数字符串
    pub arguments: String,
}

/// 完整工具调用条目
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// 工具调用标识
    pub id: String,
    /// 工具类型（固定 `"function"`）
    #[serde(rename = "type", default = "default_function_type")]
    pub kind: String,
    /// OpenAI Responses 可选 `call_id`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// 函数名与参数
    pub function: FunctionCall,
}

/// 系统 / developer 消息
#[derive(Debug, Clone, Deserialize)]
pub struct SystemMessage {
    /// 可选参与者名称
    #[serde(default)]
    pub name: Option<String>,
    /// 文本或分块内容
    pub content: MessageContent,
}

/// 用户消息
#[derive(Debug, Clone, Deserialize)]
pub struct UserMessage {
    /// 可选参与者名称
    #[serde(default)]
    pub name: Option<String>,
    /// 文本或多模态分块内容
    pub content: MessageContent,
}

/// 助手历史消息（请求输入）
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AssistantMessage {
    /// 可选参与者名称
    #[serde(default)]
    pub name: Option<String>,
    /// 正文内容
    #[serde(default)]
    pub content: Option<MessageContent>,
    /// 工具调用列表
    #[serde(default)]
    pub tool_calls: Option<Vec<ToolCall>>,

    /// OpenAI Responses `reasoning_item`
    #[serde(default)]
    pub reasoning_item: Option<serde_json::Value>,
    /// 原生思考内容
    #[serde(default)]
    pub reasoning_content: Option<String>,
    /// Anthropic 思考签名
    #[serde(default)]
    pub reasoning_content_signature: Option<String>,
}

/// 工具调用返回消息
#[derive(Debug, Clone, Deserialize)]
pub struct ToolMessage {
    /// 可选 Responses `call_id`
    #[serde(default)]
    pub call_id: Option<String>,
    /// 工具输出内容
    pub content: MessageContent,
    /// 工具调用是否失败
    #[serde(default)]
    pub is_error: Option<bool>,
    /// 对应的工具调用标识
    pub tool_call_id: String,
}

/// 请求消息（按 `role` 判别）
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum RequestMessage {
    /// 系统提示消息
    System(SystemMessage),
    /// 开发者提示消息
    Developer(SystemMessage),
    /// 用户消息
    User(UserMessage),
    /// 助手历史消息（宽松兼容 `reasoning_content` / `reasoning_content_signature` / `reasoning_item` / `tool_calls`）
    Assistant(AssistantMessage),
    /// 工具返回消息
    Tool(ToolMessage),
}

/// `POST /v1/chat/completions` 请求体（宽松反序列化，未知字段忽略）
#[derive(Debug, Clone, Deserialize)]
pub struct ChatCompletionRequest {
    /// 目标模型名或别名
    pub model: String,
    /// 是否启用 SSE 流式输出；缺省视为 `false`
    #[serde(default)]
    pub stream: Option<bool>,
    /// 对话消息历史
    pub messages: Vec<RequestMessage>,

    /// 停止词（字符串或字符串数组）
    #[serde(default)]
    pub stop: Option<StopSequences>,
    /// Top-P 核采样
    #[serde(default)]
    pub top_p: Option<f64>,
    /// 最大输出 token 数（兼容旧参数）
    #[serde(default)]
    pub max_tokens: Option<u32>,
    /// 采样温度
    #[serde(default)]
    pub temperature: Option<f64>,
    /// 最大输出 token 数（OpenAI 新参数）
    #[serde(default)]
    pub max_completion_tokens: Option<u32>,

    /// 工具定义列表
    #[serde(default)]
    pub tools: Option<Vec<serde_json::Value>>,
    /// 工具选择策略
    #[serde(default)]
    pub tool_choice: Option<serde_json::Value>,
    /// 流式扩展选项
    #[serde(default)]
    pub stream_options: Option<StreamOptions>,
    /// OpenAI 标准 Prompt Cache 亲和键（可用于稳定粘性会话派生）
    #[serde(default)]
    pub prompt_cache_key: Option<String>,
    /// 思考强度档位
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

/// 输入 token 明细
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PromptTokensDetails {
    /// Prompt Cache 命中 token 数
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
}

/// 输出 token 明细
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CompletionTokensDetails {
    /// 推理思考 token 数
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

/// Token 用量统计（支持可选 `prompt_tokens_details` 与 `completion_tokens_details`）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// 总 token 数
    pub total_tokens: u64,
    /// 输入 token 数
    pub prompt_tokens: u64,
    /// 输出 token 数
    pub completion_tokens: u64,

    /// 输入明细（含缓存命中）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_tokens_details: Option<PromptTokensDetails>,
    /// 输出明细（含思考 token 数）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens_details: Option<CompletionTokensDetails>,
}

/// 非流式助手完整响应消息
#[derive(Debug, Clone, Default, Serialize)]
pub struct ResponseMessage {
    /// 角色标识（固定 `"assistant"`）
    pub role: &'static str,
    /// 正文内容
    pub content: Option<String>,
    /// 工具调用列表
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,

    /// OpenAI Responses `reasoning_item`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_item: Option<serde_json::Value>,
    /// 原生思考内容
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    /// Anthropic 思考签名
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content_signature: Option<String>,
}

/// 非流式响应候选项
#[derive(Debug, Clone, Serialize)]
pub struct Choice {
    /// 候选索引
    pub index: u32,
    /// 完整助手响应消息
    pub message: ResponseMessage,
    /// 结束原因
    pub finish_reason: Option<String>,
}

/// 非流式对话补全完整响应
#[derive(Debug, Clone, Serialize)]
pub struct ChatCompletion {
    /// 补全响应唯一标识
    pub id: String,
    /// 响应模型名称
    pub model: String,
    /// 固定 `"chat.completion"`
    pub object: &'static str,
    /// 创建时间戳（Unix 秒）
    pub created: i64,

    /// 可选用量统计
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// 候选结果列表
    pub choices: Vec<Choice>,
}

/// 流式工具函数增量
#[derive(Debug, Clone, Serialize)]
pub struct FunctionCallChunk {
    /// 函数名片段
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 参数 JSON 片段
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

/// 流式工具调用增量
#[derive(Debug, Clone, Serialize)]
pub struct ToolCallChunk {
    /// 工具调用标识
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// 工具类型
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// 槽位索引
    pub index: u32,
    /// 函数名与参数增量
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<FunctionCallChunk>,
}

/// 流式增量载荷
#[derive(Debug, Clone, Default, Serialize)]
pub struct StreamDelta {
    /// 角色标识（首块携带 `"assistant"`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<&'static str>,
    /// 正文文本增量
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// 工具调用增量列表
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallChunk>>,
    /// 思考文本增量
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
}

/// 流式响应候选项
#[derive(Debug, Clone, Serialize)]
pub struct ChunkChoice {
    /// 候选索引
    pub index: u32,
    /// 增量内容
    pub delta: StreamDelta,
    /// 结束原因
    pub finish_reason: Option<String>,
}

/// 流式对话补全分块
#[derive(Debug, Clone, Serialize)]
pub struct ChatCompletionChunk {
    /// 补全响应唯一标识
    pub id: String,
    /// 响应模型名称
    pub model: String,
    /// 固定 `"chat.completion.chunk"`
    pub object: &'static str,
    /// 创建时间戳（Unix 秒）
    pub created: i64,

    /// 可选用量统计
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// 增量候选项列表
    pub choices: Vec<ChunkChoice>,
}

/// service 返回：流式或非流式二选一
pub enum ChatResponse {
    /// 流式分块输出
    Stream(ChunkStream),
    /// 非流式完整响应体
    Full(ChatCompletion),
}

/// `/v1/chat/completions` 业务服务契约
#[async_trait]
pub trait ChatService: Send + Sync + 'static {
    /// 处理单次对话补全请求，根据 `req.stream` 返回流式或非流式响应
    async fn chat_completions(&self, headers: HeaderMap, req: ChatCompletionRequest) -> Result<ChatResponse, ApiError>;
}

pin_project! {
    /// 将分块流编码为 OpenAI SSE 事件，绑定请求级 `tracing::Span` 并在正常结束时追加 `[DONE]`
    struct ChatSseStream<S> {
        span: Span,
        #[pin]
        inner: S,
        done_sent: bool,
    }
}

impl<S> Stream for ChatSseStream<S>
where
    S: Stream<Item = Result<ChatCompletionChunk, ApiError>>,
{
    type Item = Result<SseEvent, Infallible>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.project();
        if *this.done_sent {
            return Poll::Ready(None);
        }

        let _enter = this.span.enter();
        match this.inner.poll_next(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Ok(chunk))) => Poll::Ready(Some(Ok(SseEvent::default().data(chunk.to_sse_data())))),
            Poll::Ready(Some(Err(err))) => {
                tracing::warn!(error = %err, "error emitted during chat completion stream");
                *this.done_sent = true;
                Poll::Ready(Some(Ok(SseEvent::default().data(err.to_error_json()))))
            }
            Poll::Ready(None) => {
                *this.done_sent = true;
                Poll::Ready(Some(Ok(SseEvent::default().data(DONE))))
            }
        }
    }
}

impl ChatCompletionChunk {
    /// 编码为 SSE `data` 载荷（纯 JSON 字符串）
    pub fn to_sse_data(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|err| {
            tracing::error!(error = %err, "failed to serialize chat completion chunk");
            r#"{"error":{"message":"serialization failed","type":"internal_error","code":null}}"#.to_string()
        })
    }
}

impl MessageContent {
    /// 提取所有文本块的拼接字符串
    pub fn as_text(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Text { text } => Some(text.as_str()),
                    ContentPart::ImageUrl { .. } => None,
                })
                .collect(),
        }
    }
}

impl From<StopSequences> for Vec<String> {
    fn from(stop: StopSequences) -> Self {
        match stop {
            StopSequences::Single(s) => vec![s],
            StopSequences::Multiple(list) => list,
        }
    }
}

fn default_function_type() -> String {
    "function".to_string()
}

pub(crate) async fn create_chat_completion<S: ChatService + ?Sized>(
    State(svc): State<Arc<S>>,
    writer: Option<axum::Extension<Arc<qoxy_debug::TraceWriter>>>,
    headers: HeaderMap,
    raw_body: bytes::Bytes,
) -> Response {
    if let Some(axum::Extension(ref w)) = writer
        && w.enabled()
    {
        let headers_text = headers.iter().map(|(k, v)| format!("{}: {}", k, v.to_str().unwrap_or("<binary>"))).collect::<Vec<_>>().join("\n");
        w.write_file("openai-request-headers.txt", headers_text.as_bytes());
        w.write_file("openai-request-body.json", &raw_body);
    }

    let req: ChatCompletionRequest = match serde_json::from_slice(&raw_body) {
        Ok(r) => r,
        Err(err) => return ApiError::BadRequest(err.to_string()).into_response(),
    };

    match svc.chat_completions(headers, req).await {
        Ok(ChatResponse::Full(completion)) => Json(completion).into_response(),
        Ok(ChatResponse::Stream(stream)) => {
            let sse_stream = ChatSseStream {
                inner: stream,
                span: Span::current(),
                done_sent: false,
            };
            Sse::new(sse_stream).keep_alive(KeepAlive::default()).into_response()
        }
        Err(err) => err.into_response(),
    }
}

/// 注册 `/v1/chat/completions` 路由
pub fn register<S: ChatService + ?Sized>(router: Router, svc: Arc<S>) -> Router {
    let path = format!("{}/chat/completions", crate::BASE_PATH);
    let routes = Router::new().route(&path, axum::routing::post(create_chat_completion::<S>)).with_state(svc);
    router.merge(routes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deserialize_multimodal_prompt_cache_key_and_assistant_reasoning() {
        let raw = r#"{
            "model": "ultimate",
            "stream": true,
            "reasoning_effort": "high",
            "prompt_cache_key": "cache-key-42",
            "messages": [
                {"role": "developer", "content": "follow rules"},
                {"role": "user", "content": [{"type": "text", "text": "describe"}, {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAA"}}]},
                {"role": "assistant", "content": null, "reasoning_content": "thought", "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "read", "arguments": "{}"}}]},
                {"role": "tool", "tool_call_id": "call_1", "content": "ok"}
            ]
        }"#;

        let req: ChatCompletionRequest = serde_json::from_str(raw).unwrap();
        assert_eq!(req.model, "ultimate");
        assert_eq!(req.stream, Some(true));
        assert_eq!(req.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(req.prompt_cache_key.as_deref(), Some("cache-key-42"));
        assert_eq!(req.messages.len(), 4);
        assert!(matches!(&req.messages[0], RequestMessage::Developer(_)));
        assert!(matches!(&req.messages[1], RequestMessage::User(u) if matches!(&u.content, MessageContent::Parts(p) if p.len() == 2)));
        assert!(matches!(&req.messages[2], RequestMessage::Assistant(a) if a.reasoning_content.as_deref() == Some("thought")));
        assert!(matches!(&req.messages[3], RequestMessage::Tool(t) if t.tool_call_id == "call_1"));
    }

    #[test]
    fn test_usage_serializes_optional_details() {
        let usage = Usage {
            prompt_tokens: 100,
            completion_tokens: 50,
            total_tokens: 150,
            prompt_tokens_details: Some(PromptTokensDetails { cached_tokens: Some(64) }),
            completion_tokens_details: Some(CompletionTokensDetails { reasoning_tokens: Some(20) }),
        };
        let val = serde_json::to_value(&usage).unwrap();
        assert_eq!(val["prompt_tokens_details"]["cached_tokens"], 64);
        assert_eq!(val["completion_tokens_details"]["reasoning_tokens"], 20);
    }
}
