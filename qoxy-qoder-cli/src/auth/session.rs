//! 认证会话闭环（[`Session`]）与凭证持久化端口（[`CredentialStore`]）
//!
//! 职责边界：
//! - 谁消费谁定义：[`CredentialStore`] 由唯一消费方 [`Session`] 定义；
//! - 消费外部注入的 [`HttpTransport`] 与 [`Device`]，不托管也不向外暴露底层传输或设备对象；
//! - 闭环管理凭证完整生命周期：PKCE 登录落盘、远端/本地登出、启动加载、运行期临期单飞续期与被拒单飞重刷；
//! - 遇 `invalid_grant` 自动清空内存并删除持久化凭证，遇瞬时 5xx/网络故障对未过期旧凭证降级复用；
//! - 不感知具体业务调用，不承载 HTTP 401 业务重试控制流。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use qoxy_provider::{AccountRegion, AuthProvider, AuthState, LoginSession, ProviderError};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::credentials::Credentials;
use super::token::DeviceTokenPayload;
use crate::Error;
use crate::client::OpenApiRequest;
use crate::device::Device;
use crate::endpoint::Topology;
use crate::transport::HttpTransport;

const DEFAULT_REFRESH_BEFORE: Duration = Duration::from_secs(300);

/// 异步凭证持久化端口（由 [`Session`] 唯一消费并定义）
#[async_trait]
pub trait CredentialStore: Send + Sync {
    /// 读取已持久化的凭证；不存在时返回 `Ok(None)`
    async fn load(&self) -> Result<Option<Credentials>, Error>;

    /// 原子保存或覆盖持久化凭证
    async fn save(&self, creds: &Credentials) -> Result<(), Error>;

    /// 删除持久化凭证；返回凭证原本是否存在并被移除
    async fn remove(&self) -> Result<bool, Error>;
}

/// [`Session`] 构建器
pub struct Builder {
    store: Arc<dyn CredentialStore>,
    device: Device,
    transport: HttpTransport,

    refresh_before: Duration,
}

/// 认证会话（闭环管理凭证登录、登出、存储与单飞续期；多方共享时使用 `Arc<Session>`）
pub struct Session {
    pub(super) store: Arc<dyn CredentialStore>,
    pub(super) device: Device,
    pub(super) transport: HttpTransport,

    pub(super) credentials: Arc<Mutex<Option<Arc<Credentials>>>>,
    refresh_before: Duration,
    pub(super) locally_expired: Arc<AtomicBool>,
}

enum StoreAction {
    Save(Arc<Credentials>),
    Remove,
}

#[derive(Serialize)]
struct RefreshTokenRequest<'a> {
    refresh_token: &'a str,
    machine_id: &'a str,
}

#[derive(Deserialize)]
struct RefreshTokenReply {
    #[serde(flatten)]
    token: DeviceTokenPayload,
}

impl Session {
    /// 返回 [`Builder`]
    pub fn builder(transport: HttpTransport, device: Device, store: Arc<dyn CredentialStore>) -> Builder {
        Builder::new(transport, device, store)
    }

    /// 以默认配置构造 [`Session`]（适用于登录与登出）
    pub fn new(transport: HttpTransport, device: Device, store: Arc<dyn CredentialStore>) -> Self {
        Self::builder(transport, device, store).build()
    }

    /// 尽力通知服务端吊销当前会话，随后清空内存并删除本地持久化凭证（远端吊销失败时降级继续删本地）
    ///
    /// 返回本地凭证原本是否存在并被删除。
    ///
    /// # Errors
    ///
    /// 读取或删除本地凭证失败时返回 [`Error::Storage`]
    pub async fn logout(&self) -> Result<bool, Error> {
        let current = {
            let mem = self.credentials.lock().await.clone();
            match mem {
                Some(creds) => Some(creds),
                None => self.store.load().await?.map(Arc::new),
            }
        };

        if let Some(creds) = current {
            let region = creds.region();
            let openapi_ep = Topology::new(region).openapi;
            let req = OpenApiRequest::post(openapi_ep, "/api/v1/deviceToken/delete").build().authorize(&self.device, Some(creds.device_token()));
            let revoke_result = match self.transport.send(req).await {
                Ok(resp) => resp.ensure_success().await,
                Err(err) => Err(err),
            };
            if let Err(err) = revoke_result {
                tracing::warn!(error = %err, "remote deviceToken/delete failed; continuing local logout");
            }
        }

        *self.credentials.lock().await = None;
        self.locally_expired.store(false, Ordering::Release);
        self.store.remove().await
    }

    /// 获取当前有效凭证；若凭证临期则自动触发单飞续期并持久化
    pub(crate) async fn acquire(&self) -> Result<Arc<Credentials>, Error> {
        let mut guard = self.credentials.lock().await;
        let Some(current) = guard.clone() else {
            return Err(Error::NotAuthenticated);
        };

        let now = crate::now_unix_secs();
        if !current.needs_refresh(now, self.refresh_before) {
            return Ok(current);
        }

        let outcome = self.refresh_locked(&mut guard, &current, now, true).await;
        drop(guard);

        match outcome {
            Ok((creds, action)) => {
                self.apply_store_action(action).await;
                Ok(creds)
            }
            Err((err, action)) => {
                self.apply_store_action(action).await;
                Err(err)
            }
        }
    }

    /// 针对被上游拒绝的凭证执行单飞刷新；若会话内部已轮换为新凭证则直接复用，避免并发风暴
    pub(crate) async fn refresh(&self, rejected: &Arc<Credentials>) -> Result<Arc<Credentials>, Error> {
        let mut guard = self.credentials.lock().await;
        let Some(current) = guard.clone() else {
            return Err(Error::NotAuthenticated);
        };

        if !Arc::ptr_eq(&current, rejected) {
            return Ok(current);
        }

        let now = crate::now_unix_secs();
        let outcome = self.refresh_locked(&mut guard, &current, now, false).await;
        drop(guard);

        match outcome {
            Ok((creds, action)) => {
                self.apply_store_action(action).await;
                Ok(creds)
            }
            Err((err, action)) => {
                self.apply_store_action(action).await;
                Err(err)
            }
        }
    }

    async fn refresh_locked(
        &self,
        slot: &mut Option<Arc<Credentials>>,
        current: &Arc<Credentials>,
        now: i64,
        allow_fallback_if_unexpired: bool,
    ) -> Result<(Arc<Credentials>, Option<StoreAction>), (Error, Option<StoreAction>)> {
        if !current.has_refresh_token() && allow_fallback_if_unexpired && !current.is_expired(now) {
            return Ok((Arc::clone(current), None));
        }

        if !current.has_refresh_token() {
            *slot = None;
            return Err((
                Error::InvalidGrant {
                    detail: "missing refresh_token".to_string(),
                },
                Some(StoreAction::Remove),
            ));
        }

        let updated = match self.refresh_once(current).await {
            Ok(updated) => updated,
            Err(err @ Error::InvalidGrant { .. }) => {
                *slot = None;
                return Err((err, Some(StoreAction::Remove)));
            }
            Err(err) if allow_fallback_if_unexpired && !current.is_expired(now) => {
                tracing::warn!(error = %err, "transient token refresh failure; falling back to unexpired credentials");
                return Ok((Arc::clone(current), None));
            }
            Err(err) => return Err((err, None)),
        };

        let arc = Arc::new(updated);
        *slot = Some(Arc::clone(&arc));
        tracing::info!("device token refreshed successfully");
        Ok((Arc::clone(&arc), Some(StoreAction::Save(arc))))
    }

    async fn refresh_once(&self, creds: &Credentials) -> Result<Credentials, Error> {
        let openapi_ep = Topology::new(creds.region()).openapi;
        let payload = RefreshTokenRequest {
            refresh_token: creds.refresh_token(),
            machine_id: self.device.id(),
        };
        let req = OpenApiRequest::post(openapi_ep, "/api/v1/deviceToken/refresh").json(&payload)?.build().authorize(&self.device, None);
        let parsed = match self.transport.send(req).await?.json::<RefreshTokenReply>().await {
            Ok(parsed) => parsed,
            Err(Error::HttpStatus {
                status: status @ (400 | 401),
                body,
            }) => {
                return Err(Error::InvalidGrant {
                    detail: format!("HTTP {status}: {body}"),
                });
            }
            Err(err) => return Err(err),
        };

        let token = parsed
            .token
            .into_token(crate::now_unix_secs())
            .ok_or_else(|| Error::InvalidResponse("refresh response missing device_token/token/access_token".to_string()))?;

        creds.with_refreshed_token(&token)
    }

    pub(super) fn shallow_clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            device: self.device.clone(),
            transport: self.transport.clone(),
            credentials: Arc::clone(&self.credentials),
            refresh_before: self.refresh_before,
            locally_expired: Arc::clone(&self.locally_expired),
        }
    }

    async fn apply_store_action(&self, action: Option<StoreAction>) {
        match action {
            None => {}
            Some(StoreAction::Save(creds)) => {
                if let Err(err) = self.store.save(&creds).await {
                    tracing::warn!(error = %err, "failed to persist refreshed credentials");
                }
            }
            Some(StoreAction::Remove) => {
                if let Err(err) = self.store.remove().await {
                    tracing::warn!(error = %err, "failed to remove invalidated credentials");
                }
            }
        }
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("device", &self.device).field("refresh_before", &self.refresh_before).finish_non_exhaustive()
    }
}

#[async_trait]
impl AuthProvider for Session {
    async fn state(&self) -> AuthState {
        if let Some(creds) = self.credentials.lock().await.as_ref() {
            return AuthState::Authenticated { region: creds.region() };
        }

        if self.locally_expired.load(Ordering::Acquire) {
            return AuthState::Expired;
        }

        AuthState::Unauthenticated
    }

    async fn begin_login(&self, region: AccountRegion) -> Result<Box<dyn LoginSession>, ProviderError> {
        Ok(Box::new(self.start_login(region)))
    }

    async fn logout(&self) -> Result<bool, ProviderError> {
        Session::logout(self).await.map_err(ProviderError::from)
    }
}

impl Builder {
    /// 以共享 [`HttpTransport`]、[`Device`] 与凭证存储初始化构建器
    pub fn new(transport: HttpTransport, device: Device, store: Arc<dyn CredentialStore>) -> Self {
        Self {
            store,
            device,
            transport,
            refresh_before: DEFAULT_REFRESH_BEFORE,
        }
    }

    /// 配置 Token 过期前提前刷新窗口
    pub const fn refresh_before(mut self, window: Duration) -> Self {
        self.refresh_before = window;
        self
    }

    /// 构造未预加载凭证的 [`Session`]（适用于登录与登出流程）
    pub fn build(self) -> Session {
        Session {
            store: self.store,
            device: self.device,
            transport: self.transport,
            credentials: Arc::new(Mutex::new(None)),
            refresh_before: self.refresh_before,
            locally_expired: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 从 [`CredentialStore`] 预加载凭证并构造已认证 [`Session`]（适用于服务启动阶段 fail-fast）
    ///
    /// # Errors
    ///
    /// 凭证缺失时返回 [`Error::NotAuthenticated`]；存储读取失败返回 [`Error::Storage`]。
    pub async fn load(self) -> Result<Session, Error> {
        let initial = self.store.load().await?.ok_or(Error::NotAuthenticated)?;
        Ok(Session {
            store: self.store,
            device: self.device,
            transport: self.transport,
            credentials: Arc::new(Mutex::new(Some(Arc::new(initial)))),
            refresh_before: self.refresh_before,
            locally_expired: Arc::new(AtomicBool::new(false)),
        })
    }

    /// 初始化会话并从存储加载本地凭证：
    /// - 无凭证 -> 内存保持 `None`
    /// - `refresh_token` 本地已过期 -> 删除存储并标记 `locally_expired`
    /// - 凭证有效 -> 载入内存
    ///
    /// # Errors
    ///
    /// 存储读取失败时返回 [`Error::Storage`]。
    pub async fn open(self) -> Result<Session, Error> {
        let Some(initial) = self.store.load().await? else {
            return Ok(Session {
                store: self.store,
                device: self.device,
                transport: self.transport,
                credentials: Arc::new(Mutex::new(None)),
                refresh_before: self.refresh_before,
                locally_expired: Arc::new(AtomicBool::new(false)),
            });
        };

        if initial.is_refresh_token_expired(crate::now_unix_secs()) {
            if let Err(err) = self.store.remove().await {
                tracing::warn!(error = %err, "failed to remove locally expired credentials");
            }
            return Ok(Session {
                store: self.store,
                device: self.device,
                transport: self.transport,
                credentials: Arc::new(Mutex::new(None)),
                refresh_before: self.refresh_before,
                locally_expired: Arc::new(AtomicBool::new(true)),
            });
        }

        Ok(Session {
            store: self.store,
            device: self.device,
            transport: self.transport,
            credentials: Arc::new(Mutex::new(Some(Arc::new(initial)))),
            refresh_before: self.refresh_before,
            locally_expired: Arc::new(AtomicBool::new(false)),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::{AtomicU16, AtomicUsize};

    use bytes::Bytes;
    use uuid::Uuid;

    use super::*;
    use crate::auth::token::DeviceToken;
    use crate::transport::{Request, Response, Transport};
    use crate::{Region, b64};

    fn mock_response(status: u16, body: impl Into<Bytes>) -> Response {
        let bytes = body.into();
        Response::from_stream(status, Box::pin(futures_util::stream::once(async move { Ok(bytes) })))
    }

    fn test_device() -> Device {
        let dir = std::env::temp_dir().join(format!("qoxy-session-test-{}", Uuid::new_v4()));
        let device = Device::load_or_create(&dir.join("machine_id")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        device
    }

    fn make_creds(region: Region, dt: &str, rt: &str, expires_at: i64) -> Credentials {
        let token = DeviceToken::new(dt.to_string(), Some(rt.to_string()), Some(expires_at), None).unwrap();
        Credentials::new(region, &token, "uid-1".to_string(), None, vec![], true).unwrap()
    }

    struct MemoryStore {
        creds: StdMutex<Option<Credentials>>,
        saves: AtomicUsize,
        removes: AtomicUsize,
    }

    impl MemoryStore {
        fn with(creds: Option<Credentials>) -> Self {
            Self {
                creds: StdMutex::new(creds),
                saves: AtomicUsize::new(0),
                removes: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl CredentialStore for MemoryStore {
        async fn load(&self) -> Result<Option<Credentials>, Error> {
            Ok(self.creds.lock().unwrap().clone())
        }

        async fn save(&self, creds: &Credentials) -> Result<(), Error> {
            self.saves.fetch_add(1, Ordering::SeqCst);
            *self.creds.lock().unwrap() = Some(creds.clone());
            Ok(())
        }

        async fn remove(&self) -> Result<bool, Error> {
            self.removes.fetch_add(1, Ordering::SeqCst);
            Ok(self.creds.lock().unwrap().take().is_some())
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

    fn mock_transport<F>(f: F) -> HttpTransport
    where
        F: Fn(Request) -> Result<Response, Error> + Send + Sync + 'static,
    {
        HttpTransport::from(Arc::new(FnTransport(f)))
    }

    #[tokio::test]
    async fn test_load_without_credentials_returns_not_authenticated() {
        let store = Arc::new(MemoryStore::with(None));
        let transport = mock_transport(|_| Ok(mock_response(200, "{}")));
        let err = Session::builder(transport, test_device(), store).load().await.unwrap_err();
        assert!(matches!(err, Error::NotAuthenticated));
    }

    #[tokio::test]
    async fn test_single_flight_refresh_dedup_and_persist() {
        let refresh_hits = Arc::new(AtomicUsize::new(0));
        let hits = Arc::clone(&refresh_hits);

        let transport = mock_transport(move |req: Request| {
            assert!(req.url.ends_with("/api/v1/deviceToken/refresh"));
            assert!(!req.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization")));
            hits.fetch_add(1, Ordering::SeqCst);
            Ok(mock_response(200, r#"{"device_token":"dt-rotated","refresh_token":"rt-rotated","expires_at":"2035-01-01T00:00:00Z"}"#))
        });

        let soon = crate::now_unix_secs() + 60;
        let initial = make_creds(Region::Intl, "dt-1", "rt-1", soon);
        let store = Arc::new(MemoryStore::with(Some(initial)));
        let session = Arc::new(Session::builder(transport, test_device(), store.clone()).refresh_before(Duration::from_secs(300)).load().await.unwrap());

        let initial_arc = { session.credentials.lock().await.clone().unwrap() };

        let mut tasks = Vec::new();
        for _ in 0..5 {
            let s = Arc::clone(&session);
            tasks.push(tokio::spawn(async move { s.acquire().await.unwrap() }));
        }
        let mut results = Vec::new();
        for t in tasks {
            results.push(t.await.unwrap());
        }
        for c in &results {
            assert_eq!(c.device_token(), "dt-rotated");
            assert_eq!(c.region(), Region::Intl);
            assert!(Arc::ptr_eq(c, &results[0]));
        }
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 1);
        assert_eq!(store.saves.load(Ordering::SeqCst), 1);

        // 持有旧凭证快照触发 refresh 时自动去重复用，不再重复打 refresh 接口
        let after_401 = session.refresh(&initial_arc).await.unwrap();
        assert!(Arc::ptr_eq(&after_401, &results[0]));
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn test_transient_503_falls_back_and_invalid_grant_removes_store() {
        let now = crate::now_unix_secs();

        // 503 瞬时故障降级复用未过期凭证
        let t503 = mock_transport(|_| Ok(mock_response(503, "busy")));
        let store1 = Arc::new(MemoryStore::with(Some(make_creds(Region::Intl, "dt-still-valid", "rt-1", now + 120))));
        let s1 = Session::builder(t503, test_device(), store1).refresh_before(Duration::from_secs(300)).load().await.unwrap();
        let creds = s1.acquire().await.unwrap();
        assert_eq!(creds.device_token(), "dt-still-valid");

        // 401 invalid_grant 清空内存并删除 store
        let t401 = mock_transport(|_| Ok(mock_response(401, r#"{"error":"invalid_grant"}"#)));
        let store2 = Arc::new(MemoryStore::with(Some(make_creds(Region::Intl, "dt-old", "rt-bad", now + 10))));
        let s2 = Session::builder(t401, test_device(), store2.clone()).refresh_before(Duration::from_secs(300)).load().await.unwrap();
        let err = s2.acquire().await.unwrap_err();
        assert!(matches!(err, Error::InvalidGrant { .. }));
        assert_eq!(store2.removes.load(Ordering::SeqCst), 1);
        assert!(matches!(s2.acquire().await.unwrap_err(), Error::NotAuthenticated));
    }

    #[tokio::test(start_paused = true)]
    async fn test_login_persists_session_and_logout_falls_back_on_remote_failure() {
        let poll_count = Arc::new(AtomicUsize::new(0));
        let delete_status = Arc::new(AtomicU16::new(200));

        let pc = Arc::clone(&poll_count);
        let ds = Arc::clone(&delete_status);
        let transport = mock_transport(move |req: Request| {
            if req.url.contains("/api/v1/deviceToken/poll?") {
                if pc.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Ok(mock_response(404, r#"{"errorCode":"NotFound"}"#));
                }
                return Ok(mock_response(200, r#"{"token":"dt-fresh","refresh_token":"rt-fresh","expires_at":"2030-01-01T00:00:00Z","user_id":"uid-poll"}"#));
            }
            if req.url.ends_with("/api/v1/userinfo") {
                return Ok(mock_response(200, b64::encode(br#"{"id":"uid-real","organization_id":"org-99"}"#)));
            }
            if req.url.ends_with("/api/v1/organizations/org-99/tags") {
                return Ok(mock_response(200, r#"{"tags":["enterprise","beta"]}"#));
            }
            if req.url.contains("/algo/api/v2/config/getDataPolicy?") {
                assert!(req.headers.iter().any(|(k, v)| k == "Authorization" && v.starts_with("Bearer COSY.")));
                return Ok(mock_response(200, r#"{"data":{"agreed":false}}"#));
            }
            if req.url.ends_with("/api/v3/user/status") {
                return Ok(mock_response(200, r#"{"ok":true}"#));
            }
            if req.url.ends_with("/api/v1/deviceToken/delete") {
                assert!(req.headers.iter().any(|(k, v)| k == "Authorization" && v == "Bearer dt-fresh"));
                let code = ds.load(Ordering::SeqCst);
                return Ok(mock_response(code, r#"{"ok":true}"#));
            }
            Ok(mock_response(404, "{}"))
        });

        let store = Arc::new(MemoryStore::with(None));
        let device = test_device();
        let expected_mid = format!("machine_id={}", device.id());
        let session = Session::new(transport, device, store.clone());

        let login_session = AuthProvider::begin_login(&session, Region::Intl).await.expect("begin_login should succeed");
        let seen_url = login_session.authorize_url().to_string();
        let region = login_session.wait().await.expect("login should succeed");
        let creds = store.load().await.unwrap().expect("credentials should be persisted");

        assert_eq!(region, Region::Intl);
        assert!(seen_url.starts_with("https://qoder.com/device/selectAccounts?sourceType=CLI&challenge="));
        assert!(seen_url.contains(&expected_mid));
        assert_eq!(creds.uid(), "uid-real");
        assert_eq!(creds.device_token(), "dt-fresh");
        assert_eq!(creds.organization_tags(), &["enterprise".to_string(), "beta".to_string()]);
        assert!(!creds.data_policy_agreed());
        assert_eq!(session.acquire().await.unwrap().device_token(), "dt-fresh");

        // 远端 500 失败时仍应降级删除本地凭证并清空内存
        delete_status.store(500, Ordering::SeqCst);
        assert!(session.logout().await.unwrap());
        assert!(store.load().await.unwrap().is_none());
        assert!(matches!(session.acquire().await.unwrap_err(), Error::NotAuthenticated));

        // 再次登出幂等返回 false
        assert!(!session.logout().await.unwrap());
    }

    #[tokio::test]
    async fn test_open_handles_missing_expired_and_valid_credentials() {
        let transport = mock_transport(|_| Ok(mock_response(200, "{}")));
        let now = crate::now_unix_secs();

        // 无凭证 -> Unauthenticated
        let store_empty = Arc::new(MemoryStore::with(None));
        let s_empty = Session::builder(transport.clone(), test_device(), store_empty).open().await.unwrap();
        assert_eq!(AuthProvider::state(&s_empty).await, AuthState::Unauthenticated);

        // refresh_token 已过期 -> 删盘并标记 Expired
        let expired_token = DeviceToken::new("dt-old".to_string(), Some("rt-expired".to_string()), Some(now + 3600), Some(now - 10)).unwrap();
        let expired_creds = Credentials::new(Region::Intl, &expired_token, "uid-1".to_string(), None, vec![], true).unwrap();
        let store_expired = Arc::new(MemoryStore::with(Some(expired_creds)));
        let s_expired = Session::builder(transport.clone(), test_device(), store_expired.clone()).open().await.unwrap();
        assert_eq!(AuthProvider::state(&s_expired).await, AuthState::Expired);
        assert_eq!(store_expired.removes.load(Ordering::SeqCst), 1);
        assert!(store_expired.load().await.unwrap().is_none());

        // 有效凭证 -> Authenticated
        let valid_token = DeviceToken::new("dt-ok".to_string(), Some("rt-ok".to_string()), Some(now + 3600), Some(now + 86_400)).unwrap();
        let valid_creds = Credentials::new(Region::Cn, &valid_token, "uid-2".to_string(), None, vec![], true).unwrap();
        let store_valid = Arc::new(MemoryStore::with(Some(valid_creds)));
        let s_valid = Session::builder(transport, test_device(), store_valid.clone()).open().await.unwrap();
        assert_eq!(AuthProvider::state(&s_valid).await, AuthState::Authenticated { region: AccountRegion::Cn });
        assert_eq!(store_valid.removes.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn test_auth_provider_login_clears_expired_and_logout_resets_state() {
        let transport = mock_transport(|req: Request| {
            if req.url.contains("/api/v1/deviceToken/poll?") {
                return Ok(mock_response(200, r#"{"token":"dt-new","refresh_token":"rt-new","expires_at":"2035-01-01T00:00:00Z","user_id":"uid-1"}"#));
            }
            if req.url.ends_with("/api/v1/userinfo") {
                return Ok(mock_response(200, b64::encode(br#"{"id":"uid-1"}"#)));
            }
            if req.url.contains("/algo/api/v2/config/getDataPolicy?") {
                return Ok(mock_response(200, r#"{"data":{"agreed":true}}"#));
            }
            if req.url.ends_with("/api/v3/user/status") || req.url.ends_with("/api/v1/deviceToken/delete") {
                return Ok(mock_response(200, r#"{"ok":true}"#));
            }
            Ok(mock_response(404, "{}"))
        });

        let now = crate::now_unix_secs();
        let expired_token = DeviceToken::new("dt-old".to_string(), None, Some(now + 60), None).unwrap();
        let expired_creds = Credentials::new(Region::Intl, &expired_token, "uid-old".to_string(), None, vec![], true).unwrap();
        let store = Arc::new(MemoryStore::with(Some(expired_creds)));

        let session = Session::builder(transport, test_device(), store).open().await.unwrap();
        let provider: &dyn AuthProvider = &session;
        assert_eq!(provider.state().await, AuthState::Expired);

        let login_session = provider.begin_login(AccountRegion::Cn).await.unwrap();
        assert!(login_session.authorize_url().starts_with("https://qoder.cn/device/selectAccounts"));
        let region = login_session.wait().await.unwrap();
        assert_eq!(region, AccountRegion::Cn);
        assert_eq!(provider.state().await, AuthState::Authenticated { region: AccountRegion::Cn });

        assert!(provider.logout().await.unwrap());
        assert_eq!(provider.state().await, AuthState::Unauthenticated);
    }

    #[tokio::test(start_paused = true)]
    async fn test_login_session_wait_timeout_stops_polling() {
        let poll_hits = Arc::new(AtomicUsize::new(0));
        let hits = Arc::clone(&poll_hits);
        let transport = mock_transport(move |req: Request| {
            if req.url.contains("/api/v1/deviceToken/poll?") {
                hits.fetch_add(1, Ordering::SeqCst);
            }
            Ok(mock_response(404, r#"{"errorCode":"NotFound"}"#))
        });

        let store = Arc::new(MemoryStore::with(None));
        let session = Session::new(transport, test_device(), store);
        let provider: &dyn AuthProvider = &session;

        let login_session = provider.begin_login(AccountRegion::Intl).await.unwrap();
        assert_eq!(poll_hits.load(Ordering::SeqCst), 0);

        let err = login_session.wait_timeout(Duration::from_millis(2_500)).await.unwrap_err();
        assert!(matches!(err, ProviderError::LoginTimeout));

        let hits_at_timeout = poll_hits.load(Ordering::SeqCst);
        assert_eq!(hits_at_timeout, 3);

        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(poll_hits.load(Ordering::SeqCst), hits_at_timeout);
    }

    #[test]
    fn test_error_mapping_covers_login_timeout_and_storage() {
        assert!(matches!(ProviderError::from(Error::LoginTimeout { attempts: 300 }), ProviderError::LoginTimeout));
        assert!(matches!(ProviderError::from(Error::Storage("disk full".to_string())), ProviderError::Storage(msg) if msg == "disk full"));
    }
}
