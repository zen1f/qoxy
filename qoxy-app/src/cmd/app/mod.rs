//! 常驻桌面应用实体（[`App`]）：负责初始化、跨域状态联动与主事件循环驱动

mod event;

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use event::{AppEvent, AppEventObserver};
use qoxy_app::infra::{
    AutoStart, ConfigFile, GitHubReleaseChecker, HttpProxyServer, QoderBackend, SystemClipboard, SystemNotifier, SystemOpener, default_log_path,
    init_file_logging,
};
use qoxy_app::menu::controller::{
    AuthController, InFlightRequestController, LogController, ModelController, ProxyController, ProxyServer, StateObserver, UpdateController, UsageController,
};
use qoxy_app::menu::ui::{
    AuthController as UiAuthController, AuthState, AuthStateReader, ClickOutcome, InFlightRequestReader, InFlightRequestView, ModelListState,
    ProxyController as UiProxyController, ProxyState, StatusMenu, UpdateController as UiUpdateController, UpdateState, UsageState,
};
use qoxy_app::settings::AppSettings;
use qoxy_app::settings_window::Launcher as SettingsWindowLauncher;
use qoxy_app::settings_window::api::{ModelCatalogService as ApiModelCatalogService, SettingsService as ApiSettingsService};
use qoxy_app::settings_window::service::{ConfigService, ModelCatalog};
use qoxy_app::{FileOpener, InstanceLock, SettingsStore};
use qoxy_core::{AccountAuth, AccountUsage, InFlightRequestTracker, ModelRegistry, UpstreamModelProvider};
use tokio::runtime::Runtime;
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::WindowId;

const APP_NAME: &str = "Qoxy";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const MODEL_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const USAGE_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const UPDATE_INITIAL_DELAY: Duration = Duration::from_secs(20);
const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopAction {
    Continue,
    Exit,
}

/// 实体 App：持有常驻应用控制器、状态栏菜单、运行时与单实例锁，驱动主事件循环与跨域联动
pub struct App {
    auth: Arc<AuthController>,
    proxy: Arc<ProxyController>,
    usage: Arc<UsageController>,
    models: Arc<ModelController>,
    update: Arc<UpdateController>,
    settings: Arc<RwLock<AppSettings>>,
    in_flight: Arc<InFlightRequestController>,

    menu: StatusMenu,
    logged_in: bool,

    _runtime: Runtime,
    _instance_lock: InstanceLock,
}

impl App {
    /// 启动常驻桌面应用；若已有实例运行则直接返回 `Ok(())`
    ///
    /// # Errors
    ///
    /// 锁获取、配置加载、核心服务初始化或状态栏菜单构建失败时返回错误。
    pub fn run() -> Result<()> {
        let log_path = default_log_path();
        let _ = init_file_logging(&log_path);

        let Some(instance_lock) = InstanceLock::acquire_default()? else {
            tracing::info!("检测到已有 Qoxy 实例在运行，退出当前进程");
            return Ok(());
        };

        let event_loop = build_event_loop()?;
        let observer = AppEventObserver::attach(&event_loop);
        let mut app = Self::init(log_path, instance_lock, observer)?;

        event_loop.run_app(&mut app).context("运行桌面事件循环失败")
    }

    fn init(log_path: PathBuf, instance_lock: InstanceLock, observer: Arc<AppEventObserver>) -> Result<Self> {
        let settings_store: Arc<dyn SettingsStore> = Arc::new(ConfigFile::open_default()?);
        let initial_settings = settings_store.load_or_init()?;
        let shared_settings = Arc::new(RwLock::new(initial_settings.clone()));

        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().context("初始化 Tokio 运行时失败")?;
        let rt_handle = runtime.handle().clone();

        let (machine_id_path, credentials_path) = initial_settings.profile_paths();
        let backend = Arc::new(runtime.block_on(QoderBackend::open(&machine_id_path, &credentials_path))?);
        let core_auth = Arc::new(runtime.block_on(AccountAuth::new(backend.auth_provider())));
        let core_usage = Arc::new(AccountUsage::new(backend.usage_provider(), Arc::clone(&core_auth)));
        let in_flight_tracker = InFlightRequestTracker::new();
        let upstream_models = Arc::new(UpstreamModelProvider::new(backend.model_provider(), Arc::clone(&core_auth)));
        let core_models = Arc::new(ModelRegistry::new(vec![Arc::clone(&upstream_models) as _]));

        let auth_service: Arc<dyn qoxy_core::AuthService> = Arc::clone(&core_auth) as _;
        let usage_service: Arc<dyn qoxy_core::UsageService> = Arc::clone(&core_usage) as _;
        let model_service: Arc<dyn qoxy_core::ModelService> = core_models;

        let notifier = SystemNotifier::new();
        let auth = Arc::new(AuthController::new(rt_handle.clone(), auth_service, Arc::new(SystemOpener), Arc::new(notifier.clone())));
        auth.register_observer(Arc::clone(&observer) as Arc<dyn StateObserver<AuthState>>);

        let in_flight = Arc::new(InFlightRequestController::new(rt_handle.clone(), in_flight_tracker.as_ref()));
        in_flight.register_observer(Arc::clone(&observer) as Arc<dyn StateObserver<Vec<InFlightRequestView>>>);

        let http_proxy = Arc::new(HttpProxyServer::new(core_auth, core_usage, in_flight_tracker, backend, upstream_models, Arc::clone(&model_service)));
        let model_rx = http_proxy.subscribe_models();
        let proxy_server: Arc<dyn ProxyServer> = http_proxy;
        let proxy = Arc::new(ProxyController::new(rt_handle.clone(), proxy_server, Arc::clone(&shared_settings), Arc::new(notifier.clone())));
        proxy.register_observer(Arc::clone(&observer) as Arc<dyn StateObserver<ProxyState>>);

        let usage = Arc::new(UsageController::new(rt_handle.clone(), usage_service));
        usage.register_observer(Arc::clone(&observer) as Arc<dyn StateObserver<UsageState>>);

        let models = Arc::new(ModelController::new(rt_handle.clone(), model_rx));
        models.register_observer(Arc::clone(&observer) as Arc<dyn StateObserver<ModelListState>>);

        let checker = Arc::new(GitHubReleaseChecker::official(APP_VERSION));
        let update = Arc::new(UpdateController::new(rt_handle.clone(), checker, Arc::new(SystemOpener), Arc::new(notifier.clone())));
        update.register_observer(Arc::clone(&observer) as Arc<dyn StateObserver<UpdateState>>);

        let log = LogController::new(log_path, Arc::clone(&shared_settings));

        let opener: Arc<dyn FileOpener> = Arc::new(SystemOpener);
        let model_catalog: Arc<dyn ApiModelCatalogService> = Arc::new(ModelCatalog::new(rt_handle, model_service));
        let settings_service: Arc<dyn ApiSettingsService> = Arc::new(ConfigService::new(settings_store, opener).with_saved_observer(observer));
        let launcher = SettingsWindowLauncher::new(settings_service, model_catalog, Vec::new());

        let auth_port: Arc<dyn UiAuthController> = Arc::clone(&auth) as Arc<dyn UiAuthController>;
        let proxy_port: Arc<dyn UiProxyController> = Arc::clone(&proxy) as Arc<dyn UiProxyController>;
        let in_flight_port: Arc<dyn InFlightRequestReader> = Arc::clone(&in_flight) as Arc<dyn InFlightRequestReader>;
        let update_port: Arc<dyn UiUpdateController> = Arc::clone(&update) as Arc<dyn UiUpdateController>;
        let menu = StatusMenu::new(
            Box::new(log),
            auth_port,
            proxy_port,
            Box::new(Arc::clone(&usage)),
            Box::new(Arc::clone(&models)),
            in_flight_port,
            Box::new(SystemOpener),
            Box::new(notifier),
            Box::new(AutoStart::for_current_exe(APP_NAME)),
            Arc::new(SystemClipboard),
            Box::new(launcher),
            update_port,
        )?;

        let app = Self {
            auth,
            menu,
            proxy,
            usage,
            models,
            update,
            in_flight,
            settings: shared_settings,
            logged_in: false,
            _runtime: runtime,
            _instance_lock: instance_lock,
        };
        Ok(app)
    }

    fn on_init(&mut self) {
        self.apply_auth_state(self.auth.auth_state());
        if self.auto_check_update_enabled() {
            self.update.start_periodic_check(UPDATE_INITIAL_DELAY, UPDATE_CHECK_INTERVAL);
        }
        self.menu.refresh();
    }

    fn auto_check_update_enabled(&self) -> bool {
        self.settings.read().map(|guard| guard.auto_check_update).unwrap_or(true)
    }

    fn on_event(&mut self, event: AppEvent) -> LoopAction {
        match event {
            AppEvent::MenuClicked(menu_id) => {
                if self.menu.on_click(&menu_id) == ClickOutcome::Quit {
                    self.shutdown_services();
                    return LoopAction::Exit;
                }
            }
            AppEvent::AuthStateChanged(state) => {
                self.apply_auth_state(state);
                self.menu.refresh();
            }
            AppEvent::ProxyStateChanged
            | AppEvent::UsageStateChanged
            | AppEvent::ModelsStateChanged
            | AppEvent::ActivityChanged
            | AppEvent::UpdateStateChanged => {
                self.menu.refresh();
            }
            AppEvent::SettingsSaved(next_settings) => {
                let prev_auto_check = self.auto_check_update_enabled();
                let next_auto_check = next_settings.auto_check_update;
                if let Ok(mut guard) = self.settings.write() {
                    *guard = next_settings;
                }
                if prev_auto_check != next_auto_check {
                    if next_auto_check {
                        self.update.start_periodic_check(UPDATE_INITIAL_DELAY, UPDATE_CHECK_INTERVAL);
                    } else {
                        self.update.stop_periodic_check();
                    }
                }
                if self.logged_in {
                    self.proxy.restart_if_active();
                }
                self.menu.refresh();
            }
        }

        LoopAction::Continue
    }

    fn apply_auth_state(&mut self, state: AuthState) {
        let next_logged_in = state.is_logged_in();
        if !self.logged_in && next_logged_in {
            self.proxy.start();
            self.usage.start_periodic_refresh(USAGE_REFRESH_INTERVAL);
            self.models.start_periodic_refresh(MODEL_REFRESH_INTERVAL);
        } else if self.logged_in && !next_logged_in {
            self.proxy.stop();
            self.usage.reset();
            self.models.reset();
        }
        self.logged_in = next_logged_in;
    }

    fn shutdown_services(&mut self) {
        self.auth.shutdown();
        self.proxy.stop();
        self.usage.shutdown();
        self.models.shutdown();
        self.in_flight.shutdown();
        self.update.shutdown();
    }
}

impl ApplicationHandler<AppEvent> for App {
    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: StartCause) {
        if cause == StartCause::Init {
            self.on_init();
        }
    }

    fn resumed(&mut self, _event_loop: &ActiveEventLoop) {}

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        if self.on_event(event) == LoopAction::Exit {
            event_loop.exit();
        }
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, _event: WindowEvent) {}
}

fn build_event_loop() -> Result<EventLoop<AppEvent>> {
    let mut builder = EventLoop::<AppEvent>::with_user_event();

    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder.with_activation_policy(ActivationPolicy::Accessory);
    }

    let event_loop = builder.build().context("初始化事件循环失败")?;
    event_loop.set_control_flow(ControlFlow::Wait);
    Ok(event_loop)
}
