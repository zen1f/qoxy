//! 对话推理提供者（[`ChatProvider`]）
//!
//! 封装 Qoder CLI `1.1.97` `rg()` 的 21 字段顶层键序、10 字段 `model_config`、
//! 8 字段 `business`、多模态 `content` + `contents` 双写规则、`fastMode` 选路与 `business/finish` 异步闭环上报。

mod sse;

use std::borrow::Cow;
use std::sync::Arc;

use async_trait::async_trait;
use qoxy_provider as provider;
use serde::Serialize;
use uuid::Uuid;

use crate::client::{Client, CosyRequest};
use crate::endpoint::EndpointResolver;
use crate::{CLI_VERSION, Error, Region};

const AGENT_CHAT_PATH: &str = "/algo/api/v2/service/pro/sse/agent_chat_generation?FetchKeys=llm_model_result&AgentId=agent_common";
const BUSINESS_FINISH_PATH: &str = "/algo/api/v2/service/business/finish";

const CHAT_TASK_FREE_INPUT: &str = "FREE_INPUT";
const AGENT_ID_COMMON: &str = "agent_common";
const TASK_ID_COMMON: &str = "common";
const PROTOCOL_VERSION: &str = "3";
const BUSINESS_PRODUCT: &str = "cli";
const BUSINESS_TYPE: &str = "agent";
const DEFAULT_MAX_INPUT_TOKENS: u32 = 128_000;

/// Qoder CLI 流式对话推理提供者
#[derive(Debug, Clone)]
pub struct ChatProvider {
    client: Arc<Client>,
    endpoints: Arc<EndpointResolver>,
    report_turn_completion: bool,
}

/// `business` 闭环元数据（精确字段与键序）
#[derive(Debug, Clone, Serialize)]
struct BusinessContext {
    product: &'static str,
    version: &'static str,
    #[serde(rename = "type")]
    kind: &'static str,
    id: String,
    name: String,
    begin_at: i64,
    stage: &'static str,
    model_key: String,
}

#[derive(Debug, Clone)]
struct TurnContext {
    business: BusinessContext,
    session_id: String,
}

#[derive(Debug, Clone, Serialize)]
struct ChatContextModelConfig<'a> {
    key: &'a str,
    is_reasoning: bool,
}

#[derive(Debug, Clone, Serialize)]
struct ChatContextExtra<'a> {
    context: &'static [serde_json::Value],
    #[serde(rename = "modelConfig")]
    model_config: ChatContextModelConfig<'a>,
    #[serde(rename = "originalContent")]
    original_content: Cow<'a, str>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatContext<'a> {
    text: Cow<'a, str>,
    features: &'static [serde_json::Value],
    extra: ChatContextExtra<'a>,
    #[serde(rename = "chatPrompt")]
    chat_prompt: &'static str,
    #[serde(rename = "imageUrls")]
    image_urls: Option<Vec<&'a str>>,
}

#[derive(Debug, Clone, Serialize)]
struct ImageUrl<'a> {
    url: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'a str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum MessagePart<'a> {
    Text {
        text: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<&'a serde_json::Value>,
    },
    ImageUrl {
        image_url: ImageUrl<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<&'a serde_json::Value>,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum SystemPrompt<'a> {
    Text(&'a str),
    Parts(Vec<MessagePart<'a>>),
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum MessageContent<'a> {
    Text(Cow<'a, str>),
    Parts(Vec<MessagePart<'a>>),
}

#[derive(Debug, Clone, Serialize)]
struct ToolFunction<'a> {
    name: &'a str,
    arguments: &'a str,
}

/// CLI `NB()`：历史 assistant 的工具调用只含 `id` / `type` / `function`
#[derive(Debug, Clone, Serialize)]
struct ToolCall<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    function: ToolFunction<'a>,
}

/// CLI `J_()`：请求顶层 `tools[]` 条目
#[derive(Debug, Clone, Serialize)]
struct ToolDefinition<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: ToolDefinitionFunction<'a>,
}

#[derive(Debug, Clone, Serialize)]
struct ToolDefinitionFunction<'a> {
    name: &'a str,
    description: &'a str,
    parameters: Cow<'a, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatMessage<'a> {
    role: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<MessageContent<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    contents: Option<Vec<MessagePart<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content_signature: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_item: Option<&'a serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<ToolCall<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_error: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatParameters<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enable_thinking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_length: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'a serde_json::Value>,
}

/// CLI 精简 10 字段 `model_config`（字段声明顺序即序列化键序）
#[derive(Debug, Clone, Serialize)]
struct ModelConfig<'a> {
    key: &'a str,
    display_name: &'a str,
    model: &'static str,
    is_vl: bool,
    is_reasoning: bool,
    max_input_tokens: u32,
    source: &'a str,
    format: &'a str,
    api_key: &'static str,
    url: &'static str,
}

/// CLI `rg()` 21 字段顶层推理请求体（字段声明顺序即 JSON 序列化键序）
#[derive(Debug, Clone, Serialize)]
struct StreamChatRequest<'a> {
    request_id: String,
    chat_record_id: String,
    request_set_id: String,
    session_id: &'a str,
    stream: bool,
    chat_task: &'static str,
    is_reply: bool,
    is_retry: bool,
    source: u8,
    version: &'static str,
    agent_id: &'static str,
    aliyun_user_type: &'static str,
    chat_context: ChatContext<'a>,
    session_type: &'static str,
    task_id: &'static str,
    system: SystemPrompt<'a>,
    messages: Vec<ChatMessage<'a>>,
    tools: Vec<ToolDefinition<'a>>,
    parameters: ChatParameters<'a>,
    model_config: ModelConfig<'a>,
    business: BusinessContext,
}

/// `business/finish` 上报元数据（字段声明顺序即 JSON 序列化键序）
#[derive(Debug, Clone, Serialize)]
struct FinishBusinessContext {
    product: &'static str,
    version: &'static str,
    #[serde(rename = "type")]
    kind: &'static str,
    id: String,
    model_key: String,
    begin_at: i64,
    end_at: i64,
    stage: &'static str,
    name: String,
}

#[derive(Serialize)]
struct FinishBusinessData<'a> {
    session_id: &'a str,
    business: FinishBusinessContext,
}

#[derive(Serialize)]
struct FinishBusinessPayload<'a> {
    event_time: i64,
    event_type: &'static str,
    aid: &'static str,
    rid: String,
    oid: &'static str,
    yid: &'static str,
    uid: &'static str,
    event_data: FinishBusinessData<'a>,
}

#[derive(Serialize)]
struct FinishBusinessRequest {
    payload: String,
    #[serde(rename = "encodeVersion")]
    encode_version: &'static str,
}

impl ChatProvider {
    /// 基于共享 [`Client`] 与 [`EndpointResolver`] 构造 [`ChatProvider`]
    pub const fn new(client: Arc<Client>, endpoints: Arc<EndpointResolver>) -> Self {
        Self {
            client,
            endpoints,
            report_turn_completion: false,
        }
    }

    /// 配置对话流正常结束后是否自动异步上报 `business/finish`
    pub const fn report_turn_completion(mut self, enabled: bool) -> Self {
        self.report_turn_completion = enabled;
        self
    }

    async fn send_turn_completion(&self, turn: &TurnContext) -> Result<(), Error> {
        let now_ms = crate::now_unix_millis();
        let inner = FinishBusinessPayload {
            event_time: now_ms,
            event_type: "BUSINESS_FINISH",
            aid: "",
            rid: Uuid::new_v4().to_string(),
            oid: "",
            yid: "",
            uid: "",
            event_data: FinishBusinessData {
                session_id: &turn.session_id,
                business: turn.business.finish(now_ms),
            },
        };
        let payload_json = serde_json::to_string(&inner).map_err(Error::Serialize)?;
        let envelope = FinishBusinessRequest {
            payload: payload_json,
            encode_version: "1",
        };
        let ep = self.endpoints.infer().await?;
        let req = CosyRequest::post(ep, BUSINESS_FINISH_PATH).json(&envelope)?.accept_json().build();
        self.client.send(&req).await?.ensure_success().await
    }
}

#[async_trait]
impl provider::ChatProvider for ChatProvider {
    async fn stream_chat(&self, req: &provider::ChatRequest) -> Result<provider::ChatStream, provider::ProviderError> {
        // 业务选路规则：system + fast 走 fastMode 节点，其余走标准 infer 节点
        let ep = if req.model.source == "system" && req.model.key == "fast" {
            self.endpoints.fast_mode().await?
        } else {
            self.endpoints.infer().await?
        };
        let now_ms = crate::now_unix_millis();
        let chat_req = StreamChatRequest::from_request(ep.region(), req, now_ms);
        let turn = TurnContext::from(&chat_req);
        let cosy_req = CosyRequest::post(ep, AGENT_CHAT_PATH)
            .json(&chat_req)?
            .header("Accept", "text/event-stream")
            .header("Cache-Control", "no-cache")
            .header("Connection", "keep-alive")
            .header("X-Model-Key", chat_req.model_config.key)
            .header("X-Model-Source", chat_req.model_config.source)
            .with_hostname()
            .build();
        let byte_stream = self.client.send(&cosy_req).await?.bytes_stream_if_success().await?;

        let on_complete = self.report_turn_completion.then(|| {
            let this = self.clone();
            Box::new(move || {
                tokio::spawn(async move {
                    if let Err(err) = this.send_turn_completion(&turn).await {
                        tracing::warn!(error = %err, session_id = %turn.session_id, "async business/finish report failed");
                    }
                });
            }) as Box<dyn FnOnce() + Send>
        });

        Ok(provider::ChatStream::from(sse::SseChatStream::new(byte_stream, on_complete)))
    }
}

impl<'a> StreamChatRequest<'a> {
    fn from_request(region: Region, req: &'a provider::ChatRequest, now_ms: i64) -> Self {
        let request_id = Uuid::new_v4().to_string();
        let chat_record_id = request_id.clone();
        let request_set_id = Uuid::new_v4().to_string();

        let mut messages = Vec::with_capacity(req.messages.len());
        let mut leading_systems: Vec<&'a str> = Vec::new();
        let mut in_leading_system = true;
        let mut last_user: Option<&'a provider::ChatContent> = None;

        for msg in &req.messages {
            match msg {
                provider::ChatMessage::System { content } if in_leading_system => {
                    leading_systems.push(content.as_str());
                }
                provider::ChatMessage::User { content } => {
                    in_leading_system = false;
                    last_user = Some(content);
                }
                _ => {
                    in_leading_system = false;
                }
            }
            messages.push(ChatMessage::from(msg));
        }

        let last_user_text: Cow<'a, str> = match last_user {
            Some(provider::ChatContent::Text(text)) => Cow::Borrowed(text.as_str()),
            Some(content) => Cow::Owned(content.as_text()),
            None => Cow::Borrowed(""),
        };
        let system = resolve_system(&leading_systems);

        let model_config = ModelConfig::from(req);
        let parameters = ChatParameters::from(req);

        let session_type = match region {
            Region::Intl => "qodercli",
            Region::Cn => "qoderclicn",
        };
        let business_name: String = last_user_text.chars().take(10).collect();

        let chat_context = ChatContext {
            text: last_user_text.clone(),
            features: &[],
            extra: ChatContextExtra {
                context: &[],
                model_config: ChatContextModelConfig::from(&model_config),
                original_content: last_user_text,
            },
            chat_prompt: "",
            image_urls: None,
        };

        let business = BusinessContext {
            product: BUSINESS_PRODUCT,
            version: CLI_VERSION,
            kind: BUSINESS_TYPE,
            id: request_set_id.clone(),
            name: business_name,
            begin_at: now_ms,
            stage: "start",
            model_key: model_config.key.to_string(),
        };

        Self {
            business,
            messages,
            parameters,
            request_id,
            chat_context,
            model_config,
            chat_record_id,
            request_set_id,
            session_id: req.session_id.as_str(),
            stream: true,
            chat_task: CHAT_TASK_FREE_INPUT,
            is_reply: true,
            is_retry: false,
            source: 1,
            version: PROTOCOL_VERSION,
            agent_id: AGENT_ID_COMMON,
            aliyun_user_type: "",
            session_type,
            task_id: TASK_ID_COMMON,
            system,
            tools: req.tools.iter().map(ToolDefinition::from).collect(),
        }
    }
}

impl<'a> ChatMessage<'a> {
    fn text(role: &'static str, text: &'a str) -> Self {
        Self {
            role,
            content: Some(MessageContent::Text(Cow::Borrowed(text))),
            contents: None,
            reasoning_content: None,
            reasoning_content_signature: None,
            reasoning_item: None,
            tool_calls: None,
            tool_call_id: None,
            is_error: None,
        }
    }

    fn from_content(role: &'static str, content: &'a provider::ChatContent) -> Self {
        let (msg_content, msg_contents) = encode_content(content);
        Self {
            role,
            content: msg_content,
            contents: msg_contents,
            reasoning_content: None,
            reasoning_content_signature: None,
            reasoning_item: None,
            tool_calls: None,
            tool_call_id: None,
            is_error: None,
        }
    }
}

impl BusinessContext {
    fn finish(&self, end_at: i64) -> FinishBusinessContext {
        FinishBusinessContext {
            end_at,
            id: self.id.clone(),
            name: self.name.clone(),
            kind: self.kind,
            stage: "complete",
            product: self.product,
            version: self.version,
            begin_at: self.begin_at,
            model_key: self.model_key.clone(),
        }
    }
}

impl From<&StreamChatRequest<'_>> for TurnContext {
    fn from(req: &StreamChatRequest<'_>) -> Self {
        Self {
            session_id: req.session_id.to_string(),
            business: req.business.clone(),
        }
    }
}

impl<'a> From<&'a provider::ChatRequest> for ModelConfig<'a> {
    fn from(req: &'a provider::ChatRequest) -> Self {
        let is_reasoning = if req.parameters.reasoning_effort.as_deref() == Some("none") {
            false
        } else {
            req.model.is_reasoning
        };
        let effective_max_input = req.model.max_input_tokens.filter(|&n| n > 0).unwrap_or(DEFAULT_MAX_INPUT_TOKENS);
        Self {
            is_reasoning,
            key: req.model.key.as_str(),
            display_name: if req.model.display_name.is_empty() {
                req.model.key.as_str()
            } else {
                req.model.display_name.as_str()
            },
            model: "",
            is_vl: req.model.is_vl,
            max_input_tokens: effective_max_input,
            source: req.model.source.as_str(),
            format: req.model.format.as_str(),
            api_key: "",
            url: "",
        }
    }
}

impl<'a> From<&ModelConfig<'a>> for ChatContextModelConfig<'a> {
    fn from(model: &ModelConfig<'a>) -> Self {
        Self {
            key: model.key,
            is_reasoning: model.is_reasoning,
        }
    }
}

impl<'a> From<&'a provider::ChatRequest> for ChatParameters<'a> {
    fn from(req: &'a provider::ChatRequest) -> Self {
        let enable_thinking = req.parameters.reasoning_effort.as_deref().map(|e| e != "none");
        let effective_max_input = req.model.max_input_tokens.filter(|&n| n > 0).unwrap_or(DEFAULT_MAX_INPUT_TOKENS);
        let default_context_window = req.model.default_context_window.filter(|&n| n > 0).unwrap_or(effective_max_input);
        Self {
            enable_thinking,
            max_tokens: req.parameters.max_tokens,
            reasoning_effort: req.parameters.reasoning_effort.as_deref(),
            context_length: Some(default_context_window),
            temperature: req.parameters.temperature,
            top_p: req.parameters.top_p,
            stop: req.parameters.stop.as_deref(),
            tool_choice: req.parameters.tool_choice.as_ref(),
        }
    }
}

impl<'a> From<&'a provider::ChatMessage> for ChatMessage<'a> {
    fn from(msg: &'a provider::ChatMessage) -> Self {
        match msg {
            provider::ChatMessage::System { content } => Self::text("system", content.as_str()),
            provider::ChatMessage::Developer { content } => Self::text("developer", content.as_str()),
            provider::ChatMessage::User { content } => Self::from_content("user", content),
            provider::ChatMessage::Assistant {
                content,
                reasoning_content,
                reasoning_signature,
                reasoning_item,
                tool_calls,
            } => {
                // CLI `jB()`：assistant 的 content 始终是字符串，无文本时为 ""
                let msg_content = content.as_ref().map_or(Cow::Borrowed(""), |c| Cow::Owned(c.as_text()));
                let mapped_calls = (!tool_calls.is_empty()).then(|| {
                    tool_calls
                        .iter()
                        .map(|tc| ToolCall {
                            id: tc.id.as_str(),
                            kind: tc.kind.as_str(),
                            function: ToolFunction::from(&tc.function),
                        })
                        .collect()
                });
                Self {
                    role: "assistant",
                    content: Some(MessageContent::Text(msg_content)),
                    contents: None,
                    reasoning_content: reasoning_content.as_deref().filter(|r| !r.is_empty()),
                    reasoning_content_signature: reasoning_signature.as_deref(),
                    reasoning_item: reasoning_item.as_ref(),
                    tool_calls: mapped_calls,
                    tool_call_id: None,
                    is_error: None,
                }
            }
            provider::ChatMessage::Tool {
                tool_call_id,
                is_error,
                content,
                ..
            } => {
                let mut m = Self::from_content("tool", content);
                m.tool_call_id = Some(tool_call_id.as_str());
                // CLI 仅在 isError 为真时发送 is_error
                m.is_error = (*is_error == Some(true)).then_some(true);
                m
            }
        }
    }
}

impl<'a> From<&'a provider::ChatContentPart> for MessagePart<'a> {
    fn from(part: &'a provider::ChatContentPart) -> Self {
        match part {
            provider::ChatContentPart::Text(text) => Self::Text {
                text: text.as_str(),
                cache_control: None,
            },
            provider::ChatContentPart::ImageUrl(image_url) => Self::ImageUrl {
                image_url: ImageUrl::from(image_url),
                cache_control: None,
            },
        }
    }
}

impl<'a> From<&'a provider::ChatImageUrl> for ImageUrl<'a> {
    fn from(img: &'a provider::ChatImageUrl) -> Self {
        Self {
            url: img.url.as_str(),
            detail: img.detail.as_deref(),
        }
    }
}

impl<'a> From<&'a serde_json::Value> for ToolDefinition<'a> {
    fn from(tool: &'a serde_json::Value) -> Self {
        let function = tool.get("function");
        let name = function.and_then(|f| f.get("name")).and_then(serde_json::Value::as_str).unwrap_or("");
        let description = function.and_then(|f| f.get("description")).and_then(serde_json::Value::as_str).unwrap_or("");
        let parameters = function.and_then(|f| f.get("parameters")).map_or_else(|| Cow::Owned(serde_json::json!({})), Cow::Borrowed);
        Self {
            kind: "function",
            function: ToolDefinitionFunction { name, description, parameters },
        }
    }
}

impl<'a> From<&'a provider::ChatToolFunction> for ToolFunction<'a> {
    fn from(func: &'a provider::ChatToolFunction) -> Self {
        Self {
            name: func.name.as_str(),
            arguments: func.arguments.as_str(),
        }
    }
}

/// 统一实现 CLI `B_()` 多模态双写规则：含图片时同步填充 `content` 与 `contents`
fn encode_content(content: &provider::ChatContent) -> (Option<MessageContent<'_>>, Option<Vec<MessagePart<'_>>>) {
    match content {
        provider::ChatContent::Text(s) => (Some(MessageContent::Text(Cow::Borrowed(s.as_str()))), None),
        // CLI `B_()`：没有任何 part 时 content 为 ""
        provider::ChatContent::Parts(parts) if parts.is_empty() => (Some(MessageContent::Text(Cow::Borrowed(""))), None),
        provider::ChatContent::Parts(parts) => {
            let mut encoded = Vec::with_capacity(parts.len());
            let mut has_image = false;
            for part in parts {
                let mapped = MessagePart::from(part);
                has_image |= matches!(mapped, MessagePart::ImageUrl { .. });
                encoded.push(mapped);
            }
            let contents = has_image.then(|| encoded.clone());
            (Some(MessageContent::Parts(encoded)), contents)
        }
    }
}

fn resolve_system<'a>(leading: &[&'a str]) -> SystemPrompt<'a> {
    if leading.is_empty() {
        return SystemPrompt::Text("");
    }

    if leading.len() == 1 {
        return SystemPrompt::Text(leading[0]);
    }

    let parts = leading.iter().copied().filter(|text| !text.is_empty()).map(|text| MessagePart::Text { text, cache_control: None }).collect();
    SystemPrompt::Parts(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_model() -> provider::Model {
        provider::Model {
            key: "ultimate".to_string(),
            display_name: "Ultimate".to_string(),
            source: "system".to_string(),
            format: "openai".to_string(),
            is_vl: true,
            is_reasoning: true,
            enable: true,
            max_input_tokens: Some(1_000_000),
            default_context_window: Some(200_000),
            supported_reasoning_efforts: Vec::new(),
            default_reasoning_effort: None,
            ..provider::Model::default()
        }
    }

    #[test]
    fn test_agent_chat_request_serializes_exact_21_top_level_fields_and_nested_key_orders() {
        let req = provider::ChatRequest {
            session_id: "sess-1".to_string(),
            model: sample_model(),
            messages: vec![
                provider::ChatMessage::System { content: "sys".to_string() },
                provider::ChatMessage::User {
                    content: provider::ChatContent::Text("你好世界，这是一段超过十个字符的提示".to_string()),
                },
            ],
            tools: vec![],
            parameters: provider::ChatParameters {
                max_tokens: Some(32_000),
                reasoning_effort: Some("high".to_string()),
                ..provider::ChatParameters::default()
            },
        };

        let ask = StreamChatRequest::from_request(Region::Intl, &req, 1_700_000_000_000);
        assert_eq!(ask.chat_record_id, ask.request_id);
        assert_eq!(ask.session_type, "qodercli");
        assert_eq!(ask.business.name, "你好世界，这是一段超");
        assert_eq!(ask.parameters.enable_thinking, Some(true));
        assert_eq!(ask.parameters.context_length, Some(200_000));

        let json_str = serde_json::to_string(&ask).unwrap();
        let expected_top_keys = [
            "request_id",
            "chat_record_id",
            "request_set_id",
            "session_id",
            "stream",
            "chat_task",
            "is_reply",
            "is_retry",
            "source",
            "version",
            "agent_id",
            "aliyun_user_type",
            "chat_context",
            "session_type",
            "task_id",
            "system",
            "messages",
            "tools",
            "parameters",
            "model_config",
            "business",
        ];

        let mut last_pos = 0usize;
        for key in expected_top_keys {
            let needle = format!("\"{key}\":");
            let pos = json_str[last_pos..].find(&needle).expect("top-level key should appear in order");
            last_pos += pos + needle.len();
        }

        let mc_json = serde_json::to_string(&ask.model_config).unwrap();
        let expected_mc_keys = [
            "key",
            "display_name",
            "model",
            "is_vl",
            "is_reasoning",
            "max_input_tokens",
            "source",
            "format",
            "api_key",
            "url",
        ];
        let mut mc_pos = 0usize;
        for key in expected_mc_keys {
            let needle = format!("\"{key}\":");
            let pos = mc_json[mc_pos..].find(&needle).expect("model_config key should appear in order");
            mc_pos += pos + needle.len();
        }
    }

    #[test]
    fn test_agent_chat_request_disables_reasoning_when_effort_is_none_and_dual_writes_images() {
        let req = provider::ChatRequest {
            session_id: "sess-cn".to_string(),
            model: sample_model(),
            messages: vec![
                provider::ChatMessage::User {
                    content: provider::ChatContent::Parts(vec![
                        provider::ChatContentPart::Text("look".to_string()),
                        provider::ChatContentPart::ImageUrl(provider::ChatImageUrl {
                            url: "data:image/png;base64,AAA".to_string(),
                            detail: None,
                        }),
                    ]),
                },
                provider::ChatMessage::User {
                    content: provider::ChatContent::Parts(vec![provider::ChatContentPart::Text("plain".to_string())]),
                },
            ],
            tools: vec![],
            parameters: provider::ChatParameters {
                reasoning_effort: Some("none".to_string()),
                ..provider::ChatParameters::default()
            },
        };

        let ask = StreamChatRequest::from_request(Region::Cn, &req, 1_700_000_000_000);
        assert_eq!(ask.session_type, "qoderclicn");
        assert!(!ask.model_config.is_reasoning);
        assert_eq!(ask.parameters.enable_thinking, Some(false));

        let user_img = serde_json::to_value(&ask.messages[0]).unwrap();
        assert_eq!(user_img["content"], user_img["contents"]);

        let user_text = serde_json::to_value(&ask.messages[1]).unwrap();
        assert!(user_text.get("contents").is_none());
    }

    #[test]
    fn test_resolve_system_matches_cli_rules() {
        let make_req = |messages| provider::ChatRequest {
            session_id: "sess-sys".to_string(),
            model: sample_model(),
            messages,
            tools: vec![],
            parameters: provider::ChatParameters::default(),
        };

        let empty_messages = vec![provider::ChatMessage::User {
            content: provider::ChatContent::Text("hi".to_string()),
        }];
        let empty_req = make_req(empty_messages);
        let empty = StreamChatRequest::from_request(Region::Intl, &empty_req, 1_700_000_000_000);
        assert_eq!(serde_json::to_value(&empty.system).unwrap(), serde_json::json!(""));

        let single_messages = vec![
            provider::ChatMessage::System { content: "only".to_string() },
            provider::ChatMessage::User {
                content: provider::ChatContent::Text("hi".to_string()),
            },
            provider::ChatMessage::System {
                content: "ignored-trailing".to_string(),
            },
        ];
        let single_req = make_req(single_messages);
        let single = StreamChatRequest::from_request(Region::Intl, &single_req, 1_700_000_000_000);
        assert_eq!(serde_json::to_value(&single.system).unwrap(), serde_json::json!("only"));

        let multi_messages = vec![
            provider::ChatMessage::System { content: "s1".to_string() },
            provider::ChatMessage::System { content: String::new() },
            provider::ChatMessage::System { content: "s2".to_string() },
            provider::ChatMessage::User {
                content: provider::ChatContent::Text("hi".to_string()),
            },
            provider::ChatMessage::System { content: "s3".to_string() },
        ];
        let multi_req = make_req(multi_messages);
        let multi = StreamChatRequest::from_request(Region::Intl, &multi_req, 1_700_000_000_000);
        assert_eq!(
            serde_json::to_value(&multi.system).unwrap(),
            serde_json::json!([
                {"type": "text", "text": "s1"},
                {"type": "text", "text": "s2"}
            ])
        );
    }

    #[test]
    fn test_finish_business_serializes_exact_key_order() {
        let start = BusinessContext {
            product: BUSINESS_PRODUCT,
            version: CLI_VERSION,
            kind: BUSINESS_TYPE,
            id: "req-set-1".to_string(),
            name: "hello".to_string(),
            begin_at: 1_700_000_000_000,
            stage: "start",
            model_key: "ultimate".to_string(),
        };

        let payload = FinishBusinessPayload {
            event_time: 1_700_000_001_000,
            event_type: "BUSINESS_FINISH",
            aid: "",
            rid: "rid-1".to_string(),
            oid: "",
            yid: "",
            uid: "",
            event_data: FinishBusinessData {
                session_id: "sess-1",
                business: start.finish(1_700_000_000_999),
            },
        };

        let json_str = serde_json::to_string(&payload.event_data.business).unwrap();
        assert_eq!(payload.event_data.business.stage, "complete");

        let expected_keys = ["product", "version", "type", "id", "model_key", "begin_at", "end_at", "stage", "name"];
        let mut last_pos = 0usize;
        for key in expected_keys {
            let needle = format!("\"{key}\":");
            let pos = json_str[last_pos..].find(&needle).expect("finish business key should appear in order");
            last_pos += pos + needle.len();
        }
    }
}
