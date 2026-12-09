//! 系统剪贴板适配器（实现 `ui::menu::Clipboard`）

use anyhow::{Context, Result};

use crate::menu::ui::Clipboard;

/// 基于 `arboard` 的跨平台剪贴板实现
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClipboard;

impl Clipboard for SystemClipboard {
    fn copy(&self, text: &str) -> Result<()> {
        let mut clipboard = arboard::Clipboard::new().context("打开系统剪贴板失败")?;
        clipboard.set_text(text.to_owned()).context("写入系统剪贴板失败")
    }
}
