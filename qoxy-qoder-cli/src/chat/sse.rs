//! Qoder CLI SSE 零拷贝增量解帧状态机（`chat` 子域私有）
//!
//! 将底层字节流解帧为 `qoxy_provider::ChatStream`，覆盖：
//! - 外层 `ChatResponse` 与内层 `StreamedChatResponsePayload` 解包；
//! - 特殊控制帧（`[NOT_EXCEED_QUOTA]` / `[EXCEED_QUOTA]` / `[NOTIFICATIONS]#` / 耗时统计）；
//! - 双上游兼容（Anthropic `toolu_*` + `QE:` 签名；OpenAI Responses `fc_*`/`call_*` + `reasoning_item` + `reasoning_tokens`）；
//! - 业务错误拦截与正常完成回调钩子（用于触发异步 `business/finish`）。

use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::{Bytes, BytesMut};
use futures_util::Stream;
use qoxy_provider as provider;
use serde::Deserialize;

use crate::Error;

type CompletionHook = Box<dyn FnOnce() + Send>;

/// 维护单次流内工具调用的槽位索引，修正上游多工具并发调用时缺失或重复 `index`
struct ToolCallIndexTable {
    next_index: u32,
    active_index: Option<u32>,

    by_id: HashMap<String, u32>,
    by_raw_index: HashMap<u32, u32>,
}

/// 基于 `BytesMut` 的零拷贝 SSE 行切分与解帧状态机
struct SseDecoder {
    buf: BytesMut,
    done_emitted: bool,
    pending_event: Option<String>,
    response_id_emitted: bool,

    tool_call_indices: ToolCallIndexTable,
}

pub(super) struct SseChatStream {
    eof: bool,
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, Error>> + Send>>,
    queue: VecDeque<provider::ChatEvent>,
    decoder: SseDecoder,
    had_error: bool,

    on_complete: Option<CompletionHook>,
}

#[derive(Deserialize)]
struct ToolFunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Deserialize)]
struct ToolCallDelta {
    #[serde(default)]
    id: Option<String>,
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    index: Option<u32>,
    #[serde(default)]
    call_id: Option<String>,
    #[serde(default)]
    function: Option<ToolFunctionDelta>,
}

#[derive(Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<ToolCallDelta>,

    #[serde(default)]
    signature: Option<String>,
    #[serde(default)]
    reasoning_item: Option<serde_json::Value>,
    #[serde(default)]
    reasoning_content: Option<String>,
}

#[derive(Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Option<StreamDelta>,
    #[serde(default)]
    message: Option<StreamDelta>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: Option<u64>,
    #[serde(default)]
    cacheable_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct CompletionTokensDetails {
    #[serde(default)]
    reasoning_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct TokenUsage {
    #[serde(default)]
    total_tokens: u64,
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,

    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(default)]
    completion_tokens_details: Option<CompletionTokensDetails>,
}

#[derive(Deserialize)]
struct StreamPayload {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    usage: Option<TokenUsage>,
    #[serde(default)]
    choices: Vec<StreamChoice>,
}

impl SseChatStream {
    pub(super) fn new<S>(stream: S, on_complete: Option<CompletionHook>) -> Self
    where
        S: Stream<Item = Result<Bytes, Error>> + Send + 'static,
    {
        Self {
            on_complete,
            eof: false,
            inner: Box::pin(stream),
            queue: VecDeque::new(),
            decoder: SseDecoder::new(),
            had_error: false,
        }
    }
}

impl Stream for SseChatStream {
    type Item = Result<provider::ChatEvent, provider::ProviderError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(ev) = this.queue.pop_front() {
                match &ev {
                    provider::ChatEvent::Error { .. } => {
                        this.had_error = true;
                        this.on_complete = None;
                    }
                    provider::ChatEvent::Done if !this.had_error => {
                        if let Some(hook) = this.on_complete.take() {
                            hook();
                        }
                    }
                    _ => {}
                }
                return Poll::Ready(Some(Ok(ev)));
            }

            if this.eof {
                return Poll::Ready(None);
            }

            match this.inner.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(chunk))) => {
                    this.decoder.push_chunk(&chunk, &mut this.queue);
                }
                Poll::Ready(Some(Err(err))) => {
                    this.eof = true;
                    this.had_error = true;
                    this.on_complete = None;
                    return Poll::Ready(Some(Err(provider::ProviderError::from(err))));
                }
                Poll::Ready(None) => {
                    this.eof = true;
                    this.decoder.finish(&mut this.queue);
                }
            }
        }
    }
}

impl SseDecoder {
    fn new() -> Self {
        Self {
            buf: BytesMut::new(),
            done_emitted: false,
            pending_event: None,
            response_id_emitted: false,
            tool_call_indices: ToolCallIndexTable::new(),
        }
    }

    fn push_chunk(&mut self, chunk: &[u8], out: &mut VecDeque<provider::ChatEvent>) {
        self.buf.extend_from_slice(chunk);
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line_bytes = self.buf.split_to(pos + 1);
            let _ = line_bytes.split_off(line_bytes.len() - 1);
            if line_bytes.last() == Some(&b'\r') {
                let _ = line_bytes.split_off(line_bytes.len() - 1);
            }
            let line = String::from_utf8_lossy(&line_bytes);
            self.decode_line(&line, out);
        }
    }

    fn finish(&mut self, out: &mut VecDeque<provider::ChatEvent>) {
        if !self.buf.is_empty() {
            let mut rem = self.buf.split();
            if rem.last() == Some(&b'\r') {
                let _ = rem.split_off(rem.len() - 1);
            }
            let line = String::from_utf8_lossy(&rem);
            self.decode_line(&line, out);
        }
        self.emit_done_once(out);
    }

    fn emit_done_once(&mut self, out: &mut VecDeque<provider::ChatEvent>) {
        if !self.done_emitted {
            self.done_emitted = true;
            out.push_back(provider::ChatEvent::Done);
        }
    }

    fn decode_line(&mut self, line: &str, out: &mut VecDeque<provider::ChatEvent>) {
        if line.is_empty() {
            if self.pending_event.as_deref() == Some("finish") {
                self.emit_done_once(out);
            }
            self.pending_event = None;
            return;
        }
        if line.starts_with(':') {
            return;
        }
        if let Some(ev_name) = line.strip_prefix("event:") {
            let trimmed = ev_name.trim();
            self.pending_event = (!trimmed.is_empty()).then(|| trimmed.to_string());
            if trimmed == "finish" {
                self.emit_done_once(out);
            }
            return;
        }

        let Some(raw_payload) = line.strip_prefix("data:") else {
            return;
        };
        let payload = raw_payload.trim();
        if payload.is_empty() {
            return;
        }

        if self.decode_control_frame(payload, out) {
            return;
        }

        let Ok(outer) = serde_json::from_str::<serde_json::Value>(payload) else {
            tracing::debug!(raw = payload, "skipping non-JSON SSE data frame");
            return;
        };

        self.decode_json_frame(outer, out);
    }

    fn decode_control_frame(&mut self, payload: &str, out: &mut VecDeque<provider::ChatEvent>) -> bool {
        if payload == "[DONE]" {
            self.emit_done_once(out);
            return true;
        }
        if payload == "[NOT_EXCEED_QUOTA]" {
            tracing::debug!("received quota control frame: [NOT_EXCEED_QUOTA]");
            return true;
        }
        if payload.starts_with("[EXCEED_QUOTA]") {
            tracing::warn!(frame = payload, "received quota exceeded control frame");
            return true;
        }
        if let Some(notif) = payload.strip_prefix("[NOTIFICATIONS]#") {
            tracing::debug!(notifications = notif, "received notifications control frame");
            return true;
        }
        if let Some(msg) = payload.strip_prefix("[FAIL]") {
            let event = provider::ChatEvent::Error {
                code: "FAIL".to_string(),
                message: msg.trim().to_string(),
            };
            out.push_back(event);
            return true;
        }
        false
    }

    fn decode_json_frame(&mut self, outer: serde_json::Value, out: &mut VecDeque<provider::ChatEvent>) {
        let Some(obj) = outer.as_object() else {
            return;
        };

        if obj.contains_key("firstTokenDuration") || obj.contains_key("totalDuration") {
            let first_token_ms = obj.get("firstTokenDuration").and_then(serde_json::Value::as_u64);
            let total_ms = obj.get("totalDuration").and_then(serde_json::Value::as_u64);
            out.push_back(provider::ChatEvent::Metrics { total_ms, first_token_ms });
            return;
        }

        if !obj.contains_key("body") || !obj.contains_key("statusCodeValue") {
            self.decode_chat_payload(outer, out);
            return;
        }

        let status_code = obj.get("statusCodeValue").and_then(serde_json::Value::as_i64).unwrap_or(200);
        let body_val = obj.get("body");

        if status_code != 200 && self.pending_event.as_deref() != Some("finish") {
            if body_val.and_then(serde_json::Value::as_str) == Some("[DONE]") {
                self.emit_done_once(out);
                return;
            }

            let message = match body_val {
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
                None => obj.get("statusCode").and_then(serde_json::Value::as_str).unwrap_or("upstream error").to_string(),
            };
            let event = provider::ChatEvent::Error {
                message,
                code: status_code.to_string(),
            };
            out.push_back(event);
            return;
        }

        let inner = match body_val {
            Some(serde_json::Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() || self.decode_control_frame(trimmed, out) {
                    return;
                }

                let Ok(parsed) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                    tracing::debug!(body = trimmed, "skipping non-JSON ChatResponse body");
                    return;
                };
                parsed
            }
            Some(serde_json::Value::Object(map)) => serde_json::Value::Object(map.clone()),
            _ => return,
        };

        self.decode_chat_payload(inner, out);
    }

    fn decode_chat_payload(&mut self, inner: serde_json::Value, out: &mut VecDeque<provider::ChatEvent>) {
        let Some(obj) = inner.as_object() else {
            return;
        };

        if let Some(err_val) = obj.get("error")
            && !err_val.is_null()
        {
            let (code, message) = extract_error_fields(err_val, obj);
            out.push_back(provider::ChatEvent::Error { code, message });
            return;
        }

        if let Some(code_val) = obj.get("code")
            && !obj.contains_key("choices")
        {
            let code_str = json_code_to_string(code_val);
            if !code_str.is_empty() && code_str != "0" && code_str != "200" {
                let message =
                    obj.get("message").or_else(|| obj.get("msg")).and_then(serde_json::Value::as_str).map_or_else(|| inner.to_string(), str::to_string);
                out.push_back(provider::ChatEvent::Error { message, code: code_str });
                return;
            }
        }

        let Ok(payload) = serde_json::from_value::<StreamPayload>(inner) else {
            return;
        };

        if !self.response_id_emitted
            && let Some(id) = payload.id.filter(|s| !s.is_empty())
        {
            self.response_id_emitted = true;
            out.push_back(provider::ChatEvent::ResponseId(id));
        }

        let (delta, finish_reason) = match payload.choices.into_iter().next() {
            Some(choice) => (choice.delta.or(choice.message), choice.finish_reason.filter(|s| !s.is_empty())),
            None => (None, None),
        };

        if let Some(delta) = delta {
            let text = delta.reasoning_content.filter(|s| !s.is_empty());
            let signature = delta.signature.filter(|s| !s.is_empty());
            let reasoning_item = delta.reasoning_item.filter(|v| !v.is_null());
            if text.is_some() || signature.is_some() || reasoning_item.is_some() {
                let event = provider::ChatEvent::ReasoningDelta {
                    text,
                    signature,
                    reasoning_item,
                };
                out.push_back(event);
            }

            if let Some(content) = delta.content
                && !content.is_empty()
            {
                out.push_back(provider::ChatEvent::ContentDelta(content));
            }

            if !delta.tool_calls.is_empty() {
                let normalized = delta.tool_calls.into_iter().map(|tc| self.tool_call_indices.normalize(tc)).collect();
                out.push_back(provider::ChatEvent::ToolCallDelta(normalized));
            }
        }

        if let Some(reason) = finish_reason {
            out.push_back(provider::ChatEvent::Finish(reason));
        }

        if let Some(usage) = payload.usage {
            out.push_back(provider::ChatEvent::Usage(provider::TokenUsage::from(usage)));
        }
    }
}

impl ToolCallIndexTable {
    fn new() -> Self {
        Self {
            next_index: 0,
            active_index: None,
            by_id: HashMap::new(),
            by_raw_index: HashMap::new(),
        }
    }

    fn normalize(&mut self, delta: ToolCallDelta) -> provider::ToolCallDelta {
        let index = self.resolve(delta.index, delta.id.as_deref(), delta.call_id.as_deref());
        provider::ToolCallDelta {
            index,
            id: delta.id,
            call_id: delta.call_id,
            kind: delta.kind,
            function: delta.function.map(provider::ToolFunctionDelta::from),
        }
    }

    fn resolve(&mut self, raw_index: Option<u32>, id: Option<&str>, call_id: Option<&str>) -> u32 {
        let key = id.filter(|s| !s.is_empty()).or_else(|| call_id.filter(|s| !s.is_empty()));

        if let Some(call_key) = key {
            if let Some(&existing) = self.by_id.get(call_key) {
                self.active_index = Some(existing);
                return existing;
            }

            let resolved = self.allocate(raw_index);
            self.by_id.insert(call_key.to_owned(), resolved);
            if let Some(raw) = raw_index {
                self.by_raw_index.insert(raw, resolved);
            }
            self.active_index = Some(resolved);
            return resolved;
        }

        if let Some(raw) = raw_index {
            if let Some(&mapped) = self.by_raw_index.get(&raw) {
                self.active_index = Some(mapped);
                return mapped;
            }
            let resolved = self.allocate(Some(raw));
            self.by_raw_index.insert(raw, resolved);
            self.active_index = Some(resolved);
            return resolved;
        }

        if let Some(active) = self.active_index {
            return active;
        }

        let resolved = self.allocate(None);
        self.active_index = Some(resolved);
        resolved
    }

    fn allocate(&mut self, raw_index: Option<u32>) -> u32 {
        let candidate = match raw_index {
            Some(raw) if raw >= self.next_index => raw,
            _ => self.next_index,
        };
        self.next_index = candidate.saturating_add(1);
        candidate
    }
}

impl From<SseChatStream> for provider::ChatStream {
    fn from(stream: SseChatStream) -> Self {
        Box::pin(stream)
    }
}

impl From<TokenUsage> for provider::TokenUsage {
    fn from(usage: TokenUsage) -> Self {
        Self {
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: usage.total_tokens,
            prompt_tokens_details: usage.prompt_tokens_details.map(provider::PromptTokensDetails::from),
            completion_tokens_details: usage.completion_tokens_details.map(provider::CompletionTokensDetails::from),
        }
    }
}

impl From<PromptTokensDetails> for provider::PromptTokensDetails {
    fn from(details: PromptTokensDetails) -> Self {
        Self {
            cached_tokens: details.cached_tokens,
            cacheable_tokens: details.cacheable_tokens,
        }
    }
}

impl From<CompletionTokensDetails> for provider::CompletionTokensDetails {
    fn from(details: CompletionTokensDetails) -> Self {
        Self {
            reasoning_tokens: details.reasoning_tokens,
        }
    }
}

impl From<ToolFunctionDelta> for provider::ToolFunctionDelta {
    fn from(delta: ToolFunctionDelta) -> Self {
        Self {
            name: delta.name,
            arguments: delta.arguments,
        }
    }
}

fn json_code_to_string(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn extract_error_fields(err_val: &serde_json::Value, parent: &serde_json::Map<String, serde_json::Value>) -> (String, String) {
    if let Some(err_obj) = err_val.as_object() {
        let code = err_obj
            .get("code")
            .or_else(|| err_obj.get("type"))
            .map(json_code_to_string)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "upstream_error".to_string());
        let message = err_obj.get("message").and_then(serde_json::Value::as_str).map_or_else(|| err_val.to_string(), str::to_string);
        return (code, message);
    }
    if let Some(s) = err_val.as_str() {
        let code = parent.get("code").map(json_code_to_string).filter(|c| !c.is_empty()).unwrap_or_else(|| "upstream_error".to_string());
        return (code, s.to_string());
    }
    ("upstream_error".to_string(), err_val.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_all(chunks: &[&[u8]]) -> Vec<provider::ChatEvent> {
        let mut decoder = SseDecoder::new();
        let mut out = VecDeque::new();
        for c in chunks {
            decoder.push_chunk(c, &mut out);
        }
        decoder.finish(&mut out);
        out.into_iter().collect()
    }

    #[test]
    fn test_anthropic_channel_reasoning_signature_tool_calls_and_done() {
        let inner1 = r#"{"id":"req-1","choices":[{"delta":{"reasoning_content":"step 1","signature":"QE:abc123"}}]}"#;
        let inner2 = r#"{"id":"req-1","choices":[{"delta":{"tool_calls":[{"index":0,"id":"toolu_bdrk_01","type":"function","function":{"name":"get_weather","arguments":"{\"city\":"}}]}}]}"#;
        let inner3 = r#"{"id":"req-1","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"BJ\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":100,"completion_tokens":40,"total_tokens":140,"prompt_tokens_details":{"cached_tokens":64}}}"#;

        let wrapped1 = serde_json::json!({"statusCodeValue": 200, "statusCode": "OK", "body": inner1});
        let wrapped2 = serde_json::json!({"statusCodeValue": 200, "statusCode": "OK", "body": inner2});
        let wrapped3 = serde_json::json!({"statusCodeValue": 200, "statusCode": "OK", "body": inner3});
        let wrapped_done = serde_json::json!({"statusCodeValue": 200, "statusCode": "OK", "body": "[DONE]"});

        let stream = format!("data: {wrapped1}\n\ndata: {wrapped2}\r\n\r\ndata: {wrapped3}\n\ndata: {wrapped_done}\n\n");
        let mid = stream.len() / 2;
        let events = decode_all(&[&stream.as_bytes()[..mid], &stream.as_bytes()[mid..]]);

        assert_eq!(
            events,
            vec![
                provider::ChatEvent::ResponseId("req-1".to_string()),
                provider::ChatEvent::ReasoningDelta {
                    text: Some("step 1".to_string()),
                    signature: Some("QE:abc123".to_string()),
                    reasoning_item: None,
                },
                provider::ChatEvent::ToolCallDelta(vec![provider::ToolCallDelta {
                    index: 0,
                    id: Some("toolu_bdrk_01".to_string()),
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
                    prompt_tokens: 100,
                    completion_tokens: 40,
                    total_tokens: 140,
                    prompt_tokens_details: Some(provider::PromptTokensDetails {
                        cached_tokens: Some(64),
                        cacheable_tokens: None,
                    }),
                    completion_tokens_details: None,
                }),
                provider::ChatEvent::Done,
            ]
        );
    }

    #[test]
    fn test_openai_responses_channel_eof_without_done_and_reasoning_item() {
        let reasoning_item = serde_json::json!({
            "id": "rs_01",
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": "thinking"}],
            "encrypted_content": "gAAAAAB..."
        });
        let f1 = serde_json::json!({
            "id": "resp_123",
            "choices": [{
                "delta": {
                    "reasoning_item": reasoning_item,
                    "tool_calls": [{
                        "index": 0,
                        "id": "fc_01",
                        "call_id": "call_01",
                        "type": "function",
                        "function": {"name": "search", "arguments": "{}"}
                    }]
                }
            }]
        });
        let f2 = serde_json::json!({
            "id": "resp_123",
            "choices": [{"delta": {"content": "hello"}, "finish_reason": "stop"}],
            "usage": {
                "prompt_tokens": 50,
                "completion_tokens": 20,
                "total_tokens": 70,
                "completion_tokens_details": {"reasoning_tokens": 12}
            }
        });

        let raw = format!("data: {f1}\n\ndata: {f2}\n");
        let events = decode_all(&[raw.as_bytes()]);

        assert_eq!(events.len(), 7);
        assert_eq!(events[0], provider::ChatEvent::ResponseId("resp_123".to_string()));
        assert!(matches!(&events[1], provider::ChatEvent::ReasoningDelta { reasoning_item: Some(_), .. }));
        assert!(matches!(&events[2], provider::ChatEvent::ToolCallDelta(list) if list[0].call_id.as_deref() == Some("call_01")));
        assert_eq!(events[3], provider::ChatEvent::ContentDelta("hello".to_string()));
        assert_eq!(events[4], provider::ChatEvent::Finish("stop".to_string()));
        assert_eq!(
            events[5],
            provider::ChatEvent::Usage(provider::TokenUsage {
                prompt_tokens: 50,
                completion_tokens: 20,
                total_tokens: 70,
                prompt_tokens_details: None,
                completion_tokens_details: Some(provider::CompletionTokensDetails { reasoning_tokens: Some(12) }),
            })
        );
        assert_eq!(events[6], provider::ChatEvent::Done);
    }

    #[test]
    fn test_cli_control_frames_metrics_and_errors() {
        let wrapped_fail = serde_json::json!({"statusCodeValue": 200, "body": "[FAIL]node:llm msg:quota depleted"});
        let wrapped_http_err = serde_json::json!({"statusCodeValue": 429, "statusCode": "TOO_MANY_REQUESTS", "body": "rate limited"});
        let inner_code_err = r#"{"code":"101","message":"Signature invalid"}"#;
        let inner_err_obj = r#"{"error":{"code":"context_length_exceeded","message":"too long"}}"#;

        let raw = format!(
            concat!(
                "data: [NOT_EXCEED_QUOTA]\n\n",
                "data: [EXCEED_QUOTA]limit reached\n\n",
                "data: [NOTIFICATIONS]#{{\"notifications\":[]}}\n\n",
                "data: {{\"firstTokenDuration\":123,\"totalDuration\":456}}\n\n",
                "data: {wf}\n\n",
                "data: {wh}\n\n",
                "data: {ic}\n\n",
                "data: {ie}\n\n",
                "event: finish\n\n",
                "data: [DONE]\n\n"
            ),
            wf = wrapped_fail,
            wh = wrapped_http_err,
            ic = inner_code_err,
            ie = inner_err_obj,
        );

        let events = decode_all(&[raw.as_bytes()]);
        assert_eq!(
            events,
            vec![
                provider::ChatEvent::Metrics {
                    first_token_ms: Some(123),
                    total_ms: Some(456),
                },
                provider::ChatEvent::Error {
                    code: "FAIL".to_string(),
                    message: "node:llm msg:quota depleted".to_string(),
                },
                provider::ChatEvent::Error {
                    code: "429".to_string(),
                    message: "rate limited".to_string(),
                },
                provider::ChatEvent::Error {
                    code: "101".to_string(),
                    message: "Signature invalid".to_string(),
                },
                provider::ChatEvent::Error {
                    code: "context_length_exceeded".to_string(),
                    message: "too long".to_string(),
                },
                provider::ChatEvent::Done,
            ]
        );
    }

    #[test]
    fn test_response_id_emitted_once_for_claude_uuid_and_openai_resp() {
        let claude_f1 = r#"{"id":"550e8400-e29b-41d4-a716-446655440000","choices":[{"delta":{"content":"hi"}}]}"#;
        let claude_f2 = r#"{"id":"550e8400-e29b-41d4-a716-446655440000","choices":[{"delta":{"content":"!"},"finish_reason":"stop"}]}"#;
        let claude_raw = format!("data: {claude_f1}\n\ndata: {claude_f2}\n\ndata: [DONE]\n\n");
        let claude_events = decode_all(&[claude_raw.as_bytes()]);
        assert_eq!(
            claude_events,
            vec![
                provider::ChatEvent::ResponseId("550e8400-e29b-41d4-a716-446655440000".to_string()),
                provider::ChatEvent::ContentDelta("hi".to_string()),
                provider::ChatEvent::ContentDelta("!".to_string()),
                provider::ChatEvent::Finish("stop".to_string()),
                provider::ChatEvent::Done,
            ]
        );

        let oai_f1 = r#"{"id":"","choices":[{"delta":{"content":"a"}}]}"#;
        let oai_f2 = r#"{"id":"resp_abc","choices":[{"delta":{"content":"b"}}]}"#;
        let oai_f3 = r#"{"id":"resp_abc","choices":[{"delta":{"content":"c"},"finish_reason":"stop"}]}"#;
        let oai_raw = format!("data: {oai_f1}\n\ndata: {oai_f2}\n\ndata: {oai_f3}\n\ndata: [DONE]\n\n");
        let oai_events = decode_all(&[oai_raw.as_bytes()]);
        assert_eq!(
            oai_events,
            vec![
                provider::ChatEvent::ContentDelta("a".to_string()),
                provider::ChatEvent::ResponseId("resp_abc".to_string()),
                provider::ChatEvent::ContentDelta("b".to_string()),
                provider::ChatEvent::ContentDelta("c".to_string()),
                provider::ChatEvent::Finish("stop".to_string()),
                provider::ChatEvent::Done,
            ]
        );
    }

    #[test]
    fn test_parallel_tool_calls_with_conflicting_zero_index_are_reindexed() {
        let f1 = r#"{"id":"req-1","choices":[{"delta":{"tool_calls":[{"index":0,"id":"toolu_bdrk_01","type":"function","function":{"name":"Grep","arguments":""}}]}}]}"#;
        let f2 = r#"{"id":"req-1","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"pattern\":\"foo\"}"}}]}}]}"#;
        let f3 = r#"{"id":"req-1","choices":[{"delta":{"tool_calls":[{"index":0,"id":"toolu_bdrk_02","type":"function","function":{"name":"Shell","arguments":""}}]}}]}"#;
        let f4 = r#"{"id":"req-1","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"command\":\"ls\"}"}}]},"finish_reason":"tool_calls"}]}"#;

        let raw = format!("data: {f1}\n\ndata: {f2}\n\ndata: {f3}\n\ndata: {f4}\n\ndata: [DONE]\n\n");
        let events = decode_all(&[raw.as_bytes()]);

        let indices: Vec<(u32, Option<&str>, Option<&str>)> = events
            .iter()
            .filter_map(|ev| match ev {
                provider::ChatEvent::ToolCallDelta(list) => Some(list),
                _ => None,
            })
            .flatten()
            .map(|tc| (tc.index, tc.id.as_deref(), tc.function.as_ref().and_then(|f| f.arguments.as_deref())))
            .collect();

        assert_eq!(
            indices,
            vec![
                (0, Some("toolu_bdrk_01"), Some("")),
                (0, None, Some(r#"{"pattern":"foo"}"#)),
                (1, Some("toolu_bdrk_02"), Some("")),
                (1, None, Some(r#"{"command":"ls"}"#)),
            ]
        );
    }

    #[test]
    fn test_parallel_tool_calls_without_index_field_and_interleaved_indexed_calls() {
        let m1 = r#"{"id":"req-2","choices":[{"delta":{"tool_calls":[{"id":"toolu_a","type":"function","function":{"name":"Read","arguments":""}}]}}]}"#;
        let m2 = r#"{"id":"req-2","choices":[{"delta":{"tool_calls":[{"function":{"arguments":"{\"path\":\"a\"}"}}]}}]}"#;
        let m3 = r#"{"id":"req-2","choices":[{"delta":{"tool_calls":[{"id":"toolu_b","type":"function","function":{"name":"Grep","arguments":""}}]}}]}"#;
        let m4 = r#"{"id":"req-2","choices":[{"delta":{"tool_calls":[{"function":{"arguments":"{\"pattern\":\"b\"}"}}]}}]}"#;

        let raw_missing = format!("data: {m1}\n\ndata: {m2}\n\ndata: {m3}\n\ndata: {m4}\n\ndata: [DONE]\n\n");
        let missing_indices: Vec<u32> = decode_all(&[raw_missing.as_bytes()])
            .into_iter()
            .filter_map(|ev| match ev {
                provider::ChatEvent::ToolCallDelta(list) => Some(list),
                _ => None,
            })
            .flatten()
            .map(|tc| tc.index)
            .collect();
        assert_eq!(missing_indices, vec![0, 0, 1, 1]);

        let i1 = r#"{"id":"resp_1","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_0","type":"function","function":{"name":"Grep","arguments":""}}]}}]}"#;
        let i2 = r#"{"id":"resp_1","choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_1","type":"function","function":{"name":"Shell","arguments":""}}]}}]}"#;
        let i3 = r#"{"id":"resp_1","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"a\":1}"}}]}}]}"#;
        let i4 = r#"{"id":"resp_1","choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"{\"b\":2}"}}]}}]}"#;

        let raw_interleaved = format!("data: {i1}\n\ndata: {i2}\n\ndata: {i3}\n\ndata: {i4}\n\ndata: [DONE]\n\n");
        let interleaved_indices: Vec<u32> = decode_all(&[raw_interleaved.as_bytes()])
            .into_iter()
            .filter_map(|ev| match ev {
                provider::ChatEvent::ToolCallDelta(list) => Some(list),
                _ => None,
            })
            .flatten()
            .map(|tc| tc.index)
            .collect();
        assert_eq!(interleaved_indices, vec![0, 1, 0, 1]);
    }
}
