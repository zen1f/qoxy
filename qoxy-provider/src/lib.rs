//! `qoxy-provider`：纯运行期上游能力契约层
//!
//! 定义跨 Qoder CLI / 未来 Qoder Desktop 共享的通信模型与细粒度能力 Trait：
//! - [`AuthProvider`]：认证状态查询、登录会话与登出（[`AccountRegion`] / [`AuthState`] / [`LoginSession`]）
//! - [`ModelProvider`]：拉取模型目录（[`ModelCatalog`] / [`Model`]）
//! - [`ChatProvider`]：发起流式对话推理（[`ChatRequest`] -> [`ChatStream`]）
//! - [`UsageProvider`]：查询账号额度与订阅套餐（[`UsageOverview`]）
//!
//! 本 crate 零网络库、零加密库、零 `std::fs`、零业务逻辑与上游协议反序列化规则。

mod auth;
mod chat;
mod model;
mod usage;

pub use auth::{AccountRegion, AuthProvider, AuthState, LoginSession};
pub use chat::{
    ChatContent, ChatContentPart, ChatEvent, ChatImageUrl, ChatMessage, ChatParameters, ChatProvider, ChatRequest, ChatStream, ChatToolCall, ChatToolFunction,
    CompletionTokensDetails, PromptTokensDetails, TokenUsage, ToolCallDelta, ToolFunctionDelta,
};
pub use model::{LocalizedText, Model, ModelCatalog, ModelPromotion, ModelProvider};
pub use usage::{
    AccountUsage, CreditUsage, DedicatedResourcePackage, EnterpriseUsage, FeaturePermissions, OrganizationResourcePackage, QuotaBucket, UsageOverview,
    UsageProvider, UserOrganization, UserPlan,
};

/// 上游运行期统一错误
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    /// 上游未认证或凭证已失效，需重新登录
    #[error("not authenticated")]
    Unauthenticated,
    /// 刷新令牌失效或已被吊销
    #[error("refresh token is invalid or revoked: {detail}")]
    InvalidGrant { detail: String },
    /// 登录授权轮询超时
    #[error("login timed out")]
    LoginTimeout,
    /// 本地凭证存储读写失败
    #[error("credential storage error: {0}")]
    Storage(String),
    /// 上游返回非 2xx HTTP 状态码
    #[error("upstream HTTP {status}: {body}")]
    HttpStatus { status: u16, body: String },
    /// 网络传输、连接或流读取错误
    #[error("transport error: {0}")]
    Transport(String),
    /// 上游协议或序列化/签名错误
    #[error("protocol error: {0}")]
    Protocol(String),
    /// 上游返回了结构不合法或缺失关键字段的响应
    #[error("invalid upstream response: {0}")]
    InvalidResponse(String),
}
