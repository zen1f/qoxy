//! 调试追踪基础设施：`tracing` span extensions、[`TraceWriter`] 与单次请求 [`RequestTrace`]
//!
//! 注意：[`RequestContext::current_trace_id`] / [`RequestContext::attach_to`] 依赖全局 tracing subscriber 为 `tracing_subscriber::Registry`
//! （例如通过 `tracing_subscriber::registry().with(...).init()` 安装）。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use tracing::Span;
use tracing_subscriber::registry::LookupSpan;

/// 请求级上下文，由 middleware 塞入 span extensions
#[derive(Clone, Debug)]
pub struct RequestContext {
    seq: Arc<AtomicUsize>,
    trace_id: String,
}

/// 绑定到单个 `trace_id` 的请求调试追踪句柄（避免流式事件每帧重复查 span 与创建目录）
#[derive(Debug)]
pub struct RequestTrace {
    seq: Arc<AtomicUsize>,
    trace_dir: PathBuf,
    dir_ready: AtomicBool,
}

/// 按 `trace_id` 写入 debug 文件的工厂
///
/// debug 未开启时所有写入操作为 no-op。
#[derive(Clone, Debug)]
pub struct TraceWriter {
    output_dir: Option<PathBuf>,
}

impl TraceWriter {
    /// 构造 [`TraceWriter`]；传入 `None` 时关闭调试落盘
    pub const fn new(output_dir: Option<PathBuf>) -> Self {
        Self { output_dir }
    }

    /// 返回调试落盘是否已开启
    pub const fn enabled(&self) -> bool {
        self.output_dir.is_some()
    }

    /// 为当前请求创建 [`RequestTrace`]，一次性解析并缓存 `trace_id` 目录
    ///
    /// debug 未开启或当前 span 无 `trace_id` 时返回 `None`。
    pub fn current_trace(&self) -> Option<RequestTrace> {
        let dir = self.output_dir.as_ref()?;
        let ctx = RequestContext::current()?;
        Some(RequestTrace {
            seq: ctx.seq,
            trace_dir: dir.join(ctx.trace_id),
            dir_ready: AtomicBool::new(false),
        })
    }

    /// 写入 `{output_dir}/{trace_id}/{filename}`（覆盖）
    pub fn write_file(&self, filename: &str, content: &[u8]) {
        if let Some(trace) = self.current_trace() {
            trace.write_file(filename, content);
        }
    }

    /// 追加写入 `{output_dir}/{trace_id}/{filename}`
    pub fn append_file(&self, filename: &str, content: &[u8]) {
        if let Some(trace) = self.current_trace() {
            trace.append_file(filename, content);
        }
    }
}

impl RequestTrace {
    /// 为当前请求分配递增序号（从 `1` 开始），用于区分同一请求内的多次独立调用
    pub fn next_seq(&self) -> usize {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// 覆盖写入当前请求目录下的 `filename`
    pub fn write_file(&self, filename: &str, content: &[u8]) {
        if !self.ensure_dir() {
            return;
        }
        let path = self.trace_dir.join(filename);
        if let Err(e) = fs::write(&path, content) {
            tracing::warn!(path = %path.display(), "trace write_file failed: {e}");
        }
    }

    /// 追加写入当前请求目录下的 `filename`
    pub fn append_file(&self, filename: &str, content: &[u8]) {
        if !self.ensure_dir() {
            return;
        }
        let path = self.trace_dir.join(filename);
        let result = OpenOptions::new().create(true).append(true).open(&path).and_then(|mut f| f.write_all(content));
        if let Err(e) = result {
            tracing::warn!(path = %path.display(), "trace append_file failed: {e}");
        }
    }

    fn ensure_dir(&self) -> bool {
        if self.dir_ready.load(Ordering::Relaxed) {
            return true;
        }

        match fs::create_dir_all(&self.trace_dir) {
            Ok(()) => {
                self.dir_ready.store(true, Ordering::Relaxed);
                true
            }
            Err(e) => {
                tracing::warn!(path = %self.trace_dir.display(), "trace create_dir_all failed: {e}");
                false
            }
        }
    }
}

impl RequestContext {
    /// 构造请求级追踪上下文
    pub fn new(trace_id: String) -> Self {
        Self {
            trace_id,
            seq: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// 返回当前请求关联的 `trace_id`
    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }

    /// 将当前上下文写入指定 span 的 extensions
    ///
    /// 供 middleware 在创建 span 后调用；要求全局 subscriber 为 `tracing_subscriber::Registry`。
    pub fn attach_to(self, span: &Span) {
        let Some(id) = span.id() else { return };

        let mut ctx = Some(self);
        let inserted = tracing::dispatcher::get_default(|dispatch| {
            if let Some(subscriber) = dispatch.downcast_ref::<tracing_subscriber::Registry>()
                && let Some(span_ref) = subscriber.span(&id)
                && let Some(ctx) = ctx.take()
            {
                span_ref.extensions_mut().insert(ctx);
                return true;
            }
            false
        });

        if !inserted {
            tracing::debug!("failed to insert RequestContext: global tracing subscriber is not tracing_subscriber::Registry");
        }
    }

    /// 从当前 span 链（含父 span）中查找 `trace_id`
    ///
    /// 全局 subscriber 非 `tracing_subscriber::Registry` 或当前不在 span 内时返回 `None`。
    pub fn current_trace_id() -> Option<String> {
        Self::current().map(|ctx| ctx.trace_id)
    }

    fn current() -> Option<Self> {
        let span = Span::current();
        let id = span.id()?;

        tracing::dispatcher::get_default(|dispatch| {
            let subscriber = dispatch.downcast_ref::<tracing_subscriber::Registry>()?;
            let span_ref = subscriber.span(&id)?;

            span_ref.scope().from_root().find_map(|s| s.extensions().get::<Self>().cloned())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_noop_writer_when_disabled() {
        let writer = TraceWriter::new(None);
        assert!(!writer.enabled());
        assert!(writer.current_trace().is_none());
        writer.write_file("req.json", b"{}");
        writer.append_file("events.log", b"line1\n");
    }

    #[test]
    fn test_trace_context_and_request_trace_writer() {
        let subscriber = tracing_subscriber::registry();
        let dispatch = tracing::Dispatch::new(subscriber);
        let temp_dir = std::env::temp_dir().join(format!("qoxy-debug-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);

        tracing::dispatcher::with_default(&dispatch, || {
            let span = tracing::info_span!("test_req");
            let ctx = RequestContext::new("abc12345".to_string());
            assert_eq!(ctx.trace_id(), "abc12345");
            ctx.attach_to(&span);

            let _guard = span.enter();
            assert_eq!(RequestContext::current_trace_id().as_deref(), Some("abc12345"));

            let child = tracing::info_span!("child");
            let _child_guard = child.enter();
            assert_eq!(RequestContext::current_trace_id().as_deref(), Some("abc12345"));

            let writer = TraceWriter::new(Some(temp_dir.clone()));
            assert!(writer.enabled());
            let trace = writer.current_trace().expect("trace should resolve trace_id");
            assert_eq!(trace.next_seq(), 1);
            let trace2 = writer.current_trace().expect("subsequent trace should share sequence");
            assert_eq!(trace2.next_seq(), 2);
            trace.write_file("request.json", b"hello");
            trace.append_file("stream.log", b"a\n");
            trace.append_file("stream.log", b"b\n");
        });

        assert_eq!(fs::read_to_string(temp_dir.join("abc12345/request.json")).unwrap(), "hello");
        assert_eq!(fs::read_to_string(temp_dir.join("abc12345/stream.log")).unwrap(), "a\nb\n");
        let _ = fs::remove_dir_all(&temp_dir);
    }
}
