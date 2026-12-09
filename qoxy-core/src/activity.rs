//! 运行时会话活动域：在途请求追踪（[`InFlightRequestTracker`]）

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use tokio::sync::watch;

/// 值对象 InFlightRequest：单次正在执行的对话请求快照
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InFlightRequest {
    pub id: u64,
    pub model: String,
    pub preview: Option<String>,
    pub trace_id: Option<String>,
    pub session_id: Option<String>,

    pub started_at: Instant,
}

/// 契约 InFlightRequestService：在途对话请求只读查询与订阅端口
pub trait InFlightRequestService: Send + Sync {
    fn snapshot(&self) -> Vec<InFlightRequest>;
    fn subscribe(&self) -> watch::Receiver<Vec<InFlightRequest>>;
}

/// 聚合根 InFlightRequestTracker：维护在途对话请求集合并广播最新快照
pub struct InFlightRequestTracker {
    tx: watch::Sender<Vec<InFlightRequest>>,
    next_id: AtomicU64,
    requests: Mutex<BTreeMap<u64, InFlightRequest>>,
}

/// 实体 InFlightRequestGuard：单次请求 RAII 守卫，释放时自动从追踪器移除记录
pub struct InFlightRequestGuard {
    id: u64,
    tracker: Arc<InFlightRequestTracker>,
}

impl InFlightRequestTracker {
    pub fn new() -> Arc<Self> {
        let (tx, _) = watch::channel(Vec::new());
        Arc::new(Self {
            tx,
            next_id: AtomicU64::new(1),
            requests: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn begin(self: &Arc<Self>, model: impl Into<String>, preview: Option<String>, trace_id: Option<String>) -> InFlightRequestGuard {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = InFlightRequest {
            id,
            preview,
            trace_id,
            model: model.into(),
            session_id: None,
            started_at: Instant::now(),
        };

        let mut guard = self.requests.lock().unwrap_or_else(PoisonError::into_inner);
        guard.insert(id, request);
        self.publish_locked(&guard);
        drop(guard);

        InFlightRequestGuard { id, tracker: Arc::clone(self) }
    }

    fn set_session_id(&self, id: u64, session_id: String) {
        let mut guard = self.requests.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = guard.get_mut(&id) else {
            return;
        };

        if entry.session_id.as_deref() == Some(session_id.as_str()) {
            return;
        }

        entry.session_id = Some(session_id);
        self.publish_locked(&guard);
    }

    fn finish(&self, id: u64) {
        let mut guard = self.requests.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.remove(&id).is_some() {
            self.publish_locked(&guard);
        }
    }

    fn publish_locked(&self, requests: &BTreeMap<u64, InFlightRequest>) {
        let snapshot: Vec<InFlightRequest> = requests.values().cloned().collect();
        self.tx.send_replace(snapshot);
    }
}

impl InFlightRequestService for InFlightRequestTracker {
    fn snapshot(&self) -> Vec<InFlightRequest> {
        self.tx.borrow().clone()
    }

    fn subscribe(&self) -> watch::Receiver<Vec<InFlightRequest>> {
        self.tx.subscribe()
    }
}

impl InFlightRequestGuard {
    pub fn set_session_id(&self, session_id: impl Into<String>) {
        self.tracker.set_session_id(self.id, session_id.into());
    }
}

impl Drop for InFlightRequestGuard {
    fn drop(&mut self) {
        self.tracker.finish(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_in_flight_request_tracker_lifecycle() {
        let tracker = InFlightRequestTracker::new();
        let mut rx = tracker.subscribe();
        assert!(tracker.snapshot().is_empty());

        let g1 = tracker.begin("claude", Some("hello".to_owned()), Some("9f8e7d6c".to_owned()));
        assert!(rx.has_changed().unwrap());
        let snap1 = rx.borrow_and_update().clone();
        assert_eq!(snap1.len(), 1);
        assert_eq!(snap1[0].model, "claude");
        assert_eq!(snap1[0].preview.as_deref(), Some("hello"));
        assert_eq!(snap1[0].trace_id.as_deref(), Some("9f8e7d6c"));
        assert_eq!(snap1[0].session_id, None);

        g1.set_session_id("sess-12345678");
        assert!(rx.has_changed().unwrap());
        let snap2 = rx.borrow_and_update().clone();
        assert_eq!(snap2[0].session_id.as_deref(), Some("sess-12345678"));

        let g2 = tracker.begin("ultimate", None, None);
        let snap3 = tracker.snapshot();
        assert_eq!(snap3.len(), 2);
        assert_eq!(snap3[0].model, "claude");
        assert_eq!(snap3[1].model, "ultimate");
        assert_eq!(snap3[1].trace_id, None);

        drop(g1);
        let snap4 = tracker.snapshot();
        assert_eq!(snap4.len(), 1);
        assert_eq!(snap4[0].model, "ultimate");

        drop(g2);
        assert!(tracker.snapshot().is_empty());
    }
}
