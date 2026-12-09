//! 代理域托盘控制器（[`ProxyController`]）：管理 HTTP 代理启停、5 秒优雅排空与失败重试

use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use tokio::runtime::Handle;
use tokio_util::sync::{CancellationToken, DropGuard};
use tokio_util::task::AbortOnDropHandle;

use super::{StateObserver, StateTracker};
use crate::Notifier;
use crate::menu::ui::{ProxyController as UiProxyController, ProxyState, ProxyStateReader};
use crate::settings::AppSettings;

const SERVER_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// HTTP 代理服务运行出站端口
#[async_trait]
pub trait ProxyServer: Send + Sync {
    /// 按给定配置启动 HTTP 代理服务，阻塞至收到 `shutdown` 信号并完成连接排空
    ///
    /// # Errors
    ///
    /// 配置非法、初始化路由失败或监听运行异常时返回错误。
    async fn serve(&self, settings: &AppSettings, shutdown: CancellationToken) -> Result<()>;
}

struct ActiveProxy {
    _cancel: DropGuard,

    task: AbortOnDropHandle<()>,
}

/// 代理域控制器实体：持有代理运行端口与共享配置，提供启动、停止、重启与状态变更广播能力
///
/// 并发约束：控制方法（`start` / `stop` / `restart` / `restart_if_active`）须由调用方串行调用
/// （当前由主事件循环单线程驱动），不保证跨线程并发调用的原子性。
pub struct ProxyController {
    rt: Handle,
    server: Arc<dyn ProxyServer>,
    notifier: Arc<dyn Notifier>,
    settings: Arc<RwLock<AppSettings>>,

    state: Arc<StateTracker<ProxyState>>,
    active: Mutex<Option<ActiveProxy>>,
}

impl ProxyController {
    pub fn new(rt: Handle, server: Arc<dyn ProxyServer>, settings: Arc<RwLock<AppSettings>>, notifier: Arc<dyn Notifier>) -> Self {
        Self {
            rt,
            server,
            notifier,
            settings,
            state: Arc::new(StateTracker::new(ProxyState::Stopped)),
            active: Mutex::new(None),
        }
    }

    /// 注册代理运行状态变更观察者
    pub fn register_observer(&self, observer: Arc<dyn StateObserver<ProxyState>>) {
        self.state.register_observer(observer);
    }

    /// 仅在当前处于运行或失败态时按最新配置重启；手动停止态保持停止
    pub fn restart_if_active(&self) {
        if matches!(self.proxy_state(), ProxyState::Stopped) {
            return;
        }

        self.restart();
    }

    fn read_settings(&self) -> AppSettings {
        self.settings.read().map_or_else(|e| e.into_inner().clone(), |g| g.clone())
    }
}

impl ProxyStateReader for ProxyController {
    fn proxy_state(&self) -> ProxyState {
        self.state.current()
    }
}

impl UiProxyController for ProxyController {
    fn openai_base_url(&self) -> String {
        self.read_settings().openai_base_url()
    }

    fn api_key(&self) -> String {
        self.read_settings().api_key
    }

    /// 按当前配置启动代理服务（已在运行且任务未退出时幂等返回）
    fn start(&self) {
        // 控制方法由调用方串行调用（当前由主事件循环单线程驱动）；锁不延续到 spawn，不支持多线程并发 start/stop。
        let already_running = self.active.lock().ok().is_some_and(|slot| slot.as_ref().is_some_and(|active| !active.task.is_finished()));

        if already_running {
            return;
        }

        let current_settings = self.read_settings();
        let cancel = CancellationToken::new();
        let cancel_guard = cancel.clone().drop_guard();
        let running_state = ProxyState::Running {
            addr: current_settings.addr.clone(),
        };
        self.state.set(running_state);

        let server = Arc::clone(&self.server);
        let state = Arc::clone(&self.state);
        let notifier = Arc::clone(&self.notifier);
        let task = AbortOnDropHandle::new(self.rt.spawn(async move {
            let outcome = server.serve(&current_settings, cancel.clone()).await;
            if cancel.is_cancelled() {
                return;
            }

            let next_state = match outcome {
                Ok(()) => ProxyState::Stopped,
                Err(err) => {
                    let reason = err.to_string();
                    tracing::warn!(%err, "代理服务异常退出");
                    notifier.notify("Qoxy", &format!("代理启动失败：{reason}"));
                    ProxyState::Failed { reason }
                }
            };

            state.update(|_| (!cancel.is_cancelled()).then_some(next_state));
        }));

        if let Ok(mut slot) = self.active.lock() {
            *slot = Some(ActiveProxy { task, _cancel: cancel_guard });
        }
    }

    /// 发送优雅退出信号并最多等待 5 秒排空连接，随后置为 [`ProxyState::Stopped`]
    fn stop(&self) {
        let active = self.active.lock().ok().and_then(|mut slot| slot.take());
        if let Some(ActiveProxy { _cancel, task }) = active {
            drop(_cancel);

            if self.rt.block_on(async move { tokio::time::timeout(SERVER_DRAIN_TIMEOUT, task).await }).is_err() {
                tracing::warn!("代理服务排空超时（5s），强制终止任务");
            }
        }

        self.state.set(ProxyState::Stopped);
    }

    /// 停止旧代理并按最新配置重新启动
    fn restart(&self) {
        self.stop();
        self.start();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use anyhow::anyhow;

    use super::*;

    struct FakeNotifier {
        messages: Mutex<Vec<String>>,
    }

    struct FakeServer {
        starts: AtomicUsize,
        fail_first: AtomicBool,
        shutdowns: Arc<AtomicUsize>,
        last_shutdown: Mutex<Option<CancellationToken>>,
    }

    struct FakeProxyObserver {
        states: Mutex<Vec<ProxyState>>,
    }

    impl FakeNotifier {
        fn new() -> Self {
            Self {
                messages: Mutex::new(Vec::new()),
            }
        }

        fn messages(&self) -> Vec<String> {
            self.messages.lock().unwrap().clone()
        }
    }

    impl FakeServer {
        fn new(fail_first: bool, shutdowns: Arc<AtomicUsize>) -> Self {
            Self {
                shutdowns,
                starts: AtomicUsize::new(0),
                fail_first: AtomicBool::new(fail_first),
                last_shutdown: Mutex::new(None),
            }
        }

        fn last_shutdown(&self) -> Option<CancellationToken> {
            self.last_shutdown.lock().unwrap().clone()
        }
    }

    impl Notifier for FakeNotifier {
        fn notify(&self, _title: &str, body: &str) {
            self.messages.lock().unwrap().push(body.to_owned());
        }
    }

    impl StateObserver<ProxyState> for FakeProxyObserver {
        fn on_state_changed(&self, state: &ProxyState) {
            self.states.lock().unwrap().push(state.clone());
        }
    }

    #[async_trait]
    impl ProxyServer for FakeServer {
        async fn serve(&self, _settings: &AppSettings, shutdown: CancellationToken) -> Result<()> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            *self.last_shutdown.lock().unwrap() = Some(shutdown.clone());

            if self.fail_first.swap(false, Ordering::SeqCst) {
                return Err(anyhow!("address already in use"));
            }

            shutdown.cancelled().await;
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn wait_for(mut cond: impl FnMut() -> bool) {
        for _ in 0..100 {
            if cond() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(cond(), "condition not satisfied in time");
    }

    #[test]
    fn test_proxy_controller_failure_retry_restart_and_stop() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let settings = Arc::new(RwLock::new(AppSettings {
            api_key: "sk-qoxy-test".to_owned(),
            ..AppSettings::default()
        }));
        let shutdowns = Arc::new(AtomicUsize::new(0));
        let notifier = Arc::new(FakeNotifier::new());
        let server = Arc::new(FakeServer::new(true, Arc::clone(&shutdowns)));

        let controller = Arc::new(ProxyController::new(
            rt.handle().clone(),
            Arc::clone(&server) as Arc<dyn ProxyServer>,
            Arc::clone(&settings),
            Arc::clone(&notifier) as Arc<dyn Notifier>,
        ));
        let observer_a = Arc::new(FakeProxyObserver {
            states: Mutex::new(Vec::new()),
        });
        let observer_b = Arc::new(FakeProxyObserver {
            states: Mutex::new(Vec::new()),
        });
        controller.register_observer(Arc::clone(&observer_a) as Arc<dyn StateObserver<ProxyState>>);
        controller.register_observer(Arc::clone(&observer_b) as Arc<dyn StateObserver<ProxyState>>);

        // 首次启动端口占用 -> Failed 并发送系统通知
        controller.start();
        wait_for(|| matches!(controller.proxy_state(), ProxyState::Failed { .. }));
        assert_eq!(notifier.messages(), vec!["代理启动失败：address already in use"]);

        // 点击重试启动 -> Running
        controller.restart();
        assert_eq!(
            controller.proxy_state(),
            ProxyState::Running {
                addr: "127.0.0.1:27680".to_owned()
            }
        );

        // 更新共享配置后 restart_if_active -> 运行态停旧起新，使用新地址
        settings.write().unwrap().addr = "127.0.0.1:9099".to_owned();
        controller.restart_if_active();
        assert_eq!(
            controller.proxy_state(),
            ProxyState::Running {
                addr: "127.0.0.1:9099".to_owned()
            }
        );
        assert_eq!(controller.openai_base_url(), "http://127.0.0.1:9099/v1");
        wait_for(|| server.starts.load(Ordering::SeqCst) == 3);

        // 手动停止后 restart_if_active 保持 Stopped，不重新启动
        controller.stop();
        assert_eq!(controller.proxy_state(), ProxyState::Stopped);
        controller.restart_if_active();
        assert_eq!(controller.proxy_state(), ProxyState::Stopped);
        assert_eq!(server.starts.load(Ordering::SeqCst), 3);

        // 手动启动 -> Running
        controller.start();
        assert_eq!(
            controller.proxy_state(),
            ProxyState::Running {
                addr: "127.0.0.1:9099".to_owned()
            }
        );
        controller.stop();
        assert!(shutdowns.load(Ordering::SeqCst) >= 3);

        let expected = vec![
            ProxyState::Running {
                addr: "127.0.0.1:27680".to_owned(),
            },
            ProxyState::Failed {
                reason: "address already in use".to_owned(),
            },
            ProxyState::Stopped,
            ProxyState::Running {
                addr: "127.0.0.1:27680".to_owned(),
            },
            ProxyState::Stopped,
            ProxyState::Running {
                addr: "127.0.0.1:9099".to_owned(),
            },
            ProxyState::Stopped,
            ProxyState::Running {
                addr: "127.0.0.1:9099".to_owned(),
            },
            ProxyState::Stopped,
        ];
        assert_eq!(*observer_a.states.lock().unwrap(), expected);
        assert_eq!(*observer_b.states.lock().unwrap(), expected);
    }

    #[test]
    fn test_proxy_controller_drop_shuts_down_running_server() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let settings = Arc::new(RwLock::new(AppSettings::default()));
        let shutdowns = Arc::new(AtomicUsize::new(0));
        let server = Arc::new(FakeServer::new(false, shutdowns));

        let controller = ProxyController::new(
            rt.handle().clone(),
            Arc::clone(&server) as Arc<dyn ProxyServer>,
            settings,
            Arc::new(FakeNotifier::new()) as Arc<dyn Notifier>,
        );
        controller.start();
        wait_for(|| server.starts.load(Ordering::SeqCst) == 1);
        let shutdown_token = server.last_shutdown().expect("serve should record shutdown token");
        assert!(!shutdown_token.is_cancelled());

        drop(controller);
        assert!(shutdown_token.is_cancelled());
    }
}
