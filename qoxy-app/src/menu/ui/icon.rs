//! 状态栏图标状态与原生图标封装

use std::sync::Arc;

use anyhow::{Context, Result};
use tray_icon::menu::Menu;
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use super::{AuthState, AuthStateReader, ProxyState, ProxyStateReader};

const ICON_SIZE: u32 = 44;
const ICON_IDLE_RGBA: &[u8] = include_bytes!("../../../assets/icon_idle.rgba");
const ICON_RUNNING_RGBA: &[u8] = include_bytes!("../../../assets/icon_running.rgba");
const ICON_ERROR_RGBA: &[u8] = include_bytes!("../../../assets/icon_error.rgba");

/// 状态栏图标视觉状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconState {
    Idle,
    Running,
    Error,
}

/// 封装原生状态栏图标同步与整套菜单替换
pub struct StatusIcon {
    icon: TrayIcon,
    state: IconState,

    auth: Arc<dyn AuthStateReader>,
    proxy: Arc<dyn ProxyStateReader>,
}

impl StatusIcon {
    /// 创建原生状态栏图标并挂载初始菜单
    ///
    /// # Errors
    ///
    /// 图标解码或创建系统状态栏图标失败时返回错误。
    pub fn new(auth: Arc<dyn AuthStateReader>, proxy: Arc<dyn ProxyStateReader>, menu: Menu) -> Result<Self> {
        let state = icon_state_for(auth.auth_state(), &proxy.proxy_state());
        let image = load_icon(state)?;
        let builder = TrayIconBuilder::new().with_tooltip("Qoxy").with_menu(Box::new(menu));
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(image);
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(image);
        let icon = builder.build().context("创建系统状态栏图标失败")?;

        Ok(Self { auth, icon, proxy, state })
    }

    /// 拉取最新图标状态并切换；状态未变时跳过
    ///
    /// # Errors
    ///
    /// 图标解码或更新状态栏图标失败时返回错误。
    pub fn sync(&mut self) -> Result<()> {
        let next = icon_state_for(self.auth.auth_state(), &self.proxy.proxy_state());
        if self.state == next {
            return Ok(());
        }

        let image = load_icon(next)?;
        #[cfg(target_os = "macos")]
        let result = self.icon.set_icon_templated(Some(image));
        #[cfg(not(target_os = "macos"))]
        let result = self.icon.set_icon(Some(image));
        result.context("更新状态栏图标失败")?;
        self.state = next;
        Ok(())
    }

    /// 整套替换状态栏下拉菜单
    pub fn set_menu(&self, menu: Menu) {
        self.icon.set_menu(Some(Box::new(menu)));
    }
}

const fn icon_state_for(auth: AuthState, proxy: &ProxyState) -> IconState {
    match (auth, proxy) {
        (AuthState::Expired, _) | (AuthState::Authenticated { .. }, ProxyState::Failed { .. }) => IconState::Error,
        (AuthState::Authenticated { .. }, ProxyState::Running { .. }) => IconState::Running,
        _ => IconState::Idle,
    }
}

fn load_icon(state: IconState) -> Result<Icon> {
    let bytes = match state {
        IconState::Idle => ICON_IDLE_RGBA,
        IconState::Running => ICON_RUNNING_RGBA,
        IconState::Error => ICON_ERROR_RGBA,
    };

    Icon::from_rgba(bytes.to_vec(), ICON_SIZE, ICON_SIZE).context("加载状态栏图标像素数据失败")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::ui::AccountRegion;

    #[test]
    fn test_icon_state_mapping() {
        assert_eq!(icon_state_for(AuthState::Unauthenticated, &ProxyState::Stopped), IconState::Idle);
        assert_eq!(icon_state_for(AuthState::Expired, &ProxyState::Stopped), IconState::Error);
        let intl_auth = AuthState::Authenticated {
            region: AccountRegion::International,
        };
        let running = ProxyState::Running {
            addr: "127.0.0.1:8080".to_owned(),
        };
        assert_eq!(icon_state_for(intl_auth, &running), IconState::Running);

        let cn_auth = AuthState::Authenticated { region: AccountRegion::China };
        let failed = ProxyState::Failed {
            reason: "address in use".to_owned(),
        };
        assert_eq!(icon_state_for(cn_auth, &failed), IconState::Error);
    }
}
