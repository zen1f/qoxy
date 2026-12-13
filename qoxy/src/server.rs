//! HTTP 服务外壳（[`Server`]、[`ServerConfig`]、`/health`、`/usage`、API Key 鉴权、端到端请求超时与请求级 `trace_id`）

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, BodyDataStream, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use futures_util::Stream;
use qoxy_core::{UsageError, UsageService};
use qoxy_debug::{RequestContext, TraceWriter};
use serde::Serialize;
use tokio::net::TcpListener;
use tokio::time::{Instant, Sleep};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;
use uuid::Uuid;

/// 从请求头提取 API Key 的协议回调类型
pub type ApiKeyExtractor = fn(&HeaderMap) -> Option<&str>;

/// HTTP 服务监听、鉴权与超时配置值对象
#[derive(Clone)]
pub struct ServerConfig {
    pub addr: String,
    /// 客户端鉴权 key（必填、非空）
    pub api_key: String,
    /// 单次请求总超时（`None` 表示不限制）
    pub timeout: Option<Duration>,
}

/// HTTP 服务生命周期对象：由入口（`qoxy` / `qoxy-app`）构造并启停
pub struct Server {
    addr: String,
    api_key: String,
    timeout: Option<Duration>,

    routes: Router,
    trace_writer: Arc<TraceWriter>,
    shutdown_token: CancellationToken,
}

#[derive(Serialize)]
struct UsageErrorBody<'a> {
    error: &'a str,
    message: String,
}

struct TimeoutBodyStream {
    inner: Pin<Box<BodyDataStream>>,
    deadline: Pin<Box<Sleep>>,
    timed_out: bool,
}

impl Server {
    /// 校验配置，初始化 `/health` 与 `/usage` 路由
    ///
    /// # Errors
    ///
    /// `config.api_key` 为空字符串时返回错误。
    pub fn new(config: ServerConfig, usage: Arc<dyn UsageService>, trace_writer: Arc<TraceWriter>) -> anyhow::Result<Self> {
        if config.api_key.is_empty() {
            anyhow::bail!("server.api_key is required and cannot be empty");
        }

        let usage_routes = Router::new().route("/usage", get(get_usage).with_state(usage));
        // `/health` 为无鉴权健康检查端点，供本地脚本与 Docker HEALTHCHECK 使用
        let server = Self {
            trace_writer,
            addr: config.addr,
            api_key: config.api_key,
            timeout: config.timeout,
            routes: Router::new().route("/health", get(|| async { "ok" })),
            shutdown_token: CancellationToken::new(),
        };
        Ok(server.mount(usage_routes, extract_bearer_token))
    }

    /// 挂载一组需要鉴权的路由，并绑定该协议的 API Key 提取函数
    pub fn mount(mut self, mut routes: Router, extract_key: ApiKeyExtractor) -> Self {
        if let Some(timeout) = self.timeout {
            let timeout_layer = axum::middleware::from_fn(move |req, next| request_timeout_middleware(timeout, req, next));
            routes = routes.route_layer(timeout_layer);
        }

        let expected = self.api_key.clone();
        let auth_layer = axum::middleware::from_fn(move |req, next| api_key_middleware(expected.clone(), extract_key, req, next));
        routes = routes.route_layer(Extension(Arc::clone(&self.trace_writer))).route_layer(auth_layer);

        self.routes = self.routes.merge(routes);
        self
    }

    /// 启动 HTTP 服务，阻塞直到收到退出信号并完成连接排空
    ///
    /// # Errors
    ///
    /// 端口绑定或 HTTP 服务运行失败时返回错误。
    pub async fn start(&self) -> anyhow::Result<()> {
        let listener = TcpListener::bind(&self.addr).await?;
        tracing::info!("listening on {}", self.addr);

        let shutdown_token = self.shutdown_token.clone();
        axum::serve(listener, self.build_router()).with_graceful_shutdown(async move { shutdown_token.cancelled().await }).await?;

        Ok(())
    }

    /// 发送优雅退出信号，通知正在运行的 [`Self::start`] 开始排空连接
    pub fn shutdown(&self) {
        self.shutdown_token.cancel();
    }

    fn build_router(&self) -> Router {
        self.routes.clone().layer(axum::middleware::from_fn(trace_id_middleware))
    }
}

impl std::fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerConfig").field("addr", &self.addr).field("timeout", &self.timeout).field("api_key", &"[REDACTED]").finish()
    }
}

impl Stream for TimeoutBodyStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.timed_out {
            return Poll::Ready(None);
        }

        if self.deadline.as_mut().poll(cx).is_ready() {
            self.timed_out = true;
            tracing::warn!("response stream exceeded request timeout");
            return Poll::Ready(Some(Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "request timeout"))));
        }

        match self.inner.as_mut().poll_next(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Ready(Some(Ok(chunk))) => Poll::Ready(Some(Ok(chunk))),
            Poll::Ready(Some(Err(err))) => Poll::Ready(Some(Err(std::io::Error::other(err)))),
        }
    }
}

async fn get_usage(State(usage): State<Arc<dyn UsageService>>) -> Response {
    match usage.fetch_overview().await {
        Ok(overview) => Json(overview).into_response(),
        Err(err) => {
            let (status, code) = match &err {
                UsageError::NotAuthenticated(_) => (StatusCode::UNAUTHORIZED, "not_authenticated"),
                UsageError::Upstream(_) => (StatusCode::BAD_GATEWAY, "upstream_error"),
                _ => (StatusCode::BAD_GATEWAY, "upstream_error"),
            };
            (
                status,
                Json(UsageErrorBody {
                    error: code,
                    message: err.to_string(),
                }),
            )
                .into_response()
        }
    }
}

async fn request_timeout_middleware(timeout: Duration, req: Request, next: Next) -> Response {
    let deadline = Instant::now() + timeout;
    let Ok(resp) = tokio::time::timeout_at(deadline, next.run(req)).await else {
        tracing::warn!(timeout_secs = timeout.as_secs(), "request timed out before response headers");
        return (StatusCode::GATEWAY_TIMEOUT, "request timeout").into_response();
    };

    let (parts, body) = resp.into_parts();
    let stream = TimeoutBodyStream {
        inner: Box::pin(body.into_data_stream()),
        deadline: Box::pin(tokio::time::sleep_until(deadline)),
        timed_out: false,
    };
    Response::from_parts(parts, Body::from_stream(stream))
}

async fn trace_id_middleware(req: Request, next: Next) -> Response {
    let trace_id = Uuid::new_v4().simple().to_string()[..8].to_string();
    let span = tracing::info_span!("request", trace_id = %trace_id);

    RequestContext::new(trace_id).attach_to(&span);

    next.run(req).instrument(span).await
}

async fn api_key_middleware(expected: String, extract_key: ApiKeyExtractor, req: Request, next: Next) -> Response {
    match extract_key(req.headers()) {
        Some(token) if token == expected => next.run(req).await,
        _ => {
            tracing::warn!("unauthorized request: invalid or missing API key");
            (StatusCode::UNAUTHORIZED, "Unauthorized: invalid or missing API key").into_response()
        }
    }
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "))
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use qoxy_core::{UsageOverview, UsageSummary};
    use qoxy_provider::{AccountUsage, CreditUsage, UserPlan};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    use super::*;

    struct StubUsageService {
        result: fn() -> Result<UsageOverview, UsageError>,
    }

    #[async_trait]
    impl UsageService for StubUsageService {
        async fn fetch_overview(&self) -> Result<UsageOverview, UsageError> {
            (self.result)()
        }

        async fn fetch_summary(&self) -> Result<UsageSummary, UsageError> {
            Ok(UsageSummary {
                plan_name: "Pro".to_string(),
                quota_exceeded: false,
                used_percentage: Some(32.0),
            })
        }
    }

    fn timeout_test_router(timeout: Duration) -> Router {
        Router::new()
            .route("/fast", get(|| async { "ok" }))
            .route(
                "/slow-header",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    "late"
                }),
            )
            .route(
                "/slow-stream",
                get(|| async {
                    let s = futures_util::stream::unfold(0u8, |step| async move {
                        if step == 0 {
                            return Some((Ok::<Bytes, std::io::Error>(Bytes::from_static(b"chunk1\n")), 1));
                        }
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        Some((Ok(Bytes::from_static(b"chunk2\n")), 2))
                    });
                    Body::from_stream(s)
                }),
            )
            .layer(axum::middleware::from_fn(move |req, next| request_timeout_middleware(timeout, req, next)))
    }

    async fn send_raw_get(addr: std::net::SocketAddr, path: &str, header: Option<(&str, &str)>) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let extra_header = header.map_or_else(String::new, |(name, value)| format!("{name}: {value}\r\n"));
        let raw_req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{extra_header}Connection: close\r\n\r\n");
        stream.write_all(raw_req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        let _ = stream.read_to_end(&mut buf).await;
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[test]
    fn test_server_config_debug_redacts_api_key() {
        let config = ServerConfig {
            addr: "127.0.0.1:8080".to_string(),
            api_key: "super-secret-api-key".to_string(),
            timeout: Some(Duration::from_secs(3600)),
        };
        let debug_str = format!("{config:?}");
        assert!(!debug_str.contains("super-secret-api-key"));
        assert!(debug_str.contains("[REDACTED]"));
        assert!(debug_str.contains("127.0.0.1:8080"));
    }

    #[test]
    fn test_server_rejects_empty_api_key() {
        let usage = Arc::new(StubUsageService {
            result: || Err(UsageError::NotAuthenticated("missing".to_string())),
        });
        let config = ServerConfig {
            addr: "127.0.0.1:0".to_string(),
            api_key: String::new(),
            timeout: None,
        };
        let trace_writer = Arc::new(TraceWriter::new(None));
        assert!(Server::new(config, usage, trace_writer).is_err());
    }

    #[tokio::test]
    async fn test_request_timeout_allows_fast_and_rejects_slow_headers_and_streams() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = timeout_test_router(Duration::from_millis(60));
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let fast = send_raw_get(addr, "/fast", None).await;
        assert!(fast.starts_with("HTTP/1.1 200 OK"), "unexpected fast response: {fast}");
        assert!(fast.contains("\r\n\r\n") && fast.contains("ok"), "unexpected fast body: {fast}");

        let slow_header = send_raw_get(addr, "/slow-header", None).await;
        assert!(slow_header.starts_with("HTTP/1.1 504 Gateway Timeout"), "unexpected slow-header response: {slow_header}");

        let slow_stream = send_raw_get(addr, "/slow-stream", None).await;
        assert!(slow_stream.starts_with("HTTP/1.1 200 OK"), "unexpected slow-stream response: {slow_stream}");
        assert!(slow_stream.contains("chunk1\n"));
        assert!(!slow_stream.contains("chunk2\n"));
        assert!(!slow_stream.ends_with("0\r\n\r\n"), "timed-out stream must abort before final chunk: {slow_stream}");

        handle.abort();
    }

    #[tokio::test]
    async fn test_server_routes_health_auth_and_usage() {
        let usage = Arc::new(StubUsageService {
            result: || {
                Ok(UsageOverview {
                    plan: UserPlan {
                        user_type: "Pro".to_string(),
                        ..UserPlan::default()
                    },
                    usage: AccountUsage::Standard {
                        usage: Box::new(CreditUsage::default()),
                    },
                })
            },
        });
        let config = ServerConfig {
            addr: "127.0.0.1:0".to_string(),
            api_key: "test-secret".to_string(),
            timeout: Some(Duration::from_secs(5)),
        };
        let ping_routes = Router::new().route("/ping", get(|| async { "pong" }));
        let custom_routes = Router::new().route("/custom", get(|| async { "custom-ok" }));
        let extract_custom: ApiKeyExtractor = |headers| headers.get("x-custom-key").and_then(|v| v.to_str().ok());
        let server = Server::new(config, usage, Arc::new(TraceWriter::new(None)))
            .unwrap()
            .mount(ping_routes, extract_bearer_token)
            .mount(custom_routes, extract_custom);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = server.build_router();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let health = send_raw_get(addr, "/health", None).await;
        assert!(health.starts_with("HTTP/1.1 200 OK"));
        assert!(health.ends_with("ok"));

        let unauth_ping = send_raw_get(addr, "/ping", None).await;
        assert!(unauth_ping.starts_with("HTTP/1.1 401 Unauthorized"));

        let wrong_header_ping = send_raw_get(addr, "/ping", Some(("x-custom-key", "test-secret"))).await;
        assert!(wrong_header_ping.starts_with("HTTP/1.1 401 Unauthorized"));

        let auth_ping = send_raw_get(addr, "/ping", Some(("Authorization", "Bearer test-secret"))).await;
        assert!(auth_ping.starts_with("HTTP/1.1 200 OK"));
        assert!(auth_ping.contains("\r\n\r\n") && auth_ping.contains("pong"));

        let wrong_header_custom = send_raw_get(addr, "/custom", Some(("Authorization", "Bearer test-secret"))).await;
        assert!(wrong_header_custom.starts_with("HTTP/1.1 401 Unauthorized"));

        let auth_custom = send_raw_get(addr, "/custom", Some(("x-custom-key", "test-secret"))).await;
        assert!(auth_custom.starts_with("HTTP/1.1 200 OK"));
        assert!(auth_custom.contains("\r\n\r\n") && auth_custom.contains("custom-ok"));

        let wrong_header_usage = send_raw_get(addr, "/usage", Some(("x-custom-key", "test-secret"))).await;
        assert!(wrong_header_usage.starts_with("HTTP/1.1 401 Unauthorized"));

        let usage_resp = send_raw_get(addr, "/usage", Some(("Authorization", "Bearer test-secret"))).await;
        assert!(usage_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(usage_resp.contains("\"user_type\":\"Pro\""));

        handle.abort();
    }
}
