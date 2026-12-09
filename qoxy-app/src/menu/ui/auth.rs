//! 认证域菜单模块：`AuthController` 端口、`LoginMenu` 与 `LogoutMenu` 菜单对象

use std::sync::Arc;

use anyhow::{Context, Result};
use tray_icon::menu::{MenuId, MenuItem, Submenu};

use super::{AccountRegion, AuthState, AuthStateReader, ClickOutcome, MenuEntry, SectionMenu};

/// 认证域入站 UI 控制器端口（登录/取消/登出操作）
pub trait AuthController: AuthStateReader {
    fn begin_login(&self, region: AccountRegion) -> Result<()>;
    fn cancel_login(&self) -> Result<()>;
    fn logout(&self) -> Result<()>;
}

enum LoginEntries {
    Login { cn: MenuItem, intl: MenuItem },
    Cancel(MenuItem),
}

/// 未登录态认证菜单对象：负责状态行、登录子菜单与取消登录条目
pub(super) struct LoginMenu {
    entries: Option<LoginEntries>,
    controller: Arc<dyn AuthController>,
    mounted_state: Option<AuthState>,
}

/// 已登录态认证菜单对象：负责「退出登录」条目
pub(super) struct LogoutMenu {
    logout: Option<MenuItem>,
    controller: Arc<dyn AuthController>,
    mounted_visible: bool,
}

impl LoginMenu {
    pub(super) fn new(controller: Arc<dyn AuthController>) -> Self {
        Self {
            controller,
            entries: None,
            mounted_state: None,
        }
    }
}

impl MenuEntry for LoginMenu {
    fn needs_rebuild(&self) -> bool {
        self.mounted_state != Some(self.controller.auth_state())
    }

    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        let state = self.controller.auth_state();
        self.mounted_state = Some(state);

        if state.is_logged_in() {
            return Ok(());
        }

        let status_label = match state {
            AuthState::Expired => "登录已过期",
            AuthState::Unauthenticated | AuthState::LoggingIn | AuthState::Authenticated { .. } => "未登录",
        };
        let status_entry = MenuItem::new(status_label, false, None);
        section.append(&status_entry).context("添加认证状态菜单项失败")?;

        if matches!(state, AuthState::LoggingIn) {
            let waiting = MenuItem::new("等待浏览器授权...", false, None);
            let cancel = MenuItem::new("取消登录", true, None);
            section.append(&waiting).context("添加等待授权菜单项失败")?;
            section.append(&cancel).context("添加取消登录菜单项失败")?;
            self.entries = Some(LoginEntries::Cancel(cancel));
            return Ok(());
        }

        let intl = MenuItem::new("国际版", true, None);
        let cn = MenuItem::new("中国版", true, None);
        let login_submenu = Submenu::with_items("登录", true, &[&intl, &cn]).context("创建登录子菜单失败")?;
        section.append(&login_submenu).context("添加登录子菜单失败")?;
        self.entries = Some(LoginEntries::Login { cn, intl });
        Ok(())
    }

    fn unmount(&mut self) {
        self.entries = None;
        self.mounted_state = None;
    }

    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        let Some(entries) = &self.entries else {
            return Ok(ClickOutcome::Ignored);
        };

        match entries {
            LoginEntries::Login { intl, .. } if menu_id == intl.id() => {
                self.controller.begin_login(AccountRegion::International)?;
                Ok(ClickOutcome::Handled)
            }
            LoginEntries::Login { cn, .. } if menu_id == cn.id() => {
                self.controller.begin_login(AccountRegion::China)?;
                Ok(ClickOutcome::Handled)
            }
            LoginEntries::Cancel(cancel) if menu_id == cancel.id() => {
                self.controller.cancel_login()?;
                Ok(ClickOutcome::Handled)
            }
            _ => Ok(ClickOutcome::Ignored),
        }
    }
}

impl LogoutMenu {
    pub(super) fn new(controller: Arc<dyn AuthController>) -> Self {
        Self {
            controller,
            logout: None,
            mounted_visible: false,
        }
    }
}

impl MenuEntry for LogoutMenu {
    fn needs_rebuild(&self) -> bool {
        self.mounted_visible != self.controller.auth_state().is_logged_in()
    }

    fn mount(&mut self, section: &mut SectionMenu<'_>) -> Result<()> {
        let visible = self.controller.auth_state().is_logged_in();
        self.mounted_visible = visible;
        if !visible {
            return Ok(());
        }

        let logout = MenuItem::new("退出登录", true, None);
        section.append(&logout).context("添加退出登录菜单项失败")?;
        self.logout = Some(logout);
        Ok(())
    }

    fn unmount(&mut self) {
        self.logout = None;
        self.mounted_visible = false;
    }

    fn on_click(&mut self, menu_id: &MenuId) -> Result<ClickOutcome> {
        let Some(logout) = &self.logout else {
            return Ok(ClickOutcome::Ignored);
        };

        if menu_id != logout.id() {
            return Ok(ClickOutcome::Ignored);
        }

        self.controller.logout()?;
        Ok(ClickOutcome::Handled)
    }
}
