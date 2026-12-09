//! OpenAI `/v1/chat/completions` 服务实现（[`ChatService`]）

use std::borrow::Cow;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::http::HeaderMap;
use qoxy_openai::ApiError;
use qoxy_openai::chat as oai;
use qoxy_provider as provider;
use uuid::Uuid;

use super::stream::{ChatChunkStream, aggregate_completion};
use crate::Error;
use crate::activity::InFlightRequestTracker;
use crate::auth::AccountAuth;
use crate::model::ModelRegistry;
use crate::session::{SessionRequest, SessionRouter};

const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 32_000;
const USER_PREVIEW_MAX_CHARS: usize = 24;
const USER_INPUT_TAGS: &[&str] = &[
    "user_query",
    "user_request",
    "user_message",
    "user-query",
    "user-request",
    "user-message",
    "task",
    "prompt",
];

/// 实现 `qoxy_openai::chat::ChatService`
pub struct ChatService {
    auth: Arc<AccountAuth>,
    models: Arc<ModelRegistry>,
    sessions: Arc<SessionRouter>,
    in_flight: Option<Arc<InFlightRequestTracker>>,
}

impl ChatService {
    pub fn new(auth: Arc<AccountAuth>, models: Arc<ModelRegistry>, sessions: Arc<SessionRouter>) -> Self {
        Self {
            auth,
            models,
            sessions,
            in_flight: None,
        }
    }

    pub fn with_in_flight_tracker(mut self, tracker: Arc<InFlightRequestTracker>) -> Self {
        self.in_flight = Some(tracker);
        self
    }
}

#[async_trait]
impl oai::ChatService for ChatService {
    async fn chat_completions(&self, _headers: HeaderMap, req: oai::ChatCompletionRequest) -> Result<oai::ChatResponse, ApiError> {
        if req.messages.is_empty() {
            tracing::warn!(model = %req.model, "rejected chat completion: empty messages");
            return Err(ApiError::from(Error::InvalidInput("messages must not be empty".to_string())));
        }

        let model = match self.models.resolve(&req.model).await {
            Ok(model) => model,
            Err(err @ Error::ModelNotFound(_)) => {
                tracing::warn!(model = %req.model, error = %err, "model not found");
                return Err(ApiError::from(err));
            }
            Err(err) => {
                tracing::error!(model = %req.model, error = %err, "failed to resolve model");
                return Err(ApiError::from(err));
            }
        };
        let effective_effort = resolve_reasoning_effort(&model.model, req.reasoning_effort.as_deref()).inspect_err(|err| {
            tracing::warn!(model = %req.model, error = %err, "invalid reasoning_effort");
        })?;

        let response_model = req.model.clone();
        let is_stream = req.stream.unwrap_or(false);
        let include_usage = req.stream_options.as_ref().is_none_or(|opts| opts.include_usage);
        let prompt_cache_key = req.prompt_cache_key.clone();

        let messages = convert_messages(req.messages, model.model.is_vl);
        let preview = last_user_preview(&messages);
        let trace_id = qoxy_debug::RequestContext::current_trace_id();
        let request_guard = self.in_flight.as_ref().map(|tracker| tracker.begin(response_model.clone(), preview, trace_id));

        let session_req = SessionRequest {
            entry: &model,
            messages: &messages,
            conversation_key: prompt_cache_key.as_deref(),
        };
        let session = match self.sessions.acquire(&session_req).await {
            Ok(session) => session,
            Err(err) => {
                tracing::error!(model = %response_model, upstream_model = %model.upstream.key, error = %err, "failed to acquire session");
                return Err(ApiError::from(err));
            }
        };
        let session_id = session.id().to_owned();
        let upstream_model = model.upstream.key.clone();
        if let Some(guard) = &request_guard {
            guard.set_session_id(&session_id);
        }

        tracing::debug!(
            model = %response_model,
            upstream_model = %upstream_model,
            session_id = %session_id,
            stream = is_stream,
            message_count = messages.len(),
            "dispatching chat completion"
        );

        let max_tokens = req.max_completion_tokens.or(req.max_tokens).unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);
        let provider_req = provider::ChatRequest {
            messages,
            model: model.upstream,
            session_id: String::new(),
            tools: req.tools.unwrap_or_default(),
            parameters: provider::ChatParameters {
                max_tokens: Some(max_tokens),
                reasoning_effort: effective_effort,
                temperature: req.temperature,
                top_p: req.top_p,
                stop: req.stop.map(Vec::from),
                tool_choice: req.tool_choice,
            },
        };

        let upstream_stream = match session.stream_chat(provider_req).await {
            Ok(stream) => stream,
            Err(err) => {
                tracing::error!(
                    model = %response_model,
                    upstream_model = %upstream_model,
                    session_id = %session_id,
                    stream = is_stream,
                    error = %err,
                    "upstream chat request failed"
                );
                if matches!(err, provider::ProviderError::InvalidGrant { .. }) {
                    self.auth.mark_expired();
                }
                return Err(ApiError::from(Error::from(err)));
            }
        };
        let completion_id = format!("chatcmpl-{}", Uuid::new_v4().simple());
        let created = now_unix_secs();

        if is_stream {
            let chunk_stream =
                ChatChunkStream::new(upstream_stream, Arc::clone(&self.auth), completion_id, created, response_model, include_usage, request_guard);
            return Ok(oai::ChatResponse::Stream(Box::pin(chunk_stream)));
        }

        let completion = aggregate_completion(upstream_stream, &self.auth, completion_id, created, response_model).await?;
        Ok(oai::ChatResponse::Full(completion))
    }
}

fn convert_messages(raw: Vec<oai::RequestMessage>, is_vl: bool) -> Vec<provider::ChatMessage> {
    let mut out = Vec::with_capacity(raw.len());
    for msg in raw {
        match msg {
            oai::RequestMessage::System(m) => {
                out.push(provider::ChatMessage::System { content: m.content.as_text() });
            }
            oai::RequestMessage::Developer(m) => {
                out.push(provider::ChatMessage::System { content: m.content.as_text() });
            }
            oai::RequestMessage::User(m) => {
                let message = provider::ChatMessage::User {
                    content: convert_content(m.content, is_vl),
                };
                out.push(message);
            }
            oai::RequestMessage::Assistant(a) => {
                let tool_calls = a
                    .tool_calls
                    .unwrap_or_default()
                    .into_iter()
                    .map(|tc| provider::ChatToolCall {
                        id: tc.id,
                        call_id: tc.call_id,
                        kind: tc.kind,
                        function: provider::ChatToolFunction {
                            name: tc.function.name,
                            arguments: tc.function.arguments,
                        },
                    })
                    .collect();

                let message = provider::ChatMessage::Assistant {
                    tool_calls,
                    content: a.content.map(|c| convert_content(c, is_vl)),
                    reasoning_content: a.reasoning_content,
                    reasoning_signature: a.reasoning_content_signature,
                    reasoning_item: a.reasoning_item,
                };
                out.push(message);
            }
            oai::RequestMessage::Tool(t) => {
                let message = provider::ChatMessage::Tool {
                    tool_call_id: t.tool_call_id,
                    call_id: t.call_id,
                    is_error: t.is_error,
                    content: convert_content(t.content, is_vl),
                };
                out.push(message);
            }
        }
    }
    out
}

fn convert_content(content: oai::MessageContent, is_vl: bool) -> provider::ChatContent {
    match content {
        oai::MessageContent::Text(s) => provider::ChatContent::Text(s),
        oai::MessageContent::Parts(parts) => provider::ChatContent::Parts(
            parts
                .into_iter()
                .map(|part| match part {
                    oai::ContentPart::Text { text } => provider::ChatContentPart::Text(text),
                    oai::ContentPart::ImageUrl { image_url } => {
                        if is_vl {
                            provider::ChatContentPart::ImageUrl(provider::ChatImageUrl {
                                url: image_url.url,
                                detail: image_url.detail,
                            })
                        } else {
                            provider::ChatContentPart::Text("[Image omitted: model does not support vision]".to_string())
                        }
                    }
                })
                .collect(),
        ),
    }
}

fn now_unix_secs() -> i64 {
    i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())).unwrap_or(0)
}

/// 提取最后一条非空用户消息的单行截断预览（最多 24 字符）
fn last_user_preview(messages: &[provider::ChatMessage]) -> Option<String> {
    let raw = messages.iter().rev().find_map(|message| {
        let provider::ChatMessage::User { content } = message else {
            return None;
        };

        match content {
            provider::ChatContent::Text(text) => extract_user_text(text),
            provider::ChatContent::Parts(parts) => {
                let mut extracted = parts.iter().filter_map(|part| match part {
                    provider::ChatContentPart::Text(text) => extract_user_text(text),
                    provider::ChatContentPart::ImageUrl(_) => None,
                });
                let first = extracted.next()?;
                let Some(second) = extracted.next() else {
                    return Some(first);
                };

                let mut joined = first.into_owned();
                joined.push(' ');
                joined.push_str(&second);
                for rest in extracted {
                    joined.push(' ');
                    joined.push_str(&rest);
                }
                Some(Cow::Owned(joined))
            }
        }
    })?;

    let mut chars = raw.split_whitespace().enumerate().flat_map(|(idx, word)| (idx > 0).then_some(' ').into_iter().chain(word.chars()));

    let prefix: String = chars.by_ref().take(USER_PREVIEW_MAX_CHARS).collect();
    if prefix.is_empty() {
        return None;
    }

    if chars.next().is_some() {
        return Some(format!("{prefix}…"));
    }

    Some(prefix)
}

fn extract_user_text(text: &str) -> Option<Cow<'_, str>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    if !trimmed.contains('<') {
        return Some(Cow::Borrowed(trimmed));
    }

    let mut current = trimmed;
    let mut from_input_tag = false;

    for _ in 0..4 {
        let mut rest = current.trim_start();
        let mut last_input: Option<&str> = None;
        let mut plain_parts: Vec<&str> = Vec::new();

        while !rest.is_empty() {
            if let Some((tag, inner, after)) = take_xml_block(rest) {
                let inner = inner.trim();
                if !inner.is_empty() && USER_INPUT_TAGS.iter().any(|candidate| candidate.eq_ignore_ascii_case(tag)) {
                    last_input = Some(inner);
                }
                rest = after.trim_start();
                continue;
            }

            let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
            let line = line.trim();
            if !line.is_empty() {
                plain_parts.push(line);
            }
            rest = after.trim_start();
        }

        if let Some(inner) = last_input {
            current = inner;
            from_input_tag = true;
            continue;
        }

        if plain_parts.len() == 1 {
            return Some(Cow::Borrowed(plain_parts[0]));
        }

        if !plain_parts.is_empty() {
            return Some(Cow::Owned(plain_parts.join(" ")));
        }

        return from_input_tag.then_some(Cow::Borrowed(current));
    }

    from_input_tag.then_some(Cow::Borrowed(current))
}

fn take_xml_block(text: &str) -> Option<(&str, &str, &str)> {
    let after_lt = text.strip_prefix('<')?;
    if !after_lt.as_bytes().first().is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_') {
        return None;
    }

    let name_len = after_lt.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')).count();
    let (name, after_name) = after_lt.split_at(name_len);

    let body = match after_name.as_bytes().first() {
        Some(b'>') => &after_name[1..],
        Some(b'/') if after_name.as_bytes().get(1) == Some(&b'>') => return Some((name, "", &after_name[2..])),
        Some(byte) if byte.is_ascii_whitespace() => {
            let gt = after_name.find('>')?;
            if after_name[..gt].contains('<') {
                return None;
            }
            if after_name.as_bytes()[gt - 1] == b'/' {
                return Some((name, "", &after_name[gt + 1..]));
            }
            &after_name[gt + 1..]
        }
        _ => return None,
    };

    let name_bytes = name.as_bytes();
    let mut depth = 1usize;
    let mut cursor = 0usize;

    while let Some(rel) = body[cursor..].find('<') {
        let pos = cursor + rel;
        let tail = &body[pos + 1..];

        if let Some(close_tail) = tail.strip_prefix('/')
            && close_tail.as_bytes().get(..name_len).is_some_and(|slice| slice.eq_ignore_ascii_case(name_bytes))
            && close_tail.as_bytes().get(name_len) == Some(&b'>')
        {
            depth -= 1;
            if depth == 0 {
                return Some((name, &body[..pos], &close_tail[name_len + 1..]));
            }
            cursor = pos + 2 + name_len + 1;
            continue;
        }

        if tail.as_bytes().get(..name_len).is_some_and(|slice| slice.eq_ignore_ascii_case(name_bytes)) {
            let after_open = &tail[name_len..];
            let nested_gt = match after_open.as_bytes().first() {
                Some(b'>') => Some(0),
                Some(byte) if byte.is_ascii_whitespace() => {
                    after_open.find('>').filter(|&idx| !after_open[..idx].contains('<') && after_open.as_bytes()[idx - 1] != b'/')
                }
                _ => None,
            };
            if let Some(gt) = nested_gt {
                depth += 1;
                cursor = pos + 1 + name_len + gt + 1;
                continue;
            }
        }

        cursor = pos + 1;
    }

    None
}

/// 计算目标模型实际生效的思考档位：请求为空或不在支持列表内时使用默认档位
fn resolve_reasoning_effort(model: &provider::Model, requested: Option<&str>) -> Result<Option<String>, Error> {
    let Some(req) = requested else {
        return Ok(model.default_reasoning_effort.clone());
    };

    if req.is_empty() {
        return Ok(model.default_reasoning_effort.clone());
    }

    Ok(model.supported_reasoning_efforts.iter().find(|e| e.as_str() == req).cloned().or_else(|| model.default_reasoning_effort.clone()))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use futures_util::StreamExt;
    use oai::ChatService as _;
    use provider::{AuthProvider, LoginSession, Model, ModelCatalog, ModelProvider as UpstreamModelProvider, ProviderError};

    use super::*;
    use crate::auth::{AccountRegion, AuthService, AuthState};
    use crate::model::{AliasModelProvider, ModelProvider as CoreModelProvider, UpstreamModelProvider as CoreUpstreamModelProvider};
    use crate::session::{ChatSessionPool, SessionPool};

    fn make_registry(models: Vec<Model>, aliases: HashMap<String, String>, auth: Arc<AccountAuth>) -> Arc<ModelRegistry> {
        let upstream: Arc<dyn CoreModelProvider> = Arc::new(CoreUpstreamModelProvider::new(Arc::new(StubModelProvider(models)), auth));
        let mut providers: Vec<Arc<dyn CoreModelProvider>> = Vec::new();
        if !aliases.is_empty() {
            providers.push(Arc::new(AliasModelProvider::new(aliases, vec![Arc::clone(&upstream)])));
        }
        providers.push(upstream);
        Arc::new(ModelRegistry::new(providers))
    }

    fn make_sessions(chat: Arc<dyn provider::ChatProvider>, sticky: bool) -> Arc<SessionRouter> {
        let fallback: Arc<dyn SessionPool> = Arc::new(ChatSessionPool::new(sticky, chat));
        Arc::new(SessionRouter::new(fallback, Vec::new()))
    }

    struct FixedAuthProvider;

    struct StubModelProvider(Vec<Model>);

    #[async_trait]
    impl AuthProvider for FixedAuthProvider {
        async fn state(&self) -> AuthState {
            AuthState::Authenticated { region: AccountRegion::Intl }
        }

        async fn begin_login(&self, _region: AccountRegion) -> Result<Box<dyn LoginSession>, ProviderError> {
            Err(ProviderError::Unauthenticated)
        }

        async fn logout(&self) -> Result<bool, ProviderError> {
            Ok(false)
        }
    }

    #[async_trait]
    impl UpstreamModelProvider for StubModelProvider {
        async fn list_models(&self) -> Result<ModelCatalog, ProviderError> {
            let mut groups = HashMap::new();
            groups.insert("assistant".to_string(), self.0.clone());
            Ok(ModelCatalog { groups })
        }
    }

    struct StubChatProvider {
        captured: Mutex<Option<provider::ChatRequest>>,
        events: Vec<provider::ChatEvent>,
    }

    #[async_trait]
    impl provider::ChatProvider for StubChatProvider {
        async fn stream_chat(&self, req: &provider::ChatRequest) -> Result<provider::ChatStream, ProviderError> {
            *self.captured.lock().unwrap() = Some(req.clone());
            let items: Vec<Result<provider::ChatEvent, ProviderError>> = self.events.clone().into_iter().map(Ok).collect();
            Ok(Box::pin(futures_util::stream::iter(items)))
        }
    }

    fn sample_ultimate_model() -> Model {
        Model {
            key: "ultimate".to_string(),
            display_name: "Ultimate".to_string(),
            source: "system".to_string(),
            format: "openai".to_string(),
            is_vl: true,
            is_reasoning: true,
            enable: true,
            max_input_tokens: Some(1_000_000),
            default_context_window: Some(200_000),
            supported_reasoning_efforts: vec!["none".to_string(), "low".to_string(), "high".to_string()],
            default_reasoning_effort: Some("high".to_string()),
            ..Model::default()
        }
    }

    fn sample_non_vl_model() -> Model {
        Model {
            key: "text-only".to_string(),
            display_name: "Text Only".to_string(),
            is_vl: false,
            is_reasoning: false,
            enable: true,
            ..Model::default()
        }
    }

    #[tokio::test]
    async fn test_non_stream_aggregates_content_reasoning_tool_calls_and_usage() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider)).await);
        let mut aliases = HashMap::new();
        aliases.insert("qoder-ult".to_string(), "ultimate".to_string());
        let model_registry = make_registry(vec![sample_ultimate_model()], aliases, Arc::clone(&auth));

        let upstream = Arc::new(StubChatProvider {
            captured: Mutex::new(None),
            events: vec![
                provider::ChatEvent::ResponseId("resp_ignore".to_string()),
                provider::ChatEvent::ReasoningDelta {
                    text: Some("think ".to_string()),
                    signature: Some("QE:sig".to_string()),
                    reasoning_item: None,
                },
                provider::ChatEvent::ReasoningDelta {
                    text: Some("more".to_string()),
                    signature: None,
                    reasoning_item: None,
                },
                provider::ChatEvent::ContentDelta("hello ".to_string()),
                provider::ChatEvent::ContentDelta("world".to_string()),
                provider::ChatEvent::ToolCallDelta(vec![provider::ToolCallDelta {
                    index: 0,
                    id: Some("toolu_1".to_string()),
                    call_id: None,
                    kind: Some("function".to_string()),
                    function: Some(provider::ToolFunctionDelta {
                        name: Some("get_weather".to_string()),
                        arguments: Some(r#"{"city":"#.to_string()),
                    }),
                }]),
                provider::ChatEvent::ToolCallDelta(vec![provider::ToolCallDelta {
                    index: 0,
                    id: None,
                    call_id: None,
                    kind: None,
                    function: Some(provider::ToolFunctionDelta {
                        name: None,
                        arguments: Some(r#""BJ"}"#.to_string()),
                    }),
                }]),
                provider::ChatEvent::Finish("tool_calls".to_string()),
                provider::ChatEvent::Usage(provider::TokenUsage {
                    prompt_tokens: 10,
                    completion_tokens: 20,
                    total_tokens: 30,
                    prompt_tokens_details: Some(provider::PromptTokensDetails {
                        cached_tokens: Some(4),
                        cacheable_tokens: None,
                    }),
                    completion_tokens_details: Some(provider::CompletionTokensDetails { reasoning_tokens: Some(8) }),
                }),
                provider::ChatEvent::Done,
            ],
        });

        let svc = ChatService::new(auth, model_registry, make_sessions(upstream.clone(), true));
        let req = oai::ChatCompletionRequest {
            model: "qoder-ult".to_string(),
            messages: vec![
                oai::RequestMessage::System(oai::SystemMessage {
                    content: oai::MessageContent::Text("sys prompt".to_string()),
                    name: None,
                }),
                oai::RequestMessage::User(oai::UserMessage {
                    content: oai::MessageContent::Parts(vec![
                        oai::ContentPart::Text { text: "look".to_string() },
                        oai::ContentPart::ImageUrl {
                            image_url: oai::ImageUrl {
                                url: "data:image/png;base64,AAA".to_string(),
                                detail: None,
                            },
                        },
                    ]),
                    name: None,
                }),
            ],
            stream: Some(false),
            max_tokens: None,
            max_completion_tokens: Some(4096),
            temperature: Some(0.2),
            top_p: None,
            stop: None,
            tools: None,
            tool_choice: None,
            reasoning_effort: Some("none".to_string()),
            stream_options: None,
            prompt_cache_key: Some("cache-1".to_string()),
        };

        let resp = svc.chat_completions(HeaderMap::new(), req).await.unwrap();
        let oai::ChatResponse::Full(done) = resp else {
            unreachable!("expected non-stream Full response");
        };

        assert_eq!(done.model, "qoder-ult");
        let choice = &done.choices[0];
        assert_eq!(choice.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(choice.message.reasoning_content.as_deref(), Some("think more"));
        assert_eq!(choice.message.reasoning_content_signature.as_deref(), Some("QE:sig"));
        assert_eq!(choice.message.content.as_deref(), Some("hello world"));
        let calls = choice.message.tool_calls.as_ref().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "toolu_1");
        assert_eq!(calls[0].function.arguments, r#"{"city":"BJ"}"#);

        let usage = done.usage.unwrap();
        assert_eq!(usage.prompt_tokens_details.unwrap().cached_tokens, Some(4));
        assert_eq!(usage.completion_tokens_details.unwrap().reasoning_tokens, Some(8));

        let captured = upstream.captured.lock().unwrap().clone().unwrap();
        assert_eq!(captured.model.key, "ultimate");
        assert_eq!(captured.parameters.max_tokens, Some(4096));
        assert_eq!(captured.parameters.reasoning_effort.as_deref(), Some("none"));
    }

    #[tokio::test]
    async fn test_non_vl_model_strips_images_and_invalid_effort_falls_back_to_default() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider)).await);
        let model_registry = make_registry(vec![sample_ultimate_model(), sample_non_vl_model()], HashMap::new(), Arc::clone(&auth));
        let upstream = Arc::new(StubChatProvider {
            captured: Mutex::new(None),
            events: vec![
                provider::ChatEvent::ResponseId("resp_stream".to_string()),
                provider::ChatEvent::ContentDelta("ok".to_string()),
                provider::ChatEvent::Done,
            ],
        });
        let svc = ChatService::new(auth, model_registry, make_sessions(upstream.clone(), true));

        let bad_req = oai::ChatCompletionRequest {
            model: "ultimate".to_string(),
            messages: vec![oai::RequestMessage::User(oai::UserMessage {
                content: oai::MessageContent::Text("hi".to_string()),
                name: None,
            })],
            stream: Some(true),
            max_tokens: None,
            max_completion_tokens: None,
            temperature: None,
            top_p: None,
            stop: None,
            tools: None,
            tool_choice: None,
            reasoning_effort: Some("turbo".to_string()),
            stream_options: None,
            prompt_cache_key: None,
        };
        let oai::ChatResponse::Stream(mut fallback_stream) = svc.chat_completions(HeaderMap::new(), bad_req).await.unwrap() else {
            unreachable!("expected stream");
        };
        while fallback_stream.next().await.is_some() {}

        let fallback_captured = upstream.captured.lock().unwrap().clone().unwrap();
        assert_eq!(fallback_captured.parameters.reasoning_effort.as_deref(), Some("high"));

        let img_req = oai::ChatCompletionRequest {
            model: "text-only".to_string(),
            messages: vec![oai::RequestMessage::User(oai::UserMessage {
                content: oai::MessageContent::Parts(vec![oai::ContentPart::ImageUrl {
                    image_url: oai::ImageUrl {
                        url: "data:image/png;base64,AAA".to_string(),
                        detail: None,
                    },
                }]),
                name: None,
            })],
            stream: Some(true),
            max_tokens: None,
            max_completion_tokens: None,
            temperature: None,
            top_p: None,
            stop: None,
            tools: None,
            tool_choice: None,
            reasoning_effort: None,
            stream_options: Some(oai::StreamOptions { include_usage: false }),
            prompt_cache_key: None,
        };
        let oai::ChatResponse::Stream(mut stream) = svc.chat_completions(HeaderMap::new(), img_req).await.unwrap() else {
            unreachable!("expected stream");
        };
        while stream.next().await.is_some() {}

        let captured = upstream.captured.lock().unwrap().clone().unwrap();
        assert!(matches!(
            &captured.messages[0],
            provider::ChatMessage::User { content: provider::ChatContent::Parts(parts) }
            if matches!(&parts[0], provider::ChatContentPart::Text(t) if t.contains("omitted"))
        ));
    }

    #[tokio::test]
    async fn test_chat_invalid_grant_marks_auth_expired_in_start_and_stream() {
        struct FailStartChatProvider;

        #[async_trait]
        impl provider::ChatProvider for FailStartChatProvider {
            async fn stream_chat(&self, _req: &provider::ChatRequest) -> Result<provider::ChatStream, ProviderError> {
                Err(ProviderError::InvalidGrant { detail: "revoked".to_string() })
            }
        }

        struct FailMidStreamChatProvider;

        #[async_trait]
        impl provider::ChatProvider for FailMidStreamChatProvider {
            async fn stream_chat(&self, _req: &provider::ChatRequest) -> Result<provider::ChatStream, ProviderError> {
                let items = vec![Err(ProviderError::InvalidGrant {
                    detail: "revoked mid-stream".to_string(),
                })];
                Ok(Box::pin(futures_util::stream::iter(items)))
            }
        }

        let make_req = |stream: bool| oai::ChatCompletionRequest {
            model: "ultimate".to_string(),
            messages: vec![oai::RequestMessage::User(oai::UserMessage {
                content: oai::MessageContent::Text("hi".to_string()),
                name: None,
            })],
            stream: Some(stream),
            max_tokens: None,
            max_completion_tokens: None,
            temperature: None,
            top_p: None,
            stop: None,
            tools: None,
            tool_choice: None,
            reasoning_effort: None,
            stream_options: None,
            prompt_cache_key: None,
        };

        // stream_chat 直接返回 InvalidGrant
        let auth1 = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider)).await);
        let models1 = make_registry(vec![sample_ultimate_model()], HashMap::new(), Arc::clone(&auth1));
        let svc1 = ChatService::new(Arc::clone(&auth1), models1, make_sessions(Arc::new(FailStartChatProvider), false));
        assert!(svc1.chat_completions(HeaderMap::new(), make_req(false)).await.is_err());
        assert_eq!(auth1.state(), AuthState::Expired);

        // 流读取期间收到 InvalidGrant
        let auth2 = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider)).await);
        let models2 = make_registry(vec![sample_ultimate_model()], HashMap::new(), Arc::clone(&auth2));
        let svc2 = ChatService::new(Arc::clone(&auth2), models2, make_sessions(Arc::new(FailMidStreamChatProvider), false));
        let oai::ChatResponse::Stream(mut stream) = svc2.chat_completions(HeaderMap::new(), make_req(true)).await.unwrap() else {
            unreachable!("expected stream");
        };
        assert!(stream.next().await.unwrap().is_err());
        assert_eq!(auth2.state(), AuthState::Expired);
    }

    #[tokio::test]
    async fn test_chat_tracks_in_flight_request_with_last_user_preview_until_stream_ends() {
        use crate::activity::InFlightRequestService;

        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider)).await);
        let model_registry = make_registry(vec![sample_ultimate_model()], HashMap::new(), Arc::clone(&auth));
        let upstream = Arc::new(StubChatProvider {
            captured: Mutex::new(None),
            events: vec![provider::ChatEvent::ContentDelta("chunk-1".to_string()), provider::ChatEvent::Done],
        });
        let tracker = InFlightRequestTracker::new();
        let svc = ChatService::new(auth, model_registry, make_sessions(upstream, true)).with_in_flight_tracker(Arc::clone(&tracker));

        let req = oai::ChatCompletionRequest {
            model: "ultimate".to_string(),
            messages: vec![
                oai::RequestMessage::System(oai::SystemMessage {
                    content: oai::MessageContent::Text("system".to_string()),
                    name: None,
                }),
                oai::RequestMessage::User(oai::UserMessage {
                    content: oai::MessageContent::Text("第一条消息".to_string()),
                    name: None,
                }),
                oai::RequestMessage::User(oai::UserMessage {
                    content: oai::MessageContent::Text("  最后一条\n  用户问题超过二十四个字符的截断测试内容在这里  ".to_string()),
                    name: None,
                }),
            ],
            stream: Some(true),
            max_tokens: None,
            max_completion_tokens: None,
            temperature: None,
            top_p: None,
            stop: None,
            tools: None,
            tool_choice: None,
            reasoning_effort: None,
            stream_options: None,
            prompt_cache_key: Some("cache-key-1".to_string()),
        };

        let oai::ChatResponse::Stream(mut stream) = svc.chat_completions(HeaderMap::new(), req).await.unwrap() else {
            unreachable!("expected stream");
        };

        let active = tracker.snapshot();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].model, "ultimate");
        assert!(active[0].session_id.is_some());
        assert_eq!(active[0].preview.as_deref(), Some("最后一条 用户问题超过二十四个字符的截断测试内容…"));

        while stream.next().await.is_some() {}
        assert!(tracker.snapshot().is_empty());
    }

    #[test]
    fn test_last_user_preview_extracts_real_prompt_across_agent_wrappers() {
        let user_text = |text: &str| provider::ChatMessage::User {
            content: provider::ChatContent::Text(text.to_owned()),
        };

        // Cursor 风格：前置上下文块 + 末尾 <user_query>
        let cursor = user_text(
            "<open_and_recently_viewed_files>\n- /a/b.rs\n</open_and_recently_viewed_files>\n\
             <system_reminder>\nYou are in Agent Mode\n</system_reminder>\n\
             <timestamp>2026-12-09</timestamp>\n\
             <user_query>\n帮我修一下 menubar 的预览\n</user_query>",
        );
        assert_eq!(last_user_preview(&[cursor]).as_deref(), Some("帮我修一下 menubar 的预览"));

        // <user_query> 内部还嵌套元数据块
        let nested_in_query = user_text("<user_query>\n<attached_files>a.rs</attached_files>\n检查重试逻辑\n</user_query>");
        assert_eq!(last_user_preview(&[nested_in_query]).as_deref(), Some("检查重试逻辑"));

        // <rules> 内部出现假 <user_query> 示例时不被误匹配
        let fake_inside_rules = user_text("<rules>示例：<user_query>假问题</user_query></rules>\n真正的问题在这里");
        assert_eq!(last_user_preview(&[fake_inside_rules]).as_deref(), Some("真正的问题在这里"));

        // Claude Code / Codex 风格：同字符串前后置 XML 噪声块 + 裸正文
        let claude_leading = user_text("<system-reminder data-role=\"ctx\">\nremember\n</system-reminder>\n修一下超时问题");
        assert_eq!(last_user_preview(&[claude_leading]).as_deref(), Some("修一下超时问题"));

        let claude_trailing = user_text("hi\n<system-reminder>\nremember\n</system-reminder>");
        assert_eq!(last_user_preview(&[claude_trailing]).as_deref(), Some("hi"));

        // Parts 分块：过滤纯噪声块，保留真实文本块
        let parts_msg = provider::ChatMessage::User {
            content: provider::ChatContent::Parts(vec![
                provider::ChatContentPart::Text("<system-reminder>noise</system-reminder>".to_owned()),
                provider::ChatContentPart::Text("分块里的真实问题".to_owned()),
            ]),
        };
        assert_eq!(last_user_preview(&[parts_msg]).as_deref(), Some("分块里的真实问题"));

        // 大写标签与 <task>
        let upper_request = user_text("<USER_REQUEST>\n检查状态栏\n</USER_REQUEST>\n<ADDITIONAL_METADATA>meta</ADDITIONAL_METADATA>");
        assert_eq!(last_user_preview(&[upper_request]).as_deref(), Some("检查状态栏"));

        let cline_task = user_text("<task>修复路由分发</task>\n<environment_details>cwd</environment_details>");
        assert_eq!(last_user_preview(&[cline_task]).as_deref(), Some("修复路由分发"));

        // 行内 HTML 与泛型保留原样
        let inline_html = user_text("帮我看下 <div>hello</div> 为什么不对齐");
        assert_eq!(last_user_preview(&[inline_html]).as_deref(), Some("帮我看下 <div>hello</div> 为什…"));

        let generics = user_text("fn foo<T>(x: T)");
        assert_eq!(last_user_preview(&[generics]).as_deref(), Some("fn foo<T>(x: T)"));

        // 尾条纯元数据消息回退到前一条 user 消息；全部纯元数据则返回 None
        let fallback_prev = [user_text("上一轮真实问题"), user_text("<system-reminder>only noise</system-reminder>")];
        assert_eq!(last_user_preview(&fallback_prev).as_deref(), Some("上一轮真实问题"));

        let only_noise = [user_text("<system-reminder>only noise</system-reminder>")];
        assert_eq!(last_user_preview(&only_noise), None);

        // 畸形闭合、自闭合、UTF-8 边界不 panic、不死循环
        let malformed = user_text("<open>未闭合内容 </中文> <br/> <tag attr=\"1\"/>");
        assert_eq!(last_user_preview(&[malformed]).as_deref(), Some("<open>未闭合内容 </中文> <br/> …"));

        let deep_raw = "<user_query><user_query><user_query><user_query><user_query>深层</user_query></user_query></user_query></user_query></user_query>";
        let deep_nested = user_text(deep_raw);
        assert_eq!(last_user_preview(&[deep_nested]).as_deref(), Some("<user_query>深层</user_que…"));
    }
}
