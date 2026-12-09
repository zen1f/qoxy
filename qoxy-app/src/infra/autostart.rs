//! 开机自启系统适配器（实现 [`crate::menu::ui::AutoStartController`]）

use std::path::Path;

use anyhow::{Context, Result, anyhow};
use auto_launch::AutoLaunchBuilder;

use crate::menu::ui::AutoStartController;

/// 开机自启适配器实体：封装可选的系统开机自启注册项
pub struct AutoStart {
    inner: Option<auto_launch::AutoLaunch>,
}

impl AutoStart {
    /// 构造指定应用与可执行文件路径的开机自启控制对象；当前环境无法初始化时退化为不可用状态
    pub fn new(app_name: &str, executable_path: &Path) -> Self {
        let inner = executable_path.to_str().and_then(|exe| AutoLaunchBuilder::new().set_app_name(app_name).set_app_path(exe).build().ok());
        Self { inner }
    }

    /// 构造指向当前可执行文件的开机自启控制对象；无法解析路径时退化为不可用状态
    pub fn for_current_exe(app_name: &str) -> Self {
        std::env::current_exe().map_or_else(|_| Self::unavailable(), |exe| Self::new(app_name, &exe))
    }

    /// 构造不支持开机自启环境的占位实例
    pub fn unavailable() -> Self {
        Self { inner: None }
    }
}

impl AutoStartController for AutoStart {
    fn is_enabled(&self) -> bool {
        self.inner.as_ref().is_some_and(|autostart| autostart.is_enabled().unwrap_or(false))
    }

    fn enable(&mut self) -> Result<()> {
        let Some(autostart) = &self.inner else {
            return Err(anyhow!("当前环境不支持开机自启"));
        };
        autostart.enable().context("开启开机自启失败")
    }

    fn disable(&mut self) -> Result<()> {
        let Some(autostart) = &self.inner else {
            return Err(anyhow!("当前环境不支持开机自启"));
        };
        autostart.disable().context("关闭开机自启失败")
    }
}
