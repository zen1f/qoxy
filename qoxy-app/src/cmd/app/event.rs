//! 常驻应用事件定义与状态观察者桥接（[`AppEvent`]、[`AppEventObserver`]）

use std::sync::Arc;

use qoxy_app::menu::controller::StateObserver;
use qoxy_app::menu::ui::{AuthState, InFlightRequestView, ModelListState, ProxyState, UpdateState, UsageState};
use qoxy_app::settings::AppSettings;
use qoxy_app::settings_window::service::SettingsSavedObserver;
use tray_icon::menu::{MenuEvent, MenuId};
use winit::event_loop::{EventLoop, EventLoopProxy};

/// 值对象 AppEvent：常驻主循环内传递的跨域状态与交互事件
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub(super) enum AppEvent {
    MenuClicked(MenuId),
    AuthStateChanged(AuthState),
    ProxyStateChanged,
    UsageStateChanged,
    ModelsStateChanged,
    ActivityChanged,
    UpdateStateChanged,
    SettingsSaved(AppSettings),
}

/// 适配器 AppEventObserver：将菜单点击与各控制器状态变更转发至主事件循环
pub(super) struct AppEventObserver {
    waker: EventLoopProxy<AppEvent>,
}

impl AppEventObserver {
    pub(super) fn attach(event_loop: &EventLoop<AppEvent>) -> Arc<Self> {
        let waker = event_loop.create_proxy();
        let menu_waker = waker.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            let _ = menu_waker.send_event(AppEvent::MenuClicked(event.id));
        })));

        Arc::new(Self { waker })
    }
}

impl SettingsSavedObserver for AppEventObserver {
    fn on_settings_saved(&self, settings: AppSettings) {
        let _ = self.waker.send_event(AppEvent::SettingsSaved(settings));
    }
}

impl StateObserver<AuthState> for AppEventObserver {
    fn on_state_changed(&self, state: &AuthState) {
        let _ = self.waker.send_event(AppEvent::AuthStateChanged(*state));
    }
}

impl StateObserver<ProxyState> for AppEventObserver {
    fn on_state_changed(&self, _state: &ProxyState) {
        let _ = self.waker.send_event(AppEvent::ProxyStateChanged);
    }
}

impl StateObserver<UsageState> for AppEventObserver {
    fn on_state_changed(&self, _state: &UsageState) {
        let _ = self.waker.send_event(AppEvent::UsageStateChanged);
    }
}

impl StateObserver<ModelListState> for AppEventObserver {
    fn on_state_changed(&self, _state: &ModelListState) {
        let _ = self.waker.send_event(AppEvent::ModelsStateChanged);
    }
}

impl StateObserver<Vec<InFlightRequestView>> for AppEventObserver {
    fn on_state_changed(&self, _state: &Vec<InFlightRequestView>) {
        let _ = self.waker.send_event(AppEvent::ActivityChanged);
    }
}

impl StateObserver<UpdateState> for AppEventObserver {
    fn on_state_changed(&self, _state: &UpdateState) {
        let _ = self.waker.send_event(AppEvent::UpdateStateChanged);
    }
}
