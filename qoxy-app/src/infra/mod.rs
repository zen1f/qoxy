//! 基础设施适配层（实现 `lib`、`menu` 定义的出站端口）

mod autostart;
mod clipboard;
mod config_file;
mod notifier;
mod opener;
mod proxy;
mod qoder;
pub mod updater;

pub use autostart::AutoStart;
pub use clipboard::SystemClipboard;
pub use config_file::ConfigFile;
pub use notifier::SystemNotifier;
pub use opener::SystemOpener;
pub use proxy::HttpProxyServer;
pub use qoder::QoderBackend;
pub use updater::GitHubReleaseChecker;

pub use crate::logging::{default_log_path, init_file_logging};
