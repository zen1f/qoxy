//! 配置窗口主进程侧服务实现（实现 [`crate::settings_window::api`] 定义的端口）

pub mod config;
pub mod models;

pub use config::{ConfigService, SettingsSavedObserver};
pub use models::ModelCatalog;
