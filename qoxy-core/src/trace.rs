//! 对话流调试落盘装饰器（[`TracingChatProvider`]）
//!
//! 实现 [`qoxy_provider::ChatProvider`]，将请求序列化与事件流 JSONL 落盘从对话编排主流程中彻底解耦。

use std::sync::Arc;

use async_trait::async_trait;
use futures_util::StreamExt;
use qoxy_debug::TraceWriter;
use qoxy_provider::{ChatProvider, ChatRequest, ChatStream, ProviderError};

/// 装饰任意 [`ChatProvider`]，在调试模式开启时按 `trace_id` 与调用序号落盘 `upstream-request-{seq}.json` 与 `upstream-events-{seq}.jsonl`
pub struct TracingChatProvider {
    inner: Arc<dyn ChatProvider>,
    trace_writer: Arc<TraceWriter>,
}

impl TracingChatProvider {
    pub const fn new(inner: Arc<dyn ChatProvider>, trace_writer: Arc<TraceWriter>) -> Self {
        Self { inner, trace_writer }
    }
}

#[async_trait]
impl ChatProvider for TracingChatProvider {
    async fn stream_chat(&self, req: &ChatRequest) -> Result<ChatStream, ProviderError> {
        let request_trace = self.trace_writer.current_trace().map(|trace| {
            let seq = trace.next_seq();
            (trace, seq)
        });
        if let Some((trace, seq)) = &request_trace {
            let filename = format!("upstream-request-{seq}.json");
            match serde_json::to_vec_pretty(req) {
                Ok(bytes) => trace.write_file(&filename, &bytes),
                Err(err) => tracing::warn!(error = %err, file = %filename, "failed to serialize upstream request for trace"),
            }
        }

        let stream = self.inner.stream_chat(req).await?;
        let Some((trace, seq)) = request_trace else {
            return Ok(stream);
        };

        let events_file = format!("upstream-events-{seq}.jsonl");
        Ok(Box::pin(stream.inspect(move |upstream_event| {
            let line = match upstream_event {
                Ok(ev) => match serde_json::to_string(ev) {
                    Ok(mut s) => {
                        s.push('\n');
                        s
                    }
                    Err(err) => format!("{{\"trace_serialize_error\":\"{err}\"}}\n"),
                },
                Err(err) => format!("{{\"stream_error\":\"{err}\"}}\n"),
            };
            trace.append_file(&events_file, line.as_bytes());
        })))
    }
}
