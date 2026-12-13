//! 消息接口：`/v1/messages` 与 `/v1/messages/count_tokens` 的请求体、响应体、流式事件、SSE 编码与 service 契约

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

/// 流式消息事件流（`stream=true` 时使用，保留 `Result` 以支持建流后上游错误转 SSE `error` 帧）
pub type EventStream = Pin<Box<dyn Stream<Item = Result<MessageEvent, ApiError>> + Send>>;

/// 对话消息角色
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    /// 用户轮次
    User,
    /// 助手轮次
    Assistant,
}

/// 系统提示内容块
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SystemBlock {
    /// 文本系统提示块
    Text {
        /// 提示文本
        text: String,
    },
    /// 未知系统块类型（前向兼容忽略）
    #[serde(other)]
    Unknown,
}

/// 系统提示参数（支持单字符串或块数组）
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum SystemPrompt {
    /// 纯文本系统提示
    Text(String),
    /// 结构化系统提示块数组
    Blocks(Vec<SystemBlock>),
}

/// 图片来源描述
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageSource {
    /// Base64 编码图片数据
    Base64 {
        /// Base64 编码正文
        #[serde(rename = "data")]
        encoded: String,
        /// MIME 类型（如 `image/png`、`image/jpeg`）
        media_type: String,
    },
    /// 远程图片 URL
    Url {
        /// 图片地址
        url: String,
    },
    /// 未知图片来源（如 `file`，前向兼容）
    #[serde(other)]
    Unknown,
}

/// 工具结果内容块
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolResultBlock {
    /// 文本结果块
    Text {
        /// 文本正文
        text: String,
    },
    /// 图片结果块
    Image {
        /// 图片来源
        source: ImageSource,
    },
    /// 未知工具结果块类型（前向兼容忽略）
    #[serde(other)]
    Unknown,
}

/// 工具结果内容（纯文本或分块数组）
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ToolResultContent {
    /// 纯文本结果
    Text(String),
    /// 分块结果数组
    Blocks(Vec<ToolResultBlock>),
}

/// 输入消息内容块
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputBlock {
    /// 文本块
    Text {
        /// 文本正文
        text: String,
    },
    /// 图片块
    Image {
        /// 图片来源
        source: ImageSource,
    },
    /// 历史思考块
    Thinking {
        /// 思考正文
        thinking: String,
        /// 思考校验签名
        #[serde(default)]
        signature: Option<String>,
    },
    /// 加密脱敏思考块
    RedactedThinking {
        /// 不透明加密载荷
        #[serde(rename = "data", default)]
        payload: String,
    },
    /// 助手发出的工具调用块
    ToolUse {
        /// 工具调用标识
        id: String,
        /// 工具名称
        name: String,
        /// 工具入参 JSON
        input: serde_json::Value,
    },
    /// 用户回传的工具执行结果块
    ToolResult {
        /// 结果内容
        #[serde(default)]
        content: Option<ToolResultContent>,
        /// 工具执行是否失败
        #[serde(default)]
        is_error: Option<bool>,
        /// 对应的工具调用标识
        tool_use_id: String,
    },
    /// 未知内容块类型（如 `document`、服务端工具块，前向兼容忽略）
    #[serde(other)]
    Unknown,
}

/// 输入消息内容（纯文本或内容块数组）
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum InputContent {
    /// 纯文本内容
    Text(String),
    /// 内容块数组
    Blocks(Vec<InputBlock>),
}

/// 单条输入对话消息
#[derive(Debug, Clone, Deserialize)]
pub struct InputMessage {
    /// 发言角色
    pub role: MessageRole,
    /// 消息内容
    pub content: InputContent,
}

/// 工具定义（兼容自定义工具与无 `input_schema` 的内置工具）
#[derive(Debug, Clone, Deserialize)]
pub struct ToolDefinition {
    /// 工具名称
    #[serde(default)]
    pub name: String,
    /// 工具说明
    #[serde(default)]
    pub description: Option<String>,
    /// 入参 JSON Schema
    #[serde(default)]
    pub input_schema: Option<serde_json::Value>,
}

/// 工具选择策略
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolChoice {
    /// 由模型自主决定是否调用工具
    Auto,
    /// 要求模型至少调用一个工具
    Any,
    /// 禁止模型调用工具
    None,
    /// 强制调用指定名称的工具
    Tool {
        /// 目标工具名称
        name: String,
    },
}

/// 思考推理配置
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThinkingConfig {
    /// 显式开启思考（可附带 token 预算）
    Enabled {
        /// 思考 token 预算上限
        #[serde(default)]
        budget_tokens: Option<u32>,
    },
    /// 自适应思考
    Adaptive,
    /// 工具调用间思考
    BetweenTools,
    /// 关闭思考
    Disabled,
    /// 未知思考模式（前向兼容）
    #[serde(other)]
    Unknown,
}

/// 输出行为配置
#[derive(Debug, Clone, Default, Deserialize)]
pub struct OutputConfig {
    /// 思考与输出投入档位（如 `low`、`medium`、`high`、`xhigh`、`max`）
    #[serde(default)]
    pub effort: Option<String>,
}

/// 请求元数据
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Metadata {
    /// 外部用户标识
    #[serde(default)]
    pub user_id: Option<String>,
}

/// `POST /v1/messages` 请求体（宽松反序列化，未知字段忽略）
#[derive(Debug, Clone, Deserialize)]
pub struct MessageRequest {
    /// 目标模型名或别名
    pub model: String,
    /// 是否启用 SSE 流式输出；缺省视为 `false`
    #[serde(default)]
    pub stream: Option<bool>,
    /// 可选系统提示
    #[serde(default)]
    pub system: Option<SystemPrompt>,
    /// 对话消息历史
    pub messages: Vec<InputMessage>,

    /// Top-P 核采样
    #[serde(default)]
    pub top_p: Option<f64>,
    /// 最大输出 token 数
    #[serde(default)]
    pub max_tokens: Option<u32>,
    /// 采样温度
    #[serde(default)]
    pub temperature: Option<f64>,
    /// 自定义停止序列列表
    #[serde(default)]
    pub stop_sequences: Option<Vec<String>>,

    /// 可用工具定义列表
    #[serde(default)]
    pub tools: Option<Vec<ToolDefinition>>,
    /// 请求元数据
    #[serde(default)]
    pub metadata: Option<Metadata>,
    /// 思考推理配置
    #[serde(default)]
    pub thinking: Option<ThinkingConfig>,
    /// 工具选择策略
    #[serde(default)]
    pub tool_choice: Option<ToolChoice>,
    /// 输出行为配置
    #[serde(default)]
    pub output_config: Option<OutputConfig>,
}

/// `POST /v1/messages/count_tokens` 请求体（宽松反序列化，未知字段忽略）
#[derive(Debug, Clone, Deserialize)]
pub struct TokenCountRequest {
    /// 目标模型名或别名
    pub model: String,
    /// 可选系统提示
    #[serde(default)]
    pub system: Option<SystemPrompt>,
    /// 待估算对话消息历史
    pub messages: Vec<InputMessage>,

    /// 可用工具定义列表
    #[serde(default)]
    pub tools: Option<Vec<ToolDefinition>>,
    /// 思考推理配置
    #[serde(default)]
    pub thinking: Option<ThinkingConfig>,
    /// 工具选择策略
    #[serde(default)]
    pub tool_choice: Option<ToolChoice>,
    /// 输出行为配置
    #[serde(default)]
    pub output_config: Option<OutputConfig>,
}

/// 生成停止原因
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// 自然结束本轮回复
    EndTurn,
    /// 触发工具调用暂停等待结果
    ToolUse,
    /// 达到 `max_tokens` 上限
    MaxTokens,
    /// 长轮次暂停等待续传
    PauseTurn,
    /// 命中自定义 `stop_sequences`
    StopSequence,
    /// 触发策略拒答
    Refusal,
    /// 超出模型上下文窗口上限
    ModelContextWindowExceeded,
}

/// Token 用量统计
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// 非缓存输入 token 数
    pub input_tokens: u64,
    /// 输出 token 数
    pub output_tokens: u64,

    /// 命中 Prompt Cache 读取的输入 token 数
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
    /// 写入 Prompt Cache 的输入 token 数
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
}

/// 响应消息内容块
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// 思考内容块（官方规范要求 `signature` 必填，无签名或块起始时为空串）
    Thinking {
        /// 思考文本
        thinking: String,
        /// 思考校验签名
        signature: String,
    },
    /// 文本内容块
    Text {
        /// 文本正文
        text: String,
    },
    /// 工具调用内容块
    ToolUse {
        /// 工具调用标识
        id: String,
        /// 工具名称
        name: String,
        /// 工具调用入参 JSON
        input: serde_json::Value,
    },
}

/// 非流式响应体与流式 `message_start` 内嵌消息对象
#[derive(Debug, Clone, Serialize)]
pub struct Message {
    /// 消息唯一标识
    pub id: String,
    /// 对象类型（固定 `"message"`）
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// 发言角色（固定 `"assistant"`）
    pub role: &'static str,
    /// 响应模型名称
    pub model: String,

    /// Token 用量统计
    pub usage: Usage,
    /// 响应内容块列表
    pub content: Vec<ContentBlock>,
    /// 停止原因
    pub stop_reason: Option<StopReason>,
    /// 命中的自定义停止序列
    pub stop_sequence: Option<String>,
}

/// 流式内容块增量载荷
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentDelta {
    /// 思考文本增量
    ThinkingDelta {
        /// 思考文本片段
        thinking: String,
    },
    /// 思考签名增量
    SignatureDelta {
        /// 思考签名值
        signature: String,
    },
    /// 文本正文增量
    TextDelta {
        /// 文本片段
        text: String,
    },
    /// 工具入参 JSON 字符串增量
    InputJsonDelta {
        /// 部分 JSON 片段
        partial_json: String,
    },
}

/// 流式 `message_delta` 顶层状态更新载荷
#[derive(Debug, Clone, Serialize)]
pub struct MessageDeltaPayload {
    /// 停止原因
    pub stop_reason: Option<StopReason>,
    /// 命中的自定义停止序列
    pub stop_sequence: Option<String>,
}

/// 流式 SSE 消息事件
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessageEvent {
    /// 流起始事件
    MessageStart {
        /// 初始消息壳对象
        message: Message,
    },
    /// 内容块开始事件
    ContentBlockStart {
        /// 内容块索引
        index: u32,
        /// 初始内容块对象
        content_block: ContentBlock,
    },
    /// 内容块增量事件
    ContentBlockDelta {
        /// 内容块索引
        index: u32,
        /// 增量载荷
        delta: ContentDelta,
    },
    /// 内容块结束事件
    ContentBlockStop {
        /// 内容块索引
        index: u32,
    },
    /// 消息级结束状态与最终累计用量事件
    MessageDelta {
        /// 停止原因与停止序列更新
        delta: MessageDeltaPayload,
        /// 累计用量统计
        usage: Usage,
    },
    /// 流结束事件
    MessageStop,
}

/// `POST /v1/messages/count_tokens` 响应体
#[derive(Debug, Clone, Serialize)]
pub struct TokenCountResponse {
    /// 估算或计算得到的输入 token 总数
    pub input_tokens: u64,
}

/// service 返回：流式或非流式二选一
pub enum MessageResponse {
    /// 流式事件输出
    Stream(EventStream),
    /// 非流式完整消息响应
    Full(Message),
}

/// `/v1/messages` 与 `/v1/messages/count_tokens` 业务服务契约
#[async_trait]
pub trait MessageService: Send + Sync + 'static {
    /// 处理单次消息生成请求，根据 `req.stream` 返回流式或非流式响应
    async fn create_message(&self, headers: HeaderMap, req: MessageRequest) -> Result<MessageResponse, ApiError>;

    /// 计算输入消息、系统提示与工具的输入 token 数量
    async fn count_tokens(&self, headers: HeaderMap, req: TokenCountRequest) -> Result<TokenCountResponse, ApiError>;
}

pin_project! {
    /// 将消息事件流编码为带 `event:` 名称的 Anthropic SSE 流，绑定当前 `tracing::Span`
    struct MessageSseStream<S> {
        span: Span,
        #[pin]
        inner: S,
        closed: bool,
    }
}

impl<S> Stream for MessageSseStream<S>
where
    S: Stream<Item = Result<MessageEvent, ApiError>>,
{
    type Item = Result<SseEvent, Infallible>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.project();
        if *this.closed {
            return Poll::Ready(None);
        }

        let _enter = this.span.enter();
        match this.inner.poll_next(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Ok(event))) => {
                let sse_event = SseEvent::default().event(event.event_name()).data(event.to_sse_data());
                Poll::Ready(Some(Ok(sse_event)))
            }
            Poll::Ready(Some(Err(err))) => {
                tracing::warn!(error = %err, "error emitted during anthropic message stream");
                *this.closed = true;
                let sse_event = SseEvent::default().event("error").data(err.to_error_json());
                Poll::Ready(Some(Ok(sse_event)))
            }
            Poll::Ready(None) => Poll::Ready(None),
        }
    }
}

impl MessageEvent {
    /// 返回 SSE `event:` 字段对应的事件名
    pub const fn event_name(&self) -> &'static str {
        match self {
            Self::MessageStart { .. } => "message_start",
            Self::ContentBlockStart { .. } => "content_block_start",
            Self::ContentBlockDelta { .. } => "content_block_delta",
            Self::ContentBlockStop { .. } => "content_block_stop",
            Self::MessageDelta { .. } => "message_delta",
            Self::MessageStop => "message_stop",
        }
    }

    /// 编码为 SSE `data:` 载荷（纯 JSON 字符串）
    pub fn to_sse_data(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|err| {
            tracing::error!(error = %err, "failed to serialize anthropic message event");
            r#"{"type":"error","error":{"type":"api_error","message":"serialization failed"}}"#.to_string()
        })
    }
}

impl ImageSource {
    /// 转换为 Data URI 或远程图片地址；未知图片来源返回 `None`
    pub fn into_url(self) -> Option<String> {
        match self {
            Self::Base64 { encoded, media_type } => Some(format!("data:{media_type};base64,{encoded}")),
            Self::Url { url } => Some(url),
            Self::Unknown => None,
        }
    }
}

impl From<SystemPrompt> for Vec<String> {
    fn from(prompt: SystemPrompt) -> Self {
        match prompt {
            SystemPrompt::Text(text) => vec![text],
            SystemPrompt::Blocks(blocks) => blocks
                .into_iter()
                .filter_map(|block| match block {
                    SystemBlock::Text { text } => Some(text),
                    SystemBlock::Unknown => None,
                })
                .collect(),
        }
    }
}

pub(crate) async fn create_message<S: MessageService + ?Sized>(
    State(svc): State<Arc<S>>,
    writer: Option<axum::Extension<Arc<qoxy_debug::TraceWriter>>>,
    headers: HeaderMap,
    raw_body: bytes::Bytes,
) -> Response {
    if let Some(axum::Extension(ref w)) = writer
        && w.enabled()
    {
        let headers_text = headers.iter().map(|(k, v)| format!("{k}: {}", v.to_str().unwrap_or("<binary>"))).collect::<Vec<_>>().join("\n");
        w.write_file("anthropic-request-headers.txt", headers_text.as_bytes());
        w.write_file("anthropic-request-body.json", &raw_body);
    }

    let req: MessageRequest = match serde_json::from_slice(&raw_body) {
        Ok(r) => r,
        Err(err) => return ApiError::BadRequest(err.to_string()).into_response(),
    };

    match svc.create_message(headers, req).await {
        Ok(MessageResponse::Full(message)) => Json(message).into_response(),
        Ok(MessageResponse::Stream(inner)) => {
            let sse_stream = MessageSseStream {
                inner,
                span: Span::current(),
                closed: false,
            };
            Sse::new(sse_stream).keep_alive(KeepAlive::default()).into_response()
        }
        Err(err) => err.into_response(),
    }
}

pub(crate) async fn count_tokens<S: MessageService + ?Sized>(State(svc): State<Arc<S>>, headers: HeaderMap, raw_body: bytes::Bytes) -> Response {
    let req: TokenCountRequest = match serde_json::from_slice(&raw_body) {
        Ok(r) => r,
        Err(err) => return ApiError::BadRequest(err.to_string()).into_response(),
    };

    match svc.count_tokens(headers, req).await {
        Ok(resp) => Json(resp).into_response(),
        Err(err) => err.into_response(),
    }
}

/// 注册 `/v1/messages` 与 `/v1/messages/count_tokens` 路由
pub fn register<S: MessageService + ?Sized>(router: Router, svc: Arc<S>) -> Router {
    let messages_path = format!("{}/messages", crate::BASE_PATH);
    let count_tokens_path = format!("{}/messages/count_tokens", crate::BASE_PATH);
    let routes = Router::new()
        .route(&messages_path, axum::routing::post(create_message::<S>))
        .route(&count_tokens_path, axum::routing::post(count_tokens::<S>))
        .with_state(svc);
    router.merge(routes)
}

#[cfg(test)]
mod tests {
    use std::task::Waker;

    use futures_util::stream;

    use super::*;

    #[test]
    fn test_deserialize_message_request_blocks_and_configs() {
        let raw = r#"{
            "model": "claude-sonnet-4-6",
            "max_tokens": 4096,
            "stream": true,
            "temperature": 0.5,
            "top_p": 0.9,
            "stop_sequences": ["DONE"],
            "system": [
                {"type": "text", "text": "follow rules", "cache_control": {"type": "ephemeral"}},
                {"type": "future_system_block", "foo": 1}
            ],
            "thinking": {"type": "enabled", "budget_tokens": 8192, "display": "summarized"},
            "output_config": {"effort": "high", "format": {"type": "json_schema"}},
            "tool_choice": {"type": "auto", "disable_parallel_tool_use": true},
            "metadata": {"user_id": "user-42"},
            "tools": [
                {"name": "read_file", "description": "Read a file", "input_schema": {"type": "object"}},
                {"type": "bash_20250124", "name": "bash"}
            ],
            "messages": [
                {
                    "role": "user",
                    "content": [
                        {"type": "text", "text": "inspect"},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUFB"}},
                        {"type": "image", "source": {"type": "url", "url": "https://example.com/a.png"}},
                        {"type": "image", "source": {"type": "file", "file_id": "file_123"}},
                        {"type": "document", "source": {"type": "text", "data": "ignored"}}
                    ]
                },
                {
                    "role": "assistant",
                    "content": [
                        {"type": "thinking", "thinking": "step 1", "signature": "sig_1"},
                        {"type": "redacted_thinking", "data": "opaque"},
                        {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": "a.rs"}}
                    ]
                },
                {
                    "role": "user",
                    "content": [
                        {
                            "type": "tool_result",
                            "tool_use_id": "toolu_1",
                            "is_error": false,
                            "content": [
                                {"type": "text", "text": "ok"},
                                {"type": "image", "source": {"type": "url", "url": "https://example.com/b.png"}},
                                {"type": "search_result", "title": "ignored"}
                            ]
                        }
                    ]
                }
            ]
        }"#;

        let req: MessageRequest = serde_json::from_str(raw).unwrap();
        assert_eq!(req.model, "claude-sonnet-4-6");
        assert_eq!(req.max_tokens, Some(4096));
        assert_eq!(req.stream, Some(true));
        assert_eq!(req.temperature, Some(0.5));
        assert_eq!(req.top_p, Some(0.9));
        assert_eq!(req.stop_sequences.as_deref(), Some(&["DONE".to_string()][..]));
        assert_eq!(req.output_config.as_ref().and_then(|c| c.effort.as_deref()), Some("high"));
        assert_eq!(req.metadata.as_ref().and_then(|m| m.user_id.as_deref()), Some("user-42"));
        assert!(matches!(req.tool_choice, Some(ToolChoice::Auto)));
        assert!(matches!(req.thinking, Some(ThinkingConfig::Enabled { budget_tokens: Some(8192) })));

        let system_texts = Vec::<String>::from(req.system.unwrap());
        assert_eq!(system_texts, vec!["follow rules"]);

        let tools = req.tools.unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "read_file");
        assert!(tools[0].input_schema.is_some());
        assert_eq!(tools[1].name, "bash");
        assert!(tools[1].input_schema.is_none());

        assert_eq!(req.messages.len(), 3);
        assert_eq!(req.messages[0].role, MessageRole::User);
        assert!(matches!(
            &req.messages[0].content,
            InputContent::Blocks(blocks)
                if blocks.len() == 5
                    && matches!(&blocks[1], InputBlock::Image { source } if source.clone().into_url().as_deref() == Some("data:image/png;base64,QUFB"))
                    && matches!(&blocks[2], InputBlock::Image { source } if source.clone().into_url().as_deref() == Some("https://example.com/a.png"))
                    && matches!(&blocks[3], InputBlock::Image { source } if source.clone().into_url().is_none())
                    && matches!(&blocks[4], InputBlock::Unknown)
        ));
        assert!(matches!(
            &req.messages[1].content,
            InputContent::Blocks(blocks)
                if matches!(&blocks[0], InputBlock::Thinking { thinking, signature } if thinking == "step 1" && signature.as_deref() == Some("sig_1"))
                    && matches!(&blocks[1], InputBlock::RedactedThinking { payload } if payload == "opaque")
                    && matches!(&blocks[2], InputBlock::ToolUse { id, name, .. } if id == "toolu_1" && name == "read_file")
        ));
        assert!(matches!(
            &req.messages[2].content,
            InputContent::Blocks(blocks)
                if matches!(
                    &blocks[0],
                    InputBlock::ToolResult {
                        content: Some(ToolResultContent::Blocks(inner)),
                        is_error: Some(false),
                        tool_use_id,
                    } if tool_use_id == "toolu_1" && inner.len() == 3 && matches!(&inner[2], ToolResultBlock::Unknown)
                )
        ));
    }

    #[test]
    fn test_deserialize_string_system_thinking_variants_and_count_tokens() {
        let adaptive: ThinkingConfig = serde_json::from_str(r#"{"type":"adaptive","display":"omitted"}"#).unwrap();
        assert!(matches!(adaptive, ThinkingConfig::Adaptive));

        let between: ThinkingConfig = serde_json::from_str(r#"{"type":"between_tools"}"#).unwrap();
        assert!(matches!(between, ThinkingConfig::BetweenTools));

        let disabled: ThinkingConfig = serde_json::from_str(r#"{"type":"disabled"}"#).unwrap();
        assert!(matches!(disabled, ThinkingConfig::Disabled));

        let unknown_thinking: ThinkingConfig = serde_json::from_str(r#"{"type":"future_mode"}"#).unwrap();
        assert!(matches!(unknown_thinking, ThinkingConfig::Unknown));

        let specific_tool: ToolChoice = serde_json::from_str(r#"{"type":"tool","name":"grep","disable_parallel_tool_use":true}"#).unwrap();
        assert!(matches!(specific_tool, ToolChoice::Tool { name } if name == "grep"));

        let raw_count = r#"{
            "model": "claude-sonnet-4-6",
            "system": "be concise",
            "thinking": {"type": "adaptive"},
            "tool_choice": {"type": "none"},
            "output_config": {"effort": "medium"},
            "messages": [{"role": "user", "content": "hi"}]
        }"#;
        let count_req: TokenCountRequest = serde_json::from_str(raw_count).unwrap();
        assert_eq!(Vec::<String>::from(count_req.system.unwrap()), vec!["be concise"]);
        assert!(matches!(count_req.tool_choice, Some(ToolChoice::None)));
        assert_eq!(count_req.output_config.as_ref().and_then(|c| c.effort.as_deref()), Some("medium"));
    }

    #[test]
    fn test_message_event_names_and_serialization() {
        let start = MessageEvent::MessageStart {
            message: Message {
                id: String::from("msg_1"),
                kind: "message",
                role: "assistant",
                model: String::from("claude-sonnet-4-6"),
                usage: Usage::default(),
                content: Vec::new(),
                stop_reason: None,
                stop_sequence: None,
            },
        };
        assert_eq!(start.event_name(), "message_start");
        let start_json: serde_json::Value = serde_json::from_str(&start.to_sse_data()).unwrap();
        assert_eq!(start_json["type"], "message_start");
        assert_eq!(start_json["message"]["type"], "message");
        assert_eq!(start_json["message"]["role"], "assistant");
        assert!(start_json["message"]["stop_reason"].is_null());

        let thinking_start = MessageEvent::ContentBlockStart {
            index: 0,
            content_block: ContentBlock::Thinking {
                thinking: String::new(),
                signature: String::new(),
            },
        };
        assert_eq!(thinking_start.event_name(), "content_block_start");
        let thinking_json: serde_json::Value = serde_json::from_str(&thinking_start.to_sse_data()).unwrap();
        assert_eq!(thinking_json["type"], "content_block_start");
        assert_eq!(thinking_json["content_block"]["type"], "thinking");
        assert_eq!(thinking_json["content_block"]["thinking"], "");
        assert_eq!(thinking_json["content_block"]["signature"], "");

        let thinking_delta = MessageEvent::ContentBlockDelta {
            index: 0,
            delta: ContentDelta::ThinkingDelta { thinking: String::from("hmm") },
        };
        assert_eq!(thinking_delta.event_name(), "content_block_delta");
        let td_json: serde_json::Value = serde_json::from_str(&thinking_delta.to_sse_data()).unwrap();
        assert_eq!(td_json["delta"]["type"], "thinking_delta");
        assert_eq!(td_json["delta"]["thinking"], "hmm");

        let sig_delta = MessageEvent::ContentBlockDelta {
            index: 0,
            delta: ContentDelta::SignatureDelta {
                signature: String::from("sig_abc"),
            },
        };
        let sd_json: serde_json::Value = serde_json::from_str(&sig_delta.to_sse_data()).unwrap();
        assert_eq!(sd_json["delta"]["type"], "signature_delta");
        assert_eq!(sd_json["delta"]["signature"], "sig_abc");

        let text_delta = MessageEvent::ContentBlockDelta {
            index: 1,
            delta: ContentDelta::TextDelta { text: String::from("hello") },
        };
        let txt_json: serde_json::Value = serde_json::from_str(&text_delta.to_sse_data()).unwrap();
        assert_eq!(txt_json["delta"]["type"], "text_delta");

        let json_delta = MessageEvent::ContentBlockDelta {
            index: 2,
            delta: ContentDelta::InputJsonDelta {
                partial_json: String::from(r#"{"a":1}"#),
            },
        };
        let jd_json: serde_json::Value = serde_json::from_str(&json_delta.to_sse_data()).unwrap();
        assert_eq!(jd_json["delta"]["type"], "input_json_delta");
        assert_eq!(jd_json["delta"]["partial_json"], r#"{"a":1}"#);

        let block_stop = MessageEvent::ContentBlockStop { index: 0 };
        assert_eq!(block_stop.event_name(), "content_block_stop");
        let bs_json: serde_json::Value = serde_json::from_str(&block_stop.to_sse_data()).unwrap();
        assert_eq!(bs_json["type"], "content_block_stop");
        assert_eq!(bs_json["index"], 0);

        let msg_delta = MessageEvent::MessageDelta {
            delta: MessageDeltaPayload {
                stop_reason: Some(StopReason::ToolUse),
                stop_sequence: None,
            },
            usage: Usage {
                input_tokens: 100,
                output_tokens: 42,
                cache_read_input_tokens: Some(64),
                cache_creation_input_tokens: None,
            },
        };
        assert_eq!(msg_delta.event_name(), "message_delta");
        let md_json: serde_json::Value = serde_json::from_str(&msg_delta.to_sse_data()).unwrap();
        assert_eq!(md_json["type"], "message_delta");
        assert_eq!(md_json["delta"]["stop_reason"], "tool_use");
        assert_eq!(md_json["usage"]["input_tokens"], 100);
        assert_eq!(md_json["usage"]["output_tokens"], 42);
        assert_eq!(md_json["usage"]["cache_read_input_tokens"], 64);
        assert!(md_json["usage"].get("cache_creation_input_tokens").is_none());

        assert_eq!(MessageEvent::MessageStop.event_name(), "message_stop");
        let stop_json: serde_json::Value = serde_json::from_str(&MessageEvent::MessageStop.to_sse_data()).unwrap();
        assert_eq!(stop_json["type"], "message_stop");
    }

    #[test]
    fn test_sse_stream_stops_after_error_event() {
        let items = vec![
            Ok(MessageEvent::MessageStop),
            Err(ApiError::Upstream(String::from("upstream down"))),
            Ok(MessageEvent::MessageStop),
        ];
        let inner = stream::iter(items);
        let sse_stream = MessageSseStream {
            inner,
            span: Span::current(),
            closed: false,
        };
        let mut sse = Box::pin(sse_stream);
        let mut cx = Context::from_waker(Waker::noop());

        assert!(matches!(sse.as_mut().poll_next(&mut cx), Poll::Ready(Some(Ok(_)))));
        assert!(matches!(sse.as_mut().poll_next(&mut cx), Poll::Ready(Some(Ok(_)))));
        assert!(matches!(sse.as_mut().poll_next(&mut cx), Poll::Ready(None)));
    }
}
