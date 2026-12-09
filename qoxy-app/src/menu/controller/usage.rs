//! 账号额度域托盘控制器（[`UsageController`]）：提供单次与定时额度拉取、重置、状态读取与变更广播能力

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use tokio::runtime::Handle;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::{CancellationToken, DropGuard};
use tokio_util::task::TaskTracker;

use super::{StateObserver, StateTracker};
use crate::menu::ui::{UsageController as UiUsageController, UsageState, UsageSummary as UiUsageSummary};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

struct UsageFetcher {
    rt: Handle,
    usage: Arc<dyn qoxy_core::UsageService>,

    state: Arc<StateTracker<UsageState>>,
    tasks: TaskTracker,
    cancel: CancellationToken,
    fetch_guard: Mutex<Option<DropGuard>>,
}

/// 账号额度域控制器实体：持有不变的 `UsageService`，负责单次异步拉取、定时静默刷新、重置与状态变更广播
pub struct UsageController {
    fetcher: Arc<UsageFetcher>,

    _shutdown: DropGuard,
    periodic_guard: Mutex<Option<DropGuard>>,
}

impl UsageController {
    pub fn new(rt: Handle, usage: Arc<dyn qoxy_core::UsageService>) -> Self {
        let cancel = CancellationToken::new();
        let _shutdown = cancel.clone().drop_guard();
        let fetcher = Arc::new(UsageFetcher {
            rt,
            usage,
            cancel,
            state: Arc::new(StateTracker::new(UsageState::Loading)),
            tasks: TaskTracker::new(),
            fetch_guard: Mutex::new(None),
        });

        Self {
            fetcher,
            _shutdown,
            periodic_guard: Mutex::new(None),
        }
    }

    /// 注册账号额度状态变更观察者
    pub fn register_observer(&self, observer: Arc<dyn StateObserver<UsageState>>) {
        self.fetcher.state.register_observer(observer);
    }

    /// 立即拉取一次额度并启动定时静默刷新
    pub fn start_periodic_refresh(&self, interval: Duration) {
        let periodic_cancel = self.fetcher.cancel.child_token();
        if let Ok(mut slot) = self.periodic_guard.lock() {
            *slot = Some(periodic_cancel.clone().drop_guard());
        }

        self.refresh(true);

        let fetcher = Arc::clone(&self.fetcher);
        self.fetcher.tasks.spawn_on(
            async move {
                let mut ticker = tokio::time::interval(interval);
                ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
                ticker.tick().await;

                loop {
                    tokio::select! {
                        biased;
                        () = periodic_cancel.cancelled() => break,
                        _ = ticker.tick() => fetcher.trigger(false),
                    }
                }
            },
            &self.fetcher.rt,
        );
    }

    /// 发起一次异步额度拉取；`show_loading = false` 时不将已有 `Loaded` 态闪回 `Loading`
    pub fn refresh(&self, show_loading: bool) {
        self.fetcher.trigger(show_loading);
    }

    /// 停止定时刷新、取消在途拉取并重置额度状态为 [`UsageState::Loading`]
    pub fn reset(&self) {
        if let Ok(mut slot) = self.periodic_guard.lock() {
            slot.take();
        }
        self.fetcher.cancel_inflight();
        self.fetcher.state.set(UsageState::Loading);
    }

    /// 取消全部额度拉取与定时任务并在超时内等待退出
    pub fn shutdown(&self) {
        self.fetcher.cancel.cancel();
        self.fetcher.tasks.close();
        if self.fetcher.rt.block_on(async { tokio::time::timeout(SHUTDOWN_TIMEOUT, self.fetcher.tasks.wait()).await }).is_err() {
            tracing::warn!("额度控制器后台任务退出超时");
        }
    }
}

impl UiUsageController for Arc<UsageController> {
    fn usage_state(&self) -> UsageState {
        self.fetcher.state.current()
    }

    fn refresh_usage(&mut self) -> Result<()> {
        self.refresh(true);
        Ok(())
    }
}

impl UsageFetcher {
    fn trigger(&self, show_loading: bool) {
        let fetch_cancel = self.cancel.child_token();
        if let Ok(mut slot) = self.fetch_guard.lock() {
            *slot = Some(fetch_cancel.clone().drop_guard());
        }

        if show_loading {
            self.state.set(UsageState::Loading);
        }

        let usage = Arc::clone(&self.usage);
        let state = Arc::clone(&self.state);
        self.tasks.spawn_on(
            async move {
                let next = tokio::select! {
                    biased;
                    () = fetch_cancel.cancelled() => return,
                    state = fetch_usage_state(usage.as_ref()) => state,
                };

                state.update(|_| (!fetch_cancel.is_cancelled()).then_some(next));
            },
            &self.rt,
        );
    }

    fn cancel_inflight(&self) {
        if let Ok(mut slot) = self.fetch_guard.lock() {
            slot.take();
        }
    }
}

impl From<qoxy_core::UsageSummary> for UiUsageSummary {
    fn from(summary: qoxy_core::UsageSummary) -> Self {
        Self {
            plan_name: summary.plan_name,
            quota_exceeded: summary.quota_exceeded,
            used_percentage: summary.used_percentage,
        }
    }
}

async fn fetch_usage_state(usage: &dyn qoxy_core::UsageService) -> UsageState {
    match usage.fetch_summary().await {
        Ok(summary) => UsageState::Loaded(UiUsageSummary::from(summary)),
        Err(err) => {
            tracing::warn!(%err, "拉取账号额度摘要失败");
            UsageState::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use qoxy_core::{UsageError, UsageOverview, UsageService, UsageSummary};

    use super::*;

    struct StubUsageService {
        responses: Mutex<Vec<Result<UsageSummary, UsageError>>>,
    }

    struct FakeUsageObserver {
        states: Mutex<Vec<UsageState>>,
    }

    #[async_trait]
    impl UsageService for StubUsageService {
        async fn fetch_overview(&self) -> Result<UsageOverview, UsageError> {
            Err(UsageError::Upstream("unused".to_owned()))
        }

        async fn fetch_summary(&self) -> Result<UsageSummary, UsageError> {
            let mut guard = self.responses.lock().unwrap();
            if guard.is_empty() {
                return Err(UsageError::Upstream("empty".to_owned()));
            }
            guard.remove(0)
        }
    }

    impl StateObserver<UsageState> for FakeUsageObserver {
        fn on_state_changed(&self, state: &UsageState) {
            self.states.lock().unwrap().push(state.clone());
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
    fn test_usage_controller_refresh_silent_failure_and_reset() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let service = Arc::new(StubUsageService {
            responses: Mutex::new(vec![
                Ok(UsageSummary {
                    plan_name: "Pro".to_owned(),
                    quota_exceeded: false,
                    used_percentage: Some(30.0),
                }),
                Ok(UsageSummary {
                    plan_name: "Pro".to_owned(),
                    quota_exceeded: false,
                    used_percentage: Some(45.0),
                }),
                Err(UsageError::Upstream("timeout".to_owned())),
            ]),
        });

        let mut controller = Arc::new(UsageController::new(rt.handle().clone(), service));
        let observer_a = Arc::new(FakeUsageObserver {
            states: Mutex::new(Vec::new()),
        });
        let observer_b = Arc::new(FakeUsageObserver {
            states: Mutex::new(Vec::new()),
        });
        controller.register_observer(Arc::clone(&observer_a) as Arc<dyn StateObserver<UsageState>>);
        controller.register_observer(Arc::clone(&observer_b) as Arc<dyn StateObserver<UsageState>>);
        assert_eq!(UiUsageController::usage_state(&controller), UsageState::Loading);

        // 手动刷新加载成功
        UiUsageController::refresh_usage(&mut controller).unwrap();
        wait_for(|| {
            UiUsageController::usage_state(&controller)
                == UsageState::Loaded(UiUsageSummary {
                    plan_name: "Pro".to_owned(),
                    quota_exceeded: false,
                    used_percentage: Some(30.0),
                })
        });

        // 静默刷新不闪回 Loading，更新为 45%
        controller.refresh(false);
        wait_for(|| {
            UiUsageController::usage_state(&controller)
                == UsageState::Loaded(UiUsageSummary {
                    plan_name: "Pro".to_owned(),
                    quota_exceeded: false,
                    used_percentage: Some(45.0),
                })
        });

        // 拉取失败进入 Failed
        controller.refresh(true);
        wait_for(|| UiUsageController::usage_state(&controller) == UsageState::Failed);

        // 重置恢复 Loading
        controller.reset();
        assert_eq!(UiUsageController::usage_state(&controller), UsageState::Loading);

        let expected = vec![
            UsageState::Loaded(UiUsageSummary {
                plan_name: "Pro".to_owned(),
                quota_exceeded: false,
                used_percentage: Some(30.0),
            }),
            UsageState::Loaded(UiUsageSummary {
                plan_name: "Pro".to_owned(),
                quota_exceeded: false,
                used_percentage: Some(45.0),
            }),
            UsageState::Loading,
            UsageState::Failed,
            UsageState::Loading,
        ];
        assert_eq!(*observer_a.states.lock().unwrap(), expected);
        assert_eq!(*observer_b.states.lock().unwrap(), expected);

        controller.shutdown();
        assert!(controller.fetcher.tasks.is_empty());
    }

    #[test]
    fn test_usage_controller_periodic_refresh_and_reset() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let service = Arc::new(StubUsageService {
            responses: Mutex::new(vec![
                Ok(UsageSummary {
                    plan_name: "Pro".to_owned(),
                    quota_exceeded: false,
                    used_percentage: Some(10.0),
                }),
                Ok(UsageSummary {
                    plan_name: "Pro".to_owned(),
                    quota_exceeded: false,
                    used_percentage: Some(20.0),
                }),
            ]),
        });

        let controller = Arc::new(UsageController::new(rt.handle().clone(), service));
        controller.start_periodic_refresh(Duration::from_millis(30));

        wait_for(|| {
            UiUsageController::usage_state(&controller)
                == UsageState::Loaded(UiUsageSummary {
                    plan_name: "Pro".to_owned(),
                    quota_exceeded: false,
                    used_percentage: Some(20.0),
                })
        });

        controller.reset();
        assert_eq!(UiUsageController::usage_state(&controller), UsageState::Loading);

        controller.shutdown();
        assert!(controller.fetcher.tasks.is_empty());
    }
}
