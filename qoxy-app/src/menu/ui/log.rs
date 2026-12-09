//! 日志域菜单模块：`LogController` 端口与 `LogMenu` 领域菜单对象

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tray_icon::menu::{MenuId, MenuItem, Submenu};

use super::{ClickOutcome, MenuEntry, SectionMenu};
use crate::FileOpener;

/// 日志域入站 UI 控制器端口
pub trait LogController {
    fn log_path(&self) -> &Path;

    /// 返回 Debug Traces 目录路径，不存在时先创建目录
    ///
    /// # Errors
    ///
    /// 创建目录失败时返回错误。
    fn ensure_debug_output_dir(&self) -> Result<PathBuf>;
}

struct LogEntries {
    app_log: MenuItem,
    debug_dir: MenuItem,
}

/// 日志域菜单对象：负责挂载「打开日志」子菜单并打开日志路径
pub(super) struct LogMenu {
    opener: Box<dyn FileOpener>,
    entries: Option<LogEntries>,
    controller: Box<dyn LogController>,
}

impl LogMenu {
    pub(super) fn new(controller: Box<dyn LogController>, opener: Box<dyn FileOpener>) -> Self {
        Self {
            opener,
            controller,
            entries: None,
        }
    }
}

impl MenuEntry for LogMenu {
    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        let app_log = MenuItem::new("应用日志", true, None);
        let debug_dir = MenuItem::new("Debug Traces 目录", true, None);
        let submenu = Submenu::with_items("打开日志", true, &[&app_log, &debug_dir]).context("创建日志子菜单失败")?;
        section.append(&submenu).context("添加日志子菜单失败")?;
        self.entries = Some(LogEntries { app_log, debug_dir });
        Ok(())
    }

    fn unmount(&mut self) {
        self.entries = None;
    }

    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        let Some(entries) = &self.entries else {
            return Ok(ClickOutcome::Ignored);
        };

        if menu_id == entries.app_log.id() {
            self.opener.open_path(self.controller.log_path())?;
            return Ok(ClickOutcome::Handled);
        }

        if menu_id == entries.debug_dir.id() {
            let dir = self.controller.ensure_debug_output_dir()?;
            self.opener.open_path(&dir)?;
            return Ok(ClickOutcome::Handled);
        }

        Ok(ClickOutcome::Ignored)
    }
}
