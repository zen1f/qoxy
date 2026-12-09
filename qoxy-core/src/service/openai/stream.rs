//! 上游 `ChatStream` 到 OpenAI 流式分块与非流式完整响应的转换

use std::collections::{BTreeMap, VecDeque};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures_util::{Stream, StreamExt};
use qoxy_openai::ApiError;
use qoxy_openai::chat as oai;
use qoxy_provider as provider;

use crate::Error;
use crate::activity::InFlightRequestGuard;
use crate::auth::AccountAuth;

/// 将上游事件流转换为 OpenAI SSE 增量块流
pub(super) struct ChatChunkStream {
    id: String,
    model: String,
    created: i64,
    include_usage: bool,

    auth: Arc<AccountAuth>,
    queue: VecDeque<Result<oai::ChatCompletionChunk, ApiError>>,
    finished: bool,
    upstream: provider::ChatStream,
    role_sent: bool,
    request_guard: Option<InFlightRequestGuard>,
}

struct ToolCallAccumulator {
    id: String,
    kind: String,
    call_id: Option<String>,

    name: String,
    arguments: String,
}

impl ChatChunkStream {
    pub(super) fn new(
        upstream: provider::ChatStream,
        auth: Arc<AccountAuth>,
        id: String,
        created: i64,
        model: String,
        include_usage: bool,
        request_guard: Option<InFlightRequestGuard>,
    ) -> Self {
        Self {
            id,
            auth,
            model,
            created,
            upstream,
            include_usage,
            request_guard,
            role_sent: false,
            finished: false,
            queue: VecDeque::new(),
        }
    }

    fn push_delta(&mut self, mut delta: oai::StreamDelta, finish_reason: Option<String>) {
        if !self.role_sent && delta.role.is_none() && (delta.content.is_some() || delta.reasoning_content.is_some() || delta.tool_calls.is_some()) {
            self.role_sent = true;
            delta.role = Some("assistant");
        }
        let chunk = oai::ChatCompletionChunk {
            id: self.id.clone(),
            object: "chat.completion.chunk",
            created: self.created,
            model: self.model.clone(),
            choices: vec![oai::ChunkChoice {
                delta,
                finish_reason,
                index: 0,
            }],
            usage: None,
        };
        self.queue.push_back(Ok(chunk));
    }

    fn enqueue_event(&mut self, ev: provider::ChatEvent) {
        match ev {
            provider::ChatEvent::ResponseId(_) => {}
            provider::ChatEvent::ContentDelta(text) => {
                let delta = oai::StreamDelta {
                    content: Some(text),
                    ..oai::StreamDelta::default()
                };
                self.push_delta(delta, None);
            }
            provider::ChatEvent::ReasoningDelta { text, .. } => {
                if let Some(reasoning) = text {
                    let delta = oai::StreamDelta {
                        reasoning_content: Some(reasoning),
                        ..oai::StreamDelta::default()
                    };
                    self.push_delta(delta, None);
                }
            }
            provider::ChatEvent::ToolCallDelta(deltas) => {
                let mapped: Vec<oai::ToolCallChunk> = deltas
                    .into_iter()
                    .map(|tc| oai::ToolCallChunk {
                        index: tc.index,
                        id: tc.id.or(tc.call_id),
                        kind: tc.kind,
                        function: tc.function.map(|f| oai::FunctionCallChunk {
                            name: f.name,
                            arguments: f.arguments,
                        }),
                    })
                    .collect();
                let delta = oai::StreamDelta {
                    tool_calls: Some(mapped),
                    ..oai::StreamDelta::default()
                };
                self.push_delta(delta, None);
            }
            provider::ChatEvent::Finish(reason) => {
                self.push_delta(oai::StreamDelta::default(), Some(reason));
            }
            provider::ChatEvent::Usage(usage) => {
                if self.include_usage {
                    let chunk = oai::ChatCompletionChunk {
                        id: self.id.clone(),
                        object: "chat.completion.chunk",
                        created: self.created,
                        model: self.model.clone(),
                        choices: Vec::new(),
                        usage: Some(to_openai_usage(usage)),
                    };
                    self.queue.push_back(Ok(chunk));
                }
            }
            provider::ChatEvent::Metrics { first_token_ms, total_ms } => {
                tracing::debug!(first_token_ms, total_ms, "upstream stream metrics");
            }
            provider::ChatEvent::Error { code, message } => {
                tracing::error!(completion_id = %self.id, model = %self.model, code, message = %message, "upstream returned stream error");
                self.finished = true;
                self.request_guard.take();
                self.queue.push_back(Err(ApiError::Upstream(format!("[{code}] {message}"))));
            }
            provider::ChatEvent::Done => {
                self.finished = true;
                self.request_guard.take();
            }
        }
    }
}

impl Stream for ChatChunkStream {
    type Item = Result<oai::ChatCompletionChunk, ApiError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(chunk) = this.queue.pop_front() {
                return Poll::Ready(Some(chunk));
            }
            if this.finished {
                return Poll::Ready(None);
            }

            match this.upstream.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(ev))) => this.enqueue_event(ev),
                Poll::Ready(Some(Err(err))) => {
                    tracing::error!(completion_id = %this.id, model = %this.model, error = %err, "upstream chat stream failed");
                    if matches!(err, provider::ProviderError::InvalidGrant { .. }) {
                        this.auth.mark_expired();
                    }
                    this.finished = true;
                    this.request_guard.take();
                    return Poll::Ready(Some(Err(ApiError::from(Error::from(err)))));
                }
                Poll::Ready(None) => {
                    this.finished = true;
                    this.request_guard.take();
                    return Poll::Ready(None);
                }
            }
        }
    }
}

impl ToolCallAccumulator {
    fn new() -> Self {
        Self {
            id: String::new(),
            kind: String::from("function"),
            call_id: None,
            name: String::new(),
            arguments: String::new(),
        }
    }

    fn merge_delta(&mut self, delta: provider::ToolCallDelta) {
        if let Some(tc_id) = delta.id.filter(|s| !s.is_empty()) {
            self.id = tc_id;
        }

        if let Some(call_id) = delta.call_id.filter(|s| !s.is_empty()) {
            if self.id.is_empty() {
                self.id.clone_from(&call_id);
            }
            self.call_id = Some(call_id);
        }

        if let Some(kind) = delta.kind.filter(|s| !s.is_empty()) {
            self.kind = kind;
        }

        let Some(func) = delta.function else {
            return;
        };

        if let Some(name) = func.name {
            self.name.push_str(&name);
        }
        if let Some(args) = func.arguments {
            self.arguments.push_str(&args);
        }
    }
}

impl From<ToolCallAccumulator> for oai::ToolCall {
    fn from(tc: ToolCallAccumulator) -> Self {
        Self {
            id: tc.id,
            call_id: tc.call_id,
            kind: tc.kind,
            function: oai::FunctionCall {
                name: tc.name,
                arguments: tc.arguments,
            },
        }
    }
}

/// 消费完整上游事件流并聚合为非流式 OpenAI `ChatCompletion`
pub(super) async fn aggregate_completion(
    mut upstream: provider::ChatStream,
    auth: &AccountAuth,
    id: String,
    created: i64,
    model: String,
) -> Result<oai::ChatCompletion, ApiError> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut signature: Option<String> = None;
    let mut reasoning_item: Option<serde_json::Value> = None;
    let mut tool_calls_map: BTreeMap<u32, ToolCallAccumulator> = BTreeMap::new();
    let mut finish_reason: Option<String> = None;
    let mut usage: Option<oai::Usage> = None;

    while let Some(upstream_event) = upstream.next().await {
        let ev = match upstream_event {
            Ok(ev) => ev,
            Err(err) => {
                tracing::error!(completion_id = %id, model = %model, error = %err, "upstream chat stream failed");
                if matches!(err, provider::ProviderError::InvalidGrant { .. }) {
                    auth.mark_expired();
                }
                return Err(ApiError::from(Error::from(err)));
            }
        };
        match ev {
            provider::ChatEvent::ResponseId(_) => {}
            provider::ChatEvent::ContentDelta(text) => content.push_str(&text),
            provider::ChatEvent::ReasoningDelta {
                text,
                signature: sig,
                reasoning_item: r_item,
            } => {
                if let Some(t) = text {
                    reasoning.push_str(&t);
                }
                if sig.is_some() {
                    signature = sig;
                }
                if r_item.is_some() {
                    reasoning_item = r_item;
                }
            }
            provider::ChatEvent::ToolCallDelta(deltas) => {
                for delta in deltas {
                    tool_calls_map.entry(delta.index).or_insert_with(ToolCallAccumulator::new).merge_delta(delta);
                }
            }
            provider::ChatEvent::Finish(reason) => finish_reason = Some(reason),
            provider::ChatEvent::Usage(u) => usage = Some(to_openai_usage(u)),
            provider::ChatEvent::Metrics { first_token_ms, total_ms } => {
                tracing::debug!(first_token_ms, total_ms, "upstream non-stream metrics");
            }
            provider::ChatEvent::Error { code, message } => {
                tracing::error!(completion_id = %id, model = %model, code, message = %message, "upstream returned stream error");
                return Err(ApiError::Upstream(format!("[{code}] {message}")));
            }
            provider::ChatEvent::Done => break,
        }
    }

    let tool_calls: Vec<oai::ToolCall> = tool_calls_map.into_values().map(oai::ToolCall::from).collect();

    let resolved_finish = finish_reason.or_else(|| Some(if tool_calls.is_empty() { "stop" } else { "tool_calls" }.to_string()));

    let message = oai::ResponseMessage {
        reasoning_item,
        role: "assistant",
        content: (!content.is_empty() || tool_calls.is_empty()).then_some(content),
        reasoning_content: (!reasoning.is_empty()).then_some(reasoning),
        reasoning_content_signature: signature,
        tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
    };

    Ok(oai::ChatCompletion {
        id,
        model,
        usage,
        created,
        object: "chat.completion",
        choices: vec![oai::Choice {
            message,
            index: 0,
            finish_reason: resolved_finish,
        }],
    })
}

fn to_openai_usage(u: provider::TokenUsage) -> oai::Usage {
    let prompt_tokens_details = u.prompt_tokens_details.and_then(|d| {
        d.cached_tokens.map(|cached_tokens| oai::PromptTokensDetails {
            cached_tokens: Some(cached_tokens),
        })
    });
    let completion_tokens_details = u.completion_tokens_details.and_then(|d| {
        d.reasoning_tokens.map(|reasoning_tokens| oai::CompletionTokensDetails {
            reasoning_tokens: Some(reasoning_tokens),
        })
    });
    oai::Usage {
        prompt_tokens_details,
        completion_tokens_details,
        prompt_tokens: u.prompt_tokens,
        completion_tokens: u.completion_tokens,
        total_tokens: u.total_tokens,
    }
}
