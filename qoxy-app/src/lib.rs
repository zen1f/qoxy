//! `qoxy-app`：跨平台原生状态栏与配置窗口应用
//!
//! 模块边界：
//! - `menu/`：托盘菜单域（`ui/` + `controller/`）
//! - `settings_window/`：配置窗口域（`ui/` + `api/` + `service/` + `launcher`）
//! - `infra/`：基础设施出站适配器（实现 `lib`、`menu`、`settings_window` 定义的端口）
//! - `settings`：纯值对象

#![allow(clippy::module_name_repetitions)]
#![allow(unused_crate_dependencies)]

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub mod infra;
mod logging;
pub mod menu;
pub mod settings;
pub mod settings_window;

use crate::settings::AppSettings;

const LOCK_DIR_NAME: &str = ".qoxy";
const LOCK_FILE_NAME: &str = "app.lock";

/// 文件与目录打开出站端口
pub trait FileOpener: Send + Sync {
    /// 打开指定路径
    ///
    /// # Errors
    ///
    /// 系统打开文件或目录失败时返回错误。
    fn open_path(&self, path: &Path) -> Result<()>;
}

/// 系统通知出站端口
pub trait Notifier: Send + Sync {
    fn notify(&self, title: &str, body: &str);
}

/// 配置文件读写出站端口
pub trait SettingsStore: Send + Sync {
    /// 读取配置；文件不存在或 `api_key` 为空时初始化并落盘
    ///
    /// # Errors
    ///
    /// 配置文件读取、解析或初始化落盘失败时返回错误。
    fn load_or_init(&self) -> Result<AppSettings>;

    /// 校验并原子覆盖写入配置
    ///
    /// # Errors
    ///
    /// 配置非法或写入失败时返回错误。
    fn save(&self, settings: &AppSettings) -> Result<()>;

    /// 返回配置文件路径
    fn path(&self) -> &Path;
}

/// 配置窗口启动出站端口
pub trait SettingsWindowLauncher: Send + Sync {
    /// 启动或唤起配置窗口子进程
    ///
    /// # Errors
    ///
    /// 启动配置窗口子进程或本地通信服务失败时返回错误。
    fn open_settings(&self, logged_in: bool) -> Result<()>;
}

/// 通过独占锁文件保证同一时刻仅运行一个常驻应用进程
pub struct InstanceLock {
    _lock_file: File,
}

impl InstanceLock {
    /// 使用默认锁路径（`~/.qoxy/app.lock`）尝试获取独占锁；若已有实例运行返回 `Ok(None)`
    ///
    /// # Errors
    ///
    /// 创建锁目录或打开锁文件失败时返回错误。
    pub fn acquire_default() -> Result<Option<Self>> {
        Self::acquire(&default_lock_path())
    }

    /// 尝试获取独占锁；若已有实例运行返回 `Ok(None)`
    ///
    /// # Errors
    ///
    /// 创建锁目录或打开锁文件失败时返回错误。
    pub fn acquire(path: &Path) -> Result<Option<Self>> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("创建锁目录失败: {}", parent.display()))?;
        }

        let file =
            OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path).with_context(|| format!("打开锁文件失败: {}", path.display()))?;

        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _lock_file: file })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(err)) => Err(err).with_context(|| format!("加锁失败: {}", path.display())),
        }
    }
}

fn default_lock_path() -> PathBuf {
    dirs::home_dir().unwrap_or_else(std::env::temp_dir).join(LOCK_DIR_NAME).join(LOCK_FILE_NAME)
}
