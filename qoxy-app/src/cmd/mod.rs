//! `qoxy-app` 子命令定义与默认主应用入口

mod app;
mod settings;

pub use app::App;
use clap::Subcommand;
pub use settings::Settings;

#[derive(Subcommand)]
pub enum Command {
    /// 启动独立配置窗口子进程
    Settings(Settings),
}
