//! 托盘菜单控制器实现（一文件一对象，均只提供本域能力）

pub mod auth;
pub mod log;
pub mod model;
pub mod proxy;
pub mod request;
pub mod update;
pub mod usage;

use std::sync::{Arc, RwLock};

pub use auth::{AuthController, BrowserOpener};
pub use log::LogController;
pub use model::ModelController;
pub use proxy::{ProxyController, ProxyServer};
pub use request::InFlightRequestController;
pub use update::{ReleaseCandidate, ReleaseChecker, UpdateController};
pub use usage::UsageController;

/// 状态变更观察者出站端口
pub trait StateObserver<T>: Send + Sync {
    fn on_state_changed(&self, state: &T);
}

/// 控制器共享状态追踪器：维护当前状态、去重并在锁外通知全部已注册观察者
pub(super) struct StateTracker<T> {
    state: RwLock<T>,
    observers: RwLock<Vec<Arc<dyn StateObserver<T>>>>,
}

impl<T: Clone + PartialEq> StateTracker<T> {
    pub(super) fn new(initial: T) -> Self {
        Self {
            state: RwLock::new(initial),
            observers: RwLock::new(Vec::new()),
        }
    }

    pub(super) fn current(&self) -> T {
        self.state.read().map_or_else(|err| err.into_inner().clone(), |guard| guard.clone())
    }

    pub(super) fn register_observer(&self, observer: Arc<dyn StateObserver<T>>) {
        if let Ok(mut list) = self.observers.write() {
            list.push(observer);
        }
    }

    pub(super) fn set(&self, next: T) -> bool {
        self.update(|_| Some(next))
    }

    pub(super) fn update(&self, transition: impl FnOnce(&T) -> Option<T>) -> bool {
        let Ok(mut guard) = self.state.write() else {
            return false;
        };

        let Some(next) = transition(&guard) else {
            return false;
        };

        if *guard == next {
            return false;
        }

        let notify_state = next.clone();
        *guard = next;
        drop(guard);

        let snapshot = self.observers.read().map(|list| list.clone()).unwrap_or_default();
        for observer in snapshot {
            observer.on_state_changed(&notify_state);
        }

        true
    }

    pub(super) fn notify_observers(&self) {
        let notify_state = self.current();
        let snapshot = self.observers.read().map(|list| list.clone()).unwrap_or_default();
        for observer in snapshot {
            observer.on_state_changed(&notify_state);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct RecordingObserver<T> {
        states: Mutex<Vec<T>>,
    }

    impl<T: Clone + Send + Sync> StateObserver<T> for RecordingObserver<T> {
        fn on_state_changed(&self, state: &T) {
            self.states.lock().unwrap().push(state.clone());
        }
    }

    #[test]
    fn test_state_tracker_deduplicates_and_notifies_all_observers() {
        let tracker = StateTracker::new(1_u32);
        let observer_a = Arc::new(RecordingObserver {
            states: Mutex::new(Vec::new()),
        });
        let observer_b = Arc::new(RecordingObserver {
            states: Mutex::new(Vec::new()),
        });
        tracker.register_observer(Arc::clone(&observer_a) as Arc<dyn StateObserver<u32>>);
        tracker.register_observer(Arc::clone(&observer_b) as Arc<dyn StateObserver<u32>>);

        assert!(!tracker.set(1));
        assert!(tracker.set(2));
        assert!(!tracker.set(2));
        assert!(!tracker.update(|cur| (*cur == 99).then_some(3)));
        assert!(tracker.update(|cur| (*cur == 2).then_some(3)));
        assert_eq!(tracker.current(), 3);

        assert_eq!(*observer_a.states.lock().unwrap(), vec![2_u32, 3]);
        assert_eq!(*observer_b.states.lock().unwrap(), vec![2_u32, 3]);
    }
}
