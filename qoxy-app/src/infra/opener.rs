//! 系统文件与 URL 打开适配器（实现 `FileOpener` 与 `controller::menu::BrowserOpener`）

use std::path::Path;

use anyhow::{Context, Result};

use crate::FileOpener;
use crate::menu::controller::BrowserOpener;

/// 基于 `open` crate 的跨平台打开实现
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemOpener;

impl FileOpener for SystemOpener {
    fn open_path(&self, path: &Path) -> Result<()> {
        open::that(path).with_context(|| format!("打开路径失败: {}", path.display()))
    }
}

impl BrowserOpener for SystemOpener {
    fn open_url(&self, url: &str) -> Result<()> {
        open::that(url).with_context(|| format!("打开链接失败: {url}"))
    }
}
