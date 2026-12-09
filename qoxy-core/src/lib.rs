//! `qoxy-core`：纯业务编排核心
//!
//! 仅依赖 `qoxy-openai`、`qoxy-provider` 与 `qoxy-debug`（零 `wreq`、零 `std::fs`、零 HTTP `Server` 与配置耦合），
//! 定义认证、模型目录与账号额度入站契约，负责认证状态广播、模型目录缓存与别名、额度归一化、会话路由与 Claude 会话池、OpenAI 协议适配与调试装饰器。

mod activity;
mod auth;
mod claude;
mod error;
mod model;
mod service;
mod session;
mod trace;
mod usage;

pub use activity::{InFlightRequest, InFlightRequestGuard, InFlightRequestService, InFlightRequestTracker};
pub use auth::{AccountAuth, AccountRegion, AuthError, AuthService, AuthState, LoginSession};
pub use claude::{ClaudeConfig, ClaudeProvider, KeepaliveConfig, PoolConfig, SessionCreateConfig};
pub use error::Error;
pub use model::{
    AliasModelProvider, LocalizedText, Model, ModelEntry, ModelError, ModelPromotion, ModelProvider, ModelRegistry, ModelService, UpstreamModelProvider,
};
pub use service::openai;
pub use session::{ChatSession, ChatSessionPool, Session, SessionPool, SessionRequest, SessionRouter};
pub use trace::TracingChatProvider;
pub use usage::{AccountUsage, UsageError, UsageOverview, UsageService, UsageSummary};
