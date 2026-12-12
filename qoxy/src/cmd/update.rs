//! `qoxy update` 子命令：检查最新 GitHub Release 版本并输出下载页面链接

use std::io::{self, Write as _};

use anyhow::{Context, Result};
use clap::Args;
use qoxy::release::ReleaseFetcher;

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Args)]
pub struct Update;

impl Update {
    /// 检查是否存在新版本并打印结果与 GitHub Release 页面链接
    ///
    /// # Errors
    ///
    /// 初始化检查器或查询远端版本失败时返回错误。
    pub async fn run(&self) -> Result<()> {
        let fetcher = ReleaseFetcher::official().context("初始化版本检查器失败")?;
        let Some(latest) = fetcher.check_latest(CURRENT_VERSION).await.context("检查更新失败")? else {
            write_line(&format!("当前已是最新版本 (v{CURRENT_VERSION})。"));
            return Ok(());
        };

        write_line(&format!("当前版本: v{CURRENT_VERSION}"));
        write_line(&format!("发现新版本: v{}", latest.version));
        write_line(&format!("下载页面: {}", latest.release_url));
        Ok(())
    }
}

fn write_line(msg: &str) {
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "{msg}");
    let _ = stdout.flush();
}
