//! `qoxy-qoder-cli`：Qoder CLI 1.1.97（`Bun/1.4.4`）出口协议与认证实现
//!
//! 职责边界：
//! - 基础设施平铺独立：`transport`（纯 HTTP/TLS 与 `Bun/1.4.4` 指纹）、`b64`（自定义 Base64 混淆）、
//!   `openapi`（OpenAPI 通道请求修饰）、`cosy`（Cosy 签名与混淆编码）、`endpoint`（端点拓扑与动态发现）；
//! - 底层基础设施独立可注入：[`HttpTransport`]（共享连接池与 `Bun/1.4.4` 指纹）、[`Device`]（宿主机画像）、
//!   [`EndpointResolver`]（端点拓扑与动态发现）；
//! - 认证闭环：`auth/` 通过 [`Session`] 消费外部注入的传输与设备画像，闭环管理登录、登出、存储与单飞续期；
//! - 通用鉴权客户端：[`Client`] 与具体协议彻底解耦，只负责凭证获取、调用请求对象自行签名并处理 HTTP 401 续期重放；
//! - 协议请求模型：`cosy::CosyRequest` 与 `openapi::OpenApiRequest` 各自实现签名/修饰逻辑；
//! - 上游能力提供者：[`ModelProvider`]、[`ChatProvider`]、[`UsageProvider`] 各自组合 `Arc<Client>` 与 `Arc<EndpointResolver>`。

mod auth;
mod b64;
mod chat;
mod client;
mod device;
mod endpoint;
mod error;
mod model;
mod transport;
mod usage;

use std::time::{SystemTime, UNIX_EPOCH};

pub use auth::{CredentialStore, Credentials, FileStore, Session, SessionBuilder};
pub use chat::ChatProvider;
pub use client::Client;
pub use device::Device;
pub use endpoint::EndpointResolver;
pub use error::Error;
pub use model::ModelProvider;
pub use qoxy_provider::AccountRegion as Region;
pub use transport::HttpTransport;
pub use usage::UsageProvider;

pub(crate) const CLI_VERSION: &str = "1.1.97";
pub(crate) const CLIENT_TYPE: &str = "5";

pub(crate) fn now_unix_secs() -> i64 {
    i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())).unwrap_or(0)
}

pub(crate) fn now_unix_millis() -> i64 {
    i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis())).unwrap_or(0)
}
