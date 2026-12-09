//! 认证域契约与编排服务：账号区域、认证状态、登录会话、[`AuthError`]、[`AuthService`] 与 [`AccountAuth`]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
pub use qoxy_provider::{AccountRegion, AuthState};
use qoxy_provider::{AuthProvider, LoginSession as ProviderLoginSession, ProviderError};
use tokio::sync::watch;

/// 认证域错误
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// 当前未登录
    #[error("not authenticated")]
    NotAuthenticated,
    /// 凭证已过期或被吊销
    #[error("credentials expired: {0}")]
    Expired(String),
    /// 登录授权轮询超时
    #[error("login timed out")]
    LoginTimeout,
    /// 上游认证服务调用失败
    #[error("upstream auth error: {0}")]
    Upstream(String),
    /// 本地凭证存储读写失败
    #[error("credential storage error: {0}")]
    Storage(String),
}

/// 单次登录会话入站契约（完成时同步更新认证状态）
#[async_trait]
pub trait LoginSession: Send {
    /// 返回供用户完成授权的 URL
    fn authorize_url(&self) -> &str;

    /// 按默认超时等待登录完成并更新认证状态
    async fn wait(self: Box<Self>) -> Result<AuthState, AuthError>;

    /// 在指定超时内等待登录完成；超时后停止底层轮询并返回 [`AuthError::LoginTimeout`]
    async fn wait_timeout(self: Box<Self>, timeout: Duration) -> Result<AuthState, AuthError>;
}

/// 认证域入站领域服务 Trait
#[async_trait]
pub trait AuthService: Send + Sync + 'static {
    /// 发起一次新的登录会话
    async fn begin_login(&self, region: AccountRegion) -> Result<Box<dyn LoginSession>, AuthError>;

    /// 吊销并删除凭证，返回本地原本是否存在凭证
    async fn logout(&self) -> Result<bool, AuthError>;

    /// 返回当前认证状态快照
    fn state(&self) -> AuthState;

    /// 订阅认证状态变化
    fn subscribe(&self) -> watch::Receiver<AuthState>;
}

struct AccountLoginSession {
    inner: Box<dyn ProviderLoginSession>,
    state_tx: Arc<watch::Sender<AuthState>>,
}

/// 认证域核心编排服务：持有底层 [`AuthProvider`] 并维护单写者 `AuthState` 广播通道
pub struct AccountAuth {
    provider: Arc<dyn AuthProvider>,
    state_tx: Arc<watch::Sender<AuthState>>,
}

impl AccountAuth {
    /// 读取底层提供者当前状态并初始化 [`AccountAuth`]
    pub async fn new(provider: Arc<dyn AuthProvider>) -> Self {
        let initial = provider.state().await;
        let (state_tx, _) = watch::channel(initial);
        Self {
            provider,
            state_tx: Arc::new(state_tx),
        }
    }

    /// 上游运行期返回 [`ProviderError::InvalidGrant`] 时推进状态为 [`AuthState::Expired`]
    pub(crate) fn mark_expired(&self) {
        let transitioned = self.state_tx.send_if_modified(|state| {
            if matches!(state, AuthState::Expired) {
                return false;
            }
            *state = AuthState::Expired;
            true
        });
        if transitioned {
            tracing::warn!("marked credentials as expired");
        }
    }
}

#[async_trait]
impl AuthService for AccountAuth {
    async fn begin_login(&self, region: AccountRegion) -> Result<Box<dyn LoginSession>, AuthError> {
        let inner = self.provider.begin_login(region).await.map_err(map_auth_error).inspect_err(|err| {
            tracing::warn!(region = region.as_str(), error = %err, "failed to start login");
        })?;
        Ok(Box::new(AccountLoginSession {
            inner,
            state_tx: Arc::clone(&self.state_tx),
        }))
    }

    async fn logout(&self) -> Result<bool, AuthError> {
        let removed = self.provider.logout().await.map_err(map_auth_error).inspect_err(|err| {
            tracing::warn!(error = %err, "logout failed");
        })?;
        self.state_tx.send_replace(AuthState::Unauthenticated);
        tracing::info!(removed, "logged out");
        Ok(removed)
    }

    fn state(&self) -> AuthState {
        *self.state_tx.borrow()
    }

    fn subscribe(&self) -> watch::Receiver<AuthState> {
        self.state_tx.subscribe()
    }
}

#[async_trait]
impl LoginSession for AccountLoginSession {
    fn authorize_url(&self) -> &str {
        self.inner.authorize_url()
    }

    async fn wait(self: Box<Self>) -> Result<AuthState, AuthError> {
        let region = self.inner.wait().await.map_err(map_auth_error).inspect_err(|err| {
            tracing::warn!(error = %err, "login failed");
        })?;
        let next = AuthState::Authenticated { region };
        self.state_tx.send_replace(next);
        tracing::info!(region = region.as_str(), "login completed");
        Ok(next)
    }

    async fn wait_timeout(self: Box<Self>, timeout: Duration) -> Result<AuthState, AuthError> {
        let region = self.inner.wait_timeout(timeout).await.map_err(map_auth_error).inspect_err(|err| {
            tracing::warn!(error = %err, "login failed");
        })?;
        let next = AuthState::Authenticated { region };
        self.state_tx.send_replace(next);
        tracing::info!(region = region.as_str(), "login completed");
        Ok(next)
    }
}

fn map_auth_error(err: ProviderError) -> AuthError {
    match err {
        ProviderError::Unauthenticated => AuthError::NotAuthenticated,
        ProviderError::InvalidGrant { detail } => AuthError::Expired(detail),
        ProviderError::LoginTimeout => AuthError::LoginTimeout,
        ProviderError::Storage(msg) => AuthError::Storage(msg),
        other => AuthError::Upstream(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct StubLoginSession {
        url: String,
        result: Mutex<Option<Result<AccountRegion, ProviderError>>>,
    }

    struct StubAuthProvider {
        initial: AuthState,
        login_result: Mutex<Option<Result<AccountRegion, ProviderError>>>,
        logout_result: Mutex<Option<Result<bool, ProviderError>>>,
    }

    #[async_trait]
    impl ProviderLoginSession for StubLoginSession {
        fn authorize_url(&self) -> &str {
            &self.url
        }

        async fn wait(self: Box<Self>) -> Result<AccountRegion, ProviderError> {
            self.result.lock().unwrap().take().unwrap()
        }

        async fn wait_timeout(self: Box<Self>, _timeout: Duration) -> Result<AccountRegion, ProviderError> {
            self.result.lock().unwrap().take().unwrap()
        }
    }

    #[async_trait]
    impl AuthProvider for StubAuthProvider {
        async fn state(&self) -> AuthState {
            self.initial
        }

        async fn begin_login(&self, region: AccountRegion) -> Result<Box<dyn ProviderLoginSession>, ProviderError> {
            let result = self.login_result.lock().unwrap().take().unwrap_or(Ok(region));
            Ok(Box::new(StubLoginSession {
                url: format!("https://example.com/auth?region={}", region.as_str()),
                result: Mutex::new(Some(result)),
            }))
        }

        async fn logout(&self) -> Result<bool, ProviderError> {
            self.logout_result.lock().unwrap().take().unwrap_or(Ok(true))
        }
    }

    #[tokio::test]
    async fn test_account_auth_lifecycle_and_expiration_broadcast() {
        let provider = Arc::new(StubAuthProvider {
            initial: AuthState::Unauthenticated,
            login_result: Mutex::new(Some(Ok(AccountRegion::Cn))),
            logout_result: Mutex::new(Some(Ok(true))),
        });

        let auth = AccountAuth::new(provider).await;
        let mut rx = auth.subscribe();
        assert_eq!(auth.state(), AuthState::Unauthenticated);

        let login = auth.begin_login(AccountRegion::Cn).await.unwrap();
        assert!(login.authorize_url().contains("region=cn"));
        let next = login.wait().await.unwrap();
        assert_eq!(next, AuthState::Authenticated { region: AccountRegion::Cn });
        assert_eq!(auth.state(), AuthState::Authenticated { region: AccountRegion::Cn });
        rx.changed().await.unwrap();
        assert_eq!(*rx.borrow(), AuthState::Authenticated { region: AccountRegion::Cn });

        auth.mark_expired();
        rx.changed().await.unwrap();
        assert_eq!(*rx.borrow(), AuthState::Expired);
        assert_eq!(auth.state(), AuthState::Expired);

        assert!(auth.logout().await.unwrap());
        rx.changed().await.unwrap();
        assert_eq!(*rx.borrow(), AuthState::Unauthenticated);
    }

    #[tokio::test]
    async fn test_account_auth_maps_timeout_and_storage_errors() {
        let provider = Arc::new(StubAuthProvider {
            initial: AuthState::Unauthenticated,
            login_result: Mutex::new(Some(Err(ProviderError::LoginTimeout))),
            logout_result: Mutex::new(Some(Err(ProviderError::Storage("io".to_string())))),
        });

        let auth = AccountAuth::new(provider).await;
        let login = auth.begin_login(AccountRegion::Intl).await.unwrap();
        assert!(matches!(login.wait_timeout(Duration::from_secs(1)).await.unwrap_err(), AuthError::LoginTimeout));
        assert!(matches!(auth.logout().await.unwrap_err(), AuthError::Storage(msg) if msg == "io"));
    }
}
