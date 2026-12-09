use std::io::Write;

use anyhow::{Result, bail};
use clap::Args;
use qoxy_core::{AccountAuth, AccountRegion, AuthService, AuthState};

use super::{QoderBackend, shutdown_signal};
use crate::config::{AppConfig, QoderCliOptions};

#[derive(Args)]
pub struct Login {
    /// 登录中国版账号（默认国际版）
    #[arg(long)]
    pub cn: bool,
}

impl Login {
    /// 执行独立 Qoder CLI PKCE 登录并落盘凭证
    pub async fn run(&self, config: &AppConfig) -> Result<()> {
        let cli_opts = QoderCliOptions::from(&config.qoder);
        let region = if self.cn { AccountRegion::Cn } else { AccountRegion::Intl };
        let backend = QoderBackend::open(&cli_opts).await?;
        let auth = AccountAuth::new(backend.auth_provider()).await;

        let login_session = auth.begin_login(region).await?;
        let authorize_url = login_session.authorize_url().to_string();
        {
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "\nPlease open the following URL in your browser to sign in:\n\n  {authorize_url}\n");
            let _ = writeln!(stdout, "Waiting for authorization...");
            let _ = stdout.flush();
        }
        try_open_browser(&authorize_url);

        let state = tokio::select! {
            result = login_session.wait() => result?,
            _ = shutdown_signal() => {
                tracing::info!("login cancelled");
                bail!("login cancelled");
            }
        };

        let logged_region = match state {
            AuthState::Authenticated { region } => region,
            AuthState::Unauthenticated | AuthState::Expired => region,
        };

        tracing::info!(
            region = logged_region.as_str(),
            credentials_path = %cli_opts.paths.credentials_path.display(),
            "login succeeded and credentials saved"
        );
        Ok(())
    }
}

// 桌面环境尽力唤起系统浏览器；容器/SSH/无头环境静默忽略
fn try_open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();

    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
            let _ = std::process::Command::new("xdg-open").arg(url).spawn();
        }
    }

    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
}
