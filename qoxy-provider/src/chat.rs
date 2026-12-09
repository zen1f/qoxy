//! 运行期共享对话推理请求模型、流式事件模型与提供者契约（[`ChatProvider`]）

use std::pin::Pin;

use async_trait::async_trait;
use futures_util::Stream;
use serde::Serialize;

use crate::ProviderError;
use crate::model::Model;

/// 上游流式对话推理事件流
pub type ChatStream = Pin<Box<dyn Stream<Item = Result<ChatEvent, ProviderError>> + Send>>;

/// 图片地址描述
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChatImageUrl {
    /// `data:<mime>;base64,...` 或 HTTPS URL
    pub url: String,
    /// 可选清晰度等级
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// 多模态消息块
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatContentPart {
    /// 文本块
    Text(String),
    /// 图片 URL 块
    ImageUrl(ChatImageUrl),
}

/// 消息内容（纯文本或多模态分块）
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ChatContent {
    /// 纯文本内容
    Text(String),
    /// 分块内容数组
    Parts(Vec<ChatContentPart>),
}

/// 工具函数调用详情
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChatToolFunction {
    /// 函数名称
    pub name: String,
    /// JSON 字符串格式参数
    pub arguments: String,
}

/// 历史助手消息中的工具调用条目
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChatToolCall {
    /// 工具调用标识
    pub id: String,
    /// 类型（通常为 `"function"`）
    pub kind: String,
    /// 可选关联调用标识
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// 函数名与 JSON 参数
    pub function: ChatToolFunction,
}

/// 对话消息（强类型角色枚举）
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum ChatMessage {
    /// 系统消息
    System { content: String },
    /// 开发者消息
    Developer { content: String },
    /// 用户消息
    User { content: ChatContent },
    /// 助手历史消息
    Assistant {
        content: Option<ChatContent>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reasoning_content: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reasoning_signature: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reasoning_item: Option<serde_json::Value>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ChatToolCall>,
    },
    /// 工具调用返回消息
    Tool {
        tool_call_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
        content: ChatContent,
    },
}

/// 推理采样与思考参数
#[derive(Debug, Clone, Default, Serialize)]
pub struct ChatParameters {
    /// 停止词列表
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<Vec<String>>,
    /// Top-P 核采样
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    /// 最大输出 token 数
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// 采样温度
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    /// 工具选择策略
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<serde_json::Value>,
    /// 思考档位（如 `"low"` / `"medium"` / `"high"` / `"xhigh"` / `"max"` / `"none"`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

/// 发起上游对话推理的领域级请求参数
#[derive(Debug, Clone, Serialize)]
pub struct ChatRequest {
    /// 目标模型元信息
    pub model: Model,
    /// OpenAI 格式工具定义列表
    pub tools: Vec<serde_json::Value>,
    /// 对话消息历史
    pub messages: Vec<ChatMessage>,
    /// 采样与思考参数
    pub parameters: ChatParameters,
    /// 粘性会话标识
    pub session_id: String,
}

/// 工具函数名称与参数增量
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolFunctionDelta {
    /// 函数名称片段
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// JSON 参数片段
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

/// 工具调用增量条目
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolCallDelta {
    /// 工具调用标识
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// 工具类型（通常为 `"function"`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// 工具调用槽位索引
    pub index: u32,
    /// 关联调用标识
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// 函数名称与参数增量
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<ToolFunctionDelta>,
}

/// 输入 token 明细
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct PromptTokensDetails {
    /// 命中 Prompt Cache 的 token 数
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    /// 可缓存 token 数
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cacheable_tokens: Option<u64>,
}

/// 输出 token 明细
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct CompletionTokensDetails {
    /// 推理思考消耗的 token 数
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

/// 上游推理流返回的 Token 用量统计
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct TokenUsage {
    /// 总 token 数
    pub total_tokens: u64,
    /// 输入 token 数
    pub prompt_tokens: u64,
    /// 输出 token 数
    pub completion_tokens: u64,

    /// 输入 token 明细（含缓存命中）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_tokens_details: Option<PromptTokensDetails>,
    /// 输出 token 明细（含思考 token 数）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens_details: Option<CompletionTokensDetails>,
}

/// 上游推理流解帧后的统一事件
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum ChatEvent {
    /// 上游首帧响应标识（OpenAI 通道为 `resp_*`，Claude 通道为当次 `request_id`）
    ResponseId(String),
    /// 增量正文文本
    ContentDelta(String),
    /// 增量思考内容、签名或推理项
    ReasoningDelta {
        /// 思考文本增量
        text: Option<String>,
        /// 思考签名
        signature: Option<String>,
        /// 推理项原始对象
        reasoning_item: Option<serde_json::Value>,
    },
    /// 工具调用增量列表
    ToolCallDelta(Vec<ToolCallDelta>),
    /// 结束原因（如 `stop`、`tool_calls`、`length`）
    Finish(String),
    /// Token 用量与计费统计
    Usage(TokenUsage),
    /// 上游首包与总耗时统计（毫秒）
    Metrics {
        /// 首 token 耗时（毫秒）
        first_token_ms: Option<u64>,
        /// 总耗时（毫秒）
        total_ms: Option<u64>,
    },
    /// 上游业务错误帧
    Error {
        /// 错误码
        code: String,
        /// 错误描述
        message: String,
    },
    /// 流结束信号
    Done,
}

/// 运行期流式对话推理提供者契约
#[async_trait]
pub trait ChatProvider: Send + Sync {
    /// 发起流式对话推理，返回解帧后的统一事件流
    async fn stream_chat(&self, req: &ChatRequest) -> Result<ChatStream, ProviderError>;
}

impl ChatContent {
    /// 提取所有文本块的拼接字符串
    pub fn as_text(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    ChatContentPart::Text(text) => Some(text.as_str()),
                    ChatContentPart::ImageUrl(_) => None,
                })
                .collect(),
        }
    }
}
