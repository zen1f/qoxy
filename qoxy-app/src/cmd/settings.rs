//! 独立配置窗口子进程命令（[`Settings`]）

use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Args;
use qoxy_app::settings_window::api::{ADDR_ENV_KEY, Addr, Client};
use qoxy_app::settings_window::ui::{ModelCatalog, SettingsEditor, SettingsWindow};

/// 值对象 Settings：承载 `settings` 子命令参数并连接主进程运行配置窗口
#[derive(Args)]
pub struct Settings {
    /// 当前账号是否处于已登录状态
    #[arg(long)]
    pub logged_in: bool,
}

impl Settings {
    /// 连接主进程本地通信服务并运行配置窗口直至关闭
    ///
    /// # Errors
    ///
    /// 缺少通信地址环境变量、连接主进程失败或窗口初始化失败时返回错误。
    pub fn run(&self) -> Result<()> {
        let raw_addr = std::env::var(ADDR_ENV_KEY).with_context(|| format!("缺少环境变量 {ADDR_ENV_KEY}"))?;
        let addr = Addr::parse(&raw_addr).context("解析配置窗口通信地址失败")?;
        let client = Arc::new(Client::connect(&addr).context("连接主进程配置服务失败")?);

        let settings: Arc<dyn SettingsEditor> = Arc::clone(&client) as Arc<dyn SettingsEditor>;
        let models: Arc<dyn ModelCatalog> = client;
        let _ = SettingsWindow::run(settings, models, self.logged_in)?;
        Ok(())
    }
}
