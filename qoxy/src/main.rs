//! `qoxy` 生产入口与装配根：CLI 解析、日志初始化、信号监听、优雅退出与 `qoxy-qoder-cli` / `qoxy-core` 装配

#![allow(unused_crate_dependencies)]

mod cmd;
mod config;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Parser;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::cmd::Command;
use crate::config::AppConfig;

#[cfg(not(target_env = "msvc"))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[derive(Parser)]
#[command(name = "qoxy", about = "Qoxy OpenAI-compatible proxy server for Qoder")]
struct Cli {
    /// 配置文件路径
    #[arg(long = "conf", global = true)]
    conf: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::from("info"))),
        )
        .init();

    let cli = Cli::parse();

    let conf_path = cli.conf.as_deref().unwrap_or_else(|| Path::new(config::DEFAULT_PATH));
    let app_config = AppConfig::load(cli.conf.as_deref()).with_context(|| format!("load config from {}", conf_path.display()))?;

    match cli.command {
        Some(Command::Login(cmd)) => cmd.run(&app_config).await,
        Some(Command::Logout(cmd)) => cmd.run(&app_config).await,
        Some(Command::Serve(cmd)) => cmd.run(app_config, conf_path).await,
        _ => Err(anyhow::anyhow!("no command specified")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{Login, Logout};

    #[test]
    fn test_cli_parses_subcommands_and_conf() {
        let login_cn = Cli::try_parse_from(["qoxy", "--conf", "custom.yaml", "login", "--cn"]).unwrap();
        assert_eq!(login_cn.conf.as_deref(), Some(Path::new("custom.yaml")));
        assert!(matches!(login_cn.command, Some(Command::Login(Login { cn: true }))));

        let logout = Cli::try_parse_from(["qoxy", "logout"]).unwrap();
        assert!(matches!(logout.command, Some(Command::Logout(Logout))));

        let serve = Cli::try_parse_from(["qoxy"]).unwrap();
        assert!(serve.command.is_none());
    }
}
