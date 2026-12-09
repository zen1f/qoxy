//! 已认证 Qoder CLI 通用请求客户端（[`Client`]）与可鉴权请求契约（[`AuthenticatedRequest`]）
//!
//! 职责边界：
//! - 只依赖平级注入的 [`HttpTransport`]、[`Device`]、[`Session`]；
//! - 零协议耦合：不感知 `cosy`、`openapi`、`EndpointResolver` 或任何具体业务通道；
//! - 统一编排“获取有效凭证 → 由请求对象自行签名/装配 → 发送 → 遇 HTTP 401 单飞刷新凭证并重签重放一次”。

mod cosy;
mod openapi;

use std::sync::Arc;

pub(crate) use cosy::CosyRequest;
pub(crate) use openapi::OpenApiRequest;

use crate::Error;
use crate::auth::{Credentials, Session};
use crate::device::Device;
use crate::transport::{self, HttpTransport, Response};

/// 可由 [`Client`] 签名并发送的鉴权请求（由各协议域各自实现，如 `CosyRequest` / `OpenApiRequest`）
pub(crate) trait AuthenticatedRequest {
    /// 结合设备画像与当前有效凭证构造最终待发送的 HTTP 报文（401 刷新凭证后会再次调用）
    fn build_request(&self, device: &Device, creds: &Credentials) -> Result<transport::Request, Error>;
}

/// Qoder CLI 1.1.97 通用鉴权请求客户端（多方共享时使用 `Arc<Client>`）
#[derive(Debug)]
pub struct Client {
    device: Device,
    session: Arc<Session>,
    transport: HttpTransport,
}

impl Client {
    /// 基于平级注入的基础设施构造 [`Client`]
    pub const fn new(transport: HttpTransport, device: Device, session: Arc<Session>) -> Self {
        Self { device, session, transport }
    }

    /// 发送鉴权请求；遇 HTTP 401 自动刷新凭证、重新构造签名报文并重放一次
    pub(crate) async fn send<R: AuthenticatedRequest>(&self, req: &R) -> Result<Response, Error> {
        let creds = self.session.acquire().await?;
        let http_req = req.build_request(&self.device, &creds)?;

        let resp = self.transport.send(http_req).await?;
        if resp.status() == 401 {
            let refreshed = self.session.refresh(&creds).await?;
            let retry_req = req.build_request(&self.device, &refreshed)?;
            return self.transport.send(retry_req).await;
        }

        Ok(resp)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use bytes::Bytes;
    use futures_util::StreamExt;
    use qoxy_provider::{
        AccountUsage, ChatContent, ChatEvent, ChatMessage, ChatParameters, ChatProvider as _, ChatRequest, Model, ModelProvider as _, UsageProvider as _,
    };
    use uuid::Uuid;

    use super::*;
    use crate::auth::CredentialStore;
    use crate::endpoint::EndpointResolver;
    use crate::transport::{Request, Transport};
    use crate::{ChatProvider, ModelProvider, Region, UsageProvider, b64};

    fn mock_response(status: u16, body: impl Into<Bytes>) -> Response {
        let bytes = body.into();
        Response::from_stream(status, Box::pin(futures_util::stream::once(async move { Ok(bytes) })))
    }

    fn test_device() -> Device {
        let dir = std::env::temp_dir().join(format!("qoxy-client-test-{}", Uuid::new_v4()));
        let device = Device::load_or_create(&dir.join("machine_id")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        device
    }

    struct MemoryStore(Mutex<Option<Credentials>>);

    #[async_trait]
    impl CredentialStore for MemoryStore {
        async fn load(&self) -> Result<Option<Credentials>, Error> {
            Ok(self.0.lock().unwrap().clone())
        }

        async fn save(&self, creds: &Credentials) -> Result<(), Error> {
            *self.0.lock().unwrap() = Some(creds.clone());
            Ok(())
        }

        async fn remove(&self) -> Result<bool, Error> {
            Ok(self.0.lock().unwrap().take().is_some())
        }
    }

    struct FnTransport<F>(F);

    #[async_trait]
    impl<F> Transport for FnTransport<F>
    where
        F: Fn(Request) -> Result<Response, Error> + Send + Sync,
    {
        async fn send(&self, req: Request) -> Result<Response, Error> {
            (self.0)(req)
        }
    }

    fn make_creds(region: Region, dt: &str, rt: &str, expires_at: i64) -> Credentials {
        serde_json::from_value(serde_json::json!({
            "region": region,
            "device_token": dt,
            "refresh_token": rt,
            "expires_at": expires_at,
            "uid": "uid-1",
            "data_policy_agreed": true,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn test_stream_chat_401_retry_and_turn_reporting_on_cn_credentials() {
        let chat_attempts = Arc::new(AtomicUsize::new(0));
        let finish_called = Arc::new(tokio::sync::Notify::new());

        let ca = Arc::clone(&chat_attempts);
        let fc = Arc::clone(&finish_called);
        let transport = HttpTransport::from(Arc::new(FnTransport(move |req: Request| {
            if req.url.contains("/agent_chat_generation?") {
                assert!(req.headers.iter().any(|(k, v)| k == "X-Qoder-Region" && v == "1"));
                let decoded = String::from_utf8(b64::decode(req.body.as_ref().unwrap()).unwrap()).unwrap();
                assert!(decoded.contains(r#""session_type":"qoderclicn""#));
                if ca.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Ok(mock_response(401, "expired"));
                }
                return Ok(mock_response(200, "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"));
            }
            if req.url.ends_with("/api/v1/deviceToken/refresh") {
                return Ok(mock_response(200, r#"{"device_token":"dt-new","refresh_token":"rt-new","expires_at":"2035-01-01T00:00:00Z"}"#));
            }
            if req.url.contains("/business/finish?Encode=1") {
                fc.notify_one();
                return Ok(mock_response(200, "{}"));
            }
            Ok(mock_response(404, "{}"))
        })));

        let expires = crate::now_unix_secs() + 3600;
        let device = test_device();
        let store = Arc::new(MemoryStore(Mutex::new(Some(make_creds(Region::Cn, "dt-old", "rt-old", expires)))));
        let session = Arc::new(Session::builder(transport.clone(), device.clone(), store).load().await.unwrap());
        let endpoints = Arc::new(EndpointResolver::new(transport.clone(), device.clone(), Arc::clone(&session), false));
        let client = Arc::new(Client::new(transport, device, session));
        let chat = ChatProvider::new(client, endpoints).report_turn_completion(true);

        let model = Model {
            key: "fast".to_string(),
            display_name: "Fast".to_string(),
            source: "system".to_string(),
            format: "openai".to_string(),
            enable: true,
            ..Model::default()
        };

        let chat_req = ChatRequest {
            session_id: "sess-1".to_string(),
            model,
            messages: vec![ChatMessage::User {
                content: ChatContent::Text("hi".to_string()),
            }],
            tools: vec![],
            parameters: ChatParameters::default(),
        };
        let mut stream = chat.stream_chat(&chat_req).await.expect("chat should succeed after 401 retry");

        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.unwrap());
        }
        assert_eq!(
            events,
            vec![
                ChatEvent::ContentDelta("OK".to_string()),
                ChatEvent::Finish("stop".to_string()),
                ChatEvent::Done,
            ]
        );
        tokio::time::timeout(Duration::from_secs(2), finish_called.notified()).await.expect("business/finish should be reported");
    }

    #[tokio::test]
    async fn test_list_models_with_endpoint_discovery_and_usage_fallback_with_401_retry() {
        let transport = HttpTransport::from(Arc::new(FnTransport(|req: Request| {
            if req.url.ends_with("/jarv/api/v1/endpoints/enterprise/encoded") {
                assert!(req.headers.iter().any(|(k, v)| k == "Authorization" && v == "Bearer dt-old"));
                assert!(req.headers.iter().any(|(k, v)| k == "x-gw-user-id" && v == "uid-1"));
                let payload = r#"{"inferNodes":[{"url":"https://ent.example","region":"39","type":"public"}]}"#;
                return Ok(mock_response(200, b64::encode(payload.as_bytes())));
            }
            if req.url.ends_with("/algo/api/v2/model/list") {
                assert!(req.headers.iter().any(|(k, v)| k == "X-Qoder-Region" && v == "39"));
                return Ok(mock_response(200, r#"{"assistant":[{"key":"fast","display_name":"Fast","enable":true}]}"#));
            }
            if req.url.ends_with("/sash/api/v2/me/usage") {
                if req.headers.iter().any(|(k, v)| k == "Authorization" && v == "Bearer dt-old") {
                    return Ok(mock_response(401, "expired"));
                }
                return Ok(mock_response(200, r#"{"displayMode":"unsupported"}"#));
            }
            if req.url.ends_with("/api/v1/deviceToken/refresh") {
                return Ok(mock_response(200, r#"{"device_token":"dt-new","refresh_token":"rt-new","expires_at":"2035-01-01T00:00:00Z"}"#));
            }
            if req.url.ends_with("/api/v2/quota/usage") {
                return Ok(mock_response(200, r#"{"userId":"u1","totalUsagePercentage":25.0,"isQuotaExceeded":false,"expiresAt":1797004800000}"#));
            }
            if req.url.ends_with("/api/v2/user/plan") {
                return Ok(mock_response(200, r#"{"user_type":"Pro","plan_tier_name":"Pro","is_paid_plan":true}"#));
            }
            Ok(mock_response(404, "{}"))
        })));

        let expires = crate::now_unix_secs() + 3600;
        let device = test_device();
        let store = Arc::new(MemoryStore(Mutex::new(Some(make_creds(Region::Intl, "dt-old", "rt-old", expires)))));
        let session = Arc::new(Session::builder(transport.clone(), device.clone(), store).load().await.unwrap());
        let endpoints = Arc::new(EndpointResolver::new(transport.clone(), device.clone(), Arc::clone(&session), true));
        let client = Arc::new(Client::new(transport, device, session));
        let models = ModelProvider::new(Arc::clone(&client), Arc::clone(&endpoints));
        let usage = UsageProvider::new(client, endpoints);

        let catalog = models.list_models().await.unwrap();
        assert_eq!(catalog.groups["assistant"].len(), 1);

        let overview = usage.fetch_usage_overview().await.unwrap();
        assert_eq!(overview.plan.user_type, "Pro");
        let AccountUsage::Standard { usage } = overview.usage else {
            unreachable!("expected Standard fallback usage");
        };
        assert_eq!(usage.total_usage_percentage, 25.0);
    }
}
