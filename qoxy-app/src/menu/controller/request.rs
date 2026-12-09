//! 进行中请求域托盘控制器（[`InFlightRequestController`]）：订阅在途请求变化并在非空时按秒刷新耗时

use std::sync::Arc;
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::{CancellationToken, DropGuard};
use tokio_util::task::TaskTracker;

use super::{StateObserver, StateTracker};
use crate::menu::ui::{InFlightRequestReader, InFlightRequestView};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const ELAPSED_REFRESH_INTERVAL: Duration = Duration::from_secs(1);

struct InFlightRequestWatcher {
    rx: watch::Receiver<Vec<qoxy_core::InFlightRequest>>,

    state: Arc<StateTracker<Vec<InFlightRequestView>>>,
    cancel: CancellationToken,
}

/// 进行中请求控制器实体：订阅核心在途请求快照，提供只读查询与耗时定时刷新通知
pub struct InFlightRequestController {
    rt: Handle,

    state: Arc<StateTracker<Vec<InFlightRequestView>>>,
    tasks: TaskTracker,
    cancel: CancellationToken,
    _shutdown: DropGuard,
}

impl InFlightRequestController {
    pub fn new(rt: Handle, service: &dyn qoxy_core::InFlightRequestService) -> Self {
        let mut rx = service.subscribe();
        let initial: Vec<InFlightRequestView> = rx.borrow_and_update().iter().cloned().map(InFlightRequestView::from).collect();
        let state = Arc::new(StateTracker::new(initial));
        let tasks = TaskTracker::new();
        let cancel = CancellationToken::new();
        let _shutdown = cancel.clone().drop_guard();

        let watcher = InFlightRequestWatcher {
            rx,
            state: Arc::clone(&state),
            cancel: cancel.child_token(),
        };
        tasks.spawn_on(watcher.run(), &rt);

        Self {
            rt,
            state,
            tasks,
            cancel,
            _shutdown,
        }
    }

    /// 注册在途请求变更与耗时刷新观察者
    pub fn register_observer(&self, observer: Arc<dyn StateObserver<Vec<InFlightRequestView>>>) {
        self.state.register_observer(observer);
    }

    /// 取消后台监听与定时刷新任务并在超时内等待退出
    pub fn shutdown(&self) {
        self.cancel.cancel();
        self.tasks.close();
        if self.rt.block_on(async { tokio::time::timeout(SHUTDOWN_TIMEOUT, self.tasks.wait()).await }).is_err() {
            tracing::warn!("进行中请求控制器后台任务退出超时");
        }
    }
}

impl InFlightRequestReader for InFlightRequestController {
    fn in_flight_requests(&self) -> Vec<InFlightRequestView> {
        self.state.current()
    }
}

impl InFlightRequestWatcher {
    async fn run(mut self) {
        let mut ticker = tokio::time::interval(ELAPSED_REFRESH_INTERVAL);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        ticker.reset();

        loop {
            let has_items = !self.state.current().is_empty();
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => break,
                changed = self.rx.changed() => {
                    if changed.is_err() {
                        break;
                    }

                    let next: Vec<InFlightRequestView> = self.rx.borrow_and_update().iter().cloned().map(InFlightRequestView::from).collect();
                    self.state.set(next);
                    ticker.reset();
                }
                _ = ticker.tick(), if has_items => {
                    self.state.notify_observers();
                }
            }
        }
    }
}

impl From<qoxy_core::InFlightRequest> for InFlightRequestView {
    fn from(req: qoxy_core::InFlightRequest) -> Self {
        Self {
            id: req.id,
            model: req.model,
            preview: req.preview,
            trace_id: req.trace_id,
            session_id: req.session_id,
            started_at: req.started_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use qoxy_core::InFlightRequestTracker;

    use super::*;

    struct RecordingObserver {
        events: Mutex<Vec<Vec<InFlightRequestView>>>,
    }

    impl StateObserver<Vec<InFlightRequestView>> for RecordingObserver {
        fn on_state_changed(&self, state: &Vec<InFlightRequestView>) {
            self.events.lock().unwrap().push(state.clone());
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
    fn test_in_flight_request_controller_syncs_and_shuts_down() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let tracker = InFlightRequestTracker::new();
        let controller = InFlightRequestController::new(rt.handle().clone(), tracker.as_ref());

        let observer = Arc::new(RecordingObserver {
            events: Mutex::new(Vec::new()),
        });
        controller.register_observer(Arc::clone(&observer) as Arc<dyn StateObserver<Vec<InFlightRequestView>>>);

        let guard = tracker.begin("claude", Some("hello".to_owned()), Some("9f8e7d6c".to_owned()));
        guard.set_session_id("sess-12345678");
        wait_for(|| {
            let list = controller.in_flight_requests();
            list.len() == 1 && list[0].trace_id.as_deref() == Some("9f8e7d6c") && list[0].session_id.as_deref() == Some("sess-12345678")
        });

        drop(guard);
        wait_for(|| controller.in_flight_requests().is_empty());

        controller.shutdown();
        assert!(controller.tasks.is_empty());
        assert!(!observer.events.lock().unwrap().is_empty());
    }
}
