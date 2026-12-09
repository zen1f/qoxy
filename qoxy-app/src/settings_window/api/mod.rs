//! 配置窗口本地通信接口层：定义服务端端口、协议帧、服务端（[`Server`]）与默认客户端（[`Client`]）

mod addr;
mod client;
mod message;
mod server;

use anyhow::Result;

use crate::settings::AppSettings;

/// 父进程注入给配置窗口子进程的通信地址环境变量名
pub const ADDR_ENV_KEY: &str = "QOXY_SETTINGS_ADDR";

pub use addr::Addr;
pub use client::Client;
pub use message::Error;
pub use server::Server;

/// 上游模型活动信息值对象
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelPromotion {
    pub active: bool,
    pub badge: Option<String>,
    pub window_end: Option<String>,
    pub description: Option<String>,
    pub window_start: Option<String>,

    pub discount_factor: Option<f64>,
    pub before_price_factor: Option<f64>,
}

/// 上游可用模型条目值对象
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    pub key: String,
    pub display_name: String,

    pub is_free: bool,
    pub price_factor: Option<f64>,
    pub original_price_factor: Option<f64>,
    pub promotion: Option<ModelPromotion>,
}

/// 配置读写服务端口（由 `settings_window::service` 实现，也由 [`Client`] 作为客户端实现）
pub trait SettingsService: Send + Sync {
    fn load(&self) -> AppSettings;

    /// 保存更新后的配置
    ///
    /// # Errors
    ///
    /// 配置校验失败或持久化失败时返回错误。
    fn save(&self, updated: AppSettings) -> Result<()>;

    /// 打开配置文件
    ///
    /// # Errors
    ///
    /// 调用系统打开配置文件失败时返回错误。
    fn open_config_file(&self) -> Result<()>;
}

/// 模型目录查询服务端口（由 `settings_window::service` 实现，也由 [`Client`] 作为客户端实现）
pub trait ModelCatalogService: Send + Sync {
    /// 获取上游可用模型列表
    ///
    /// # Errors
    ///
    /// 拉取上游模型列表失败时返回错误。
    fn list_models(&self) -> Result<Vec<Model>>;
}
