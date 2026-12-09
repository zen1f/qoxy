use anyhow::{Result, bail};
use clap::Args;
use qoxy_core::{AccountAuth, AuthService};

use super::{QoderBackend, shutdown_signal};
use crate::config::{AppConfig, QoderCliOptions};

#[derive(Args)]
pub struct Logout;

impl Logout {
    /// 吊销并删除本地凭证
    pub async fn run(&self, config: &AppConfig) -> Result<()> {
        let cli_opts = QoderCliOptions::from(&config.qoder);
        let backend = QoderBackend::open(&cli_opts).await?;
        let auth = AccountAuth::new(backend.auth_provider()).await;

        let removed = tokio::select! {
            result = auth.logout() => result?,
            _ = shutdown_signal() => {
                tracing::info!("logout cancelled");
                bail!("logout cancelled");
            }
        };
        tracing::info!(
            credentials_path = %cli_opts.paths.credentials_path.display(),
            removed,
            "logged out"
        );
        Ok(())
    }
}
