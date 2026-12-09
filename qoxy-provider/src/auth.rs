//! 账号区域（[`AccountRegion`]）、认证状态（[`AuthState`]）、登录会话（[`LoginSession`]）与认证提供者契约（[`AuthProvider`]）

use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::ProviderError;

/// 账号所属区域值对象（`intl` / `cn`）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountRegion {
    /// 国际版
    #[default]
    Intl,
    /// 中国版
    Cn,
}

/// 认证状态值对象
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthState {
    Unauthenticated,
    Expired,
    Authenticated { region: AccountRegion },
}

/// 单次登录会话出站契约（由具体认证提供者实现）
#[async_trait]
pub trait LoginSession: Send {
    /// 返回供用户完成授权的 URL
    fn authorize_url(&self) -> &str;

    /// 按实现方默认超时等待登录完成，返回登录账号所属区域
    async fn wait(self: Box<Self>) -> Result<AccountRegion, ProviderError>;

    /// 在指定超时内等待登录完成；超时后停止底层轮询并返回 [`ProviderError::LoginTimeout`]
    async fn wait_timeout(self: Box<Self>, timeout: Duration) -> Result<AccountRegion, ProviderError>;
}

/// 认证出站提供者契约
#[async_trait]
pub trait AuthProvider: Send + Sync {
    /// 返回当前已知认证状态（不发起网络请求）
    async fn state(&self) -> AuthState;

    /// 发起一次新的登录会话，返回可供调用方获取授权链接并等待完成的 [`LoginSession`]
    async fn begin_login(&self, region: AccountRegion) -> Result<Box<dyn LoginSession>, ProviderError>;

    /// 吊销并删除本地凭证，返回本地原本是否存在凭证
    async fn logout(&self) -> Result<bool, ProviderError>;
}

impl AccountRegion {
    /// 返回小写字符串表示（`"intl"` / `"cn"`）
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Intl => "intl",
            Self::Cn => "cn",
        }
    }
}
