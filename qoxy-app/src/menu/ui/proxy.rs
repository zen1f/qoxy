//! 代理域菜单模块：`ProxyController` 端口、`ProxyStatusMenu` 与 `ProxyCopyMenu`

use std::sync::Arc;

use anyhow::{Context, Result};
use tray_icon::menu::{MenuId, MenuItem};

use super::{AuthStateReader, ClickOutcome, Clipboard, MenuEntry, ProxyState, ProxyStateReader, SectionMenu};

/// 代理域入站 UI 控制器端口
pub trait ProxyController: ProxyStateReader {
    fn openai_base_url(&self) -> String;
    fn api_key(&self) -> String;
    fn start(&self);
    fn stop(&self);
    fn restart(&self);
}

enum ProxyActionItems {
    StopOrRestart { stop: MenuItem, restart: MenuItem },
    Start(MenuItem),
    Retry(MenuItem),
}

struct StatusEntries {
    status: MenuItem,
    actions: ProxyActionItems,
}

struct CopyEntries {
    copy_key: MenuItem,
    copy_url: MenuItem,
}

/// 代理状态菜单对象：负责顶部代理状态行与启停/重启/重试条目
pub(super) struct ProxyStatusMenu {
    auth: Arc<dyn AuthStateReader>,
    controller: Arc<dyn ProxyController>,

    entries: Option<StatusEntries>,
}

/// 代理连接复制菜单对象：负责「复制 API URL」与「复制 API Key」条目
pub(super) struct ProxyCopyMenu {
    auth: Arc<dyn AuthStateReader>,
    copy: Option<CopyEntries>,
    clipboard: Arc<dyn Clipboard>,
    controller: Arc<dyn ProxyController>,
    mounted_visible: bool,
}

impl ProxyStatusMenu {
    pub(super) fn new(auth: Arc<dyn AuthStateReader>, controller: Arc<dyn ProxyController>) -> Self {
        Self {
            auth,
            controller,
            entries: None,
        }
    }
}

impl MenuEntry for ProxyStatusMenu {
    fn needs_rebuild(&self) -> bool {
        if !self.auth.auth_state().is_logged_in() {
            return self.entries.is_some();
        }

        let Some(entries) = &self.entries else {
            return true;
        };

        !matches!(
            (&entries.actions, self.controller.proxy_state()),
            (ProxyActionItems::StopOrRestart { .. }, ProxyState::Running { .. })
                | (ProxyActionItems::Start(_), ProxyState::Stopped)
                | (ProxyActionItems::Retry(_), ProxyState::Failed { .. })
        )
    }

    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        if !self.auth.auth_state().is_logged_in() {
            return Ok(());
        }

        let state = self.controller.proxy_state();
        let status = MenuItem::new(state.status_label(), false, None);
        section.append(&status).context("添加代理状态菜单项失败")?;

        let actions = match state {
            ProxyState::Running { .. } => {
                let restart = MenuItem::new("重启代理", true, None);
                let stop = MenuItem::new("停止代理", true, None);
                section.append(&restart).context("添加重启代理菜单项失败")?;
                section.append(&stop).context("添加停止代理菜单项失败")?;
                ProxyActionItems::StopOrRestart { stop, restart }
            }
            ProxyState::Stopped => {
                let start = MenuItem::new("启动代理", true, None);
                section.append(&start).context("添加启动代理菜单项失败")?;
                ProxyActionItems::Start(start)
            }
            ProxyState::Failed { .. } => {
                let retry = MenuItem::new("重试启动", true, None);
                section.append(&retry).context("添加重试启动菜单项失败")?;
                ProxyActionItems::Retry(retry)
            }
        };

        self.entries = Some(StatusEntries { status, actions });
        Ok(())
    }

    fn unmount(&mut self) {
        self.entries = None;
    }

    fn sync(&mut self) {
        let Some(entries) = &self.entries else {
            return;
        };

        let state = self.controller.proxy_state();
        entries.status.set_text(state.status_label());
    }

    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        let Some(entries) = &self.entries else {
            return Ok(ClickOutcome::Ignored);
        };

        match &entries.actions {
            ProxyActionItems::StopOrRestart { restart, .. } if menu_id == restart.id() => {
                self.controller.restart();
                Ok(ClickOutcome::Handled)
            }
            ProxyActionItems::StopOrRestart { stop, .. } if menu_id == stop.id() => {
                self.controller.stop();
                Ok(ClickOutcome::Handled)
            }
            ProxyActionItems::Start(start) if menu_id == start.id() => {
                self.controller.start();
                Ok(ClickOutcome::Handled)
            }
            ProxyActionItems::Retry(retry) if menu_id == retry.id() => {
                self.controller.restart();
                Ok(ClickOutcome::Handled)
            }
            _ => Ok(ClickOutcome::Ignored),
        }
    }
}

impl ProxyCopyMenu {
    pub(super) fn new(auth: Arc<dyn AuthStateReader>, controller: Arc<dyn ProxyController>, clipboard: Arc<dyn Clipboard>) -> Self {
        Self {
            auth,
            clipboard,
            controller,
            copy: None,
            mounted_visible: false,
        }
    }
}

impl MenuEntry for ProxyCopyMenu {
    fn needs_rebuild(&self) -> bool {
        self.mounted_visible != self.auth.auth_state().is_logged_in()
    }

    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        let visible = self.auth.auth_state().is_logged_in();
        self.mounted_visible = visible;
        if !visible {
            return Ok(());
        }

        let copy_url = MenuItem::new("复制 API URL", true, None);
        let copy_key = MenuItem::new("复制 API Key", true, None);
        section.append(&copy_url).context("添加复制 URL 菜单项失败")?;
        section.append(&copy_key).context("添加复制 API Key 菜单项失败")?;

        self.copy = Some(CopyEntries { copy_key, copy_url });
        Ok(())
    }

    fn unmount(&mut self) {
        self.copy = None;
        self.mounted_visible = false;
    }

    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        let Some(copy) = &self.copy else {
            return Ok(ClickOutcome::Ignored);
        };

        if menu_id == copy.copy_url.id() {
            let url = self.controller.openai_base_url();
            self.clipboard.copy(&url)?;
            return Ok(ClickOutcome::Handled);
        }

        if menu_id == copy.copy_key.id() {
            let key = self.controller.api_key();
            self.clipboard.copy(&key)?;
            return Ok(ClickOutcome::Handled);
        }

        Ok(ClickOutcome::Ignored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_proxy_state_status_label() {
        assert_eq!(ProxyState::Stopped.status_label(), "代理已停止");
        assert_eq!(
            ProxyState::Running {
                addr: "127.0.0.1:8080".to_owned()
            }
            .status_label(),
            "运行中 · 127.0.0.1:8080"
        );
        assert_eq!(
            ProxyState::Failed {
                reason: "端口已被占用".to_owned()
            }
            .status_label(),
            "启动失败：端口已被占用"
        );
    }
}
