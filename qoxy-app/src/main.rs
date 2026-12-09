//! `qoxy-app` 生产入口：CLI 解析与命令分发（默认启动常驻状态栏应用，支持 `settings` 独立配置窗口子进程）

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(unused_crate_dependencies)]

mod cmd;

use std::io::Write as _;
use std::process::ExitCode;

use clap::Parser;

use crate::cmd::{App, Command};

#[derive(Parser)]
#[command(name = "qoxy-app", about = "Qoxy 桌面状态栏应用")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    match cli.command {
        Some(Command::Settings(cmd)) => match cmd.run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                let _ = writeln!(std::io::stderr(), "配置窗口运行失败: {err:#}");
                ExitCode::from(1)
            }
        },
        None => match App::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(%err, "Qoxy 桌面应用启动失败");
                ExitCode::from(1)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::Settings;

    #[test]
    fn test_cli_parses_default_and_settings_subcommand() {
        let default_app = Cli::try_parse_from(["qoxy-app"]).unwrap();
        assert!(default_app.command.is_none());

        let settings = Cli::try_parse_from(["qoxy-app", "settings"]).unwrap();
        assert!(matches!(settings.command, Some(Command::Settings(Settings { logged_in: false }))));

        let settings_logged_in = Cli::try_parse_from(["qoxy-app", "settings", "--logged-in"]).unwrap();
        assert!(matches!(settings_logged_in.command, Some(Command::Settings(Settings { logged_in: true }))));
    }
}
