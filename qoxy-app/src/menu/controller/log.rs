//! 日志域托盘控制器（[`LogController`]）：提供应用日志路径与 Debug 落盘目录读取

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};

use crate::menu::ui::LogController as UiLogController;
use crate::settings::AppSettings;

/// 日志域控制器实体：持有日志文件路径与共享配置
pub struct LogController {
    log_path: PathBuf,
    settings: Arc<RwLock<AppSettings>>,
}

impl LogController {
    pub fn new(log_path: PathBuf, settings: Arc<RwLock<AppSettings>>) -> Self {
        Self { log_path, settings }
    }
}

impl UiLogController for LogController {
    fn log_path(&self) -> &Path {
        &self.log_path
    }

    fn ensure_debug_output_dir(&self) -> Result<PathBuf> {
        let dir = self.settings.read().map_or_else(|_| AppSettings::default().resolved_debug_output_dir(), |g| g.resolved_debug_output_dir());
        std::fs::create_dir_all(&dir).with_context(|| format!("创建 Debug Traces 目录失败: {}", dir.display()))?;
        Ok(dir)
    }
}
