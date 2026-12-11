//! Claude 空闲会话池（[`ClaudePool`]）、会话实体（[`Session`]）与流路由识别（[`Route`]、[`detect_stream`]）

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use futures_util::{StreamExt, stream};
use qoxy_provider as provider;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::config::ClaudeConfig;
use crate::Error;
use crate::auth::{AccountAuth, AuthService, AuthState};
use crate::session::ChatSession;

const HEARTBEAT_MAX_TOKENS: u32 = 16;
const HEARTBEAT_REASONING_EFFORT: &str = "low";
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(20);
const OPENAI_RESPONSE_ID_PREFIX: &str = "resp_";

/// 值对象 Route：预读上游响应流至 `ResponseId` 后的路由识别结果
pub(super) enum Route {
    Claude(provider::ChatStream),
    OpenAi(String),
    Unknown(provider::ChatStream),
}

/// 实体 Session（空闲时由 [`ClaudePool`] 持有，使用中由 [`super::session::ClaudeSession`] / [`super::session::ClaudeChatStream`] 独占）
#[derive(Clone)]
pub(super) struct Session {
    id: String,
    chat: Arc<dyn provider::ChatProvider>,

    last_active: Instant,
    last_heartbeat: Instant,
}

/// 实体 ClaudePool（[`super::ClaudeProvider`] 与 [`super::session::ClaudeSession`] 持有 `Arc`，后台保活持有 `Weak`）
pub(super) struct ClaudePool {
    auth: Arc<AccountAuth>,
    chat: Arc<dyn provider::ChatProvider>,
    config: ClaudeConfig,

    idle: Mutex<Vec<Session>>,
    cancel: CancellationToken,
    keepalive_running: AtomicBool,
}

impl ClaudePool {
    pub(super) fn new(config: ClaudeConfig, auth: Arc<AccountAuth>, chat: Arc<dyn provider::ChatProvider>) -> Arc<Self> {
        Arc::new(Self {
            auth,
            chat,
            config,
            idle: Mutex::new(Vec::new()),
            cancel: CancellationToken::new(),
            keepalive_running: AtomicBool::new(false),
        })
    }

    pub(super) fn config(&self) -> &ClaudeConfig {
        &self.config
    }

    /// 取出一个未过期的空闲会话（移出空闲池独占）；无空闲会话时按需新建
    pub(super) async fn acquire(&self, upstream_model: &provider::Model) -> Result<Session, Error> {
        if let Some(session) = self.take_idle(Instant::now()) {
            return Ok(session);
        }

        let session = self.open_claude_session(upstream_model).await?;
        Ok(session)
    }

    /// 创建新的 Claude 会话（返回独占会话，不先入空闲池）
    pub(super) async fn open_claude_session(&self, upstream_model: &provider::Model) -> Result<Session, provider::ProviderError> {
        let total_attempts = self.config.session_create.max_retries.saturating_add(1);
        let prompt = self.config.effective_keepalive_prompt();
        let mut last_reason = String::from("unknown error");

        for attempt in 0..total_attempts {
            let candidate_id = Uuid::new_v4().to_string();
            let candidate = Session::new(candidate_id, Arc::clone(&self.chat), Instant::now());
            match candidate.send_heartbeat(upstream_model, prompt, &self.cancel).await {
                Ok(Route::Claude(_)) => {
                    tracing::info!(
                        session_id = %candidate.id,
                        model = %upstream_model.key,
                        attempt = attempt + 1,
                        max_attempts = total_attempts,
                        "created claude session"
                    );
                    let now = Instant::now();
                    return Ok(Session::new(candidate.id, candidate.chat, now));
                }
                Ok(Route::OpenAi(resp_id)) => {
                    last_reason = format!("routed to OpenAI ({resp_id})");
                    tracing::info!(
                        session_id = %candidate.id,
                        attempt = attempt + 1,
                        total = total_attempts,
                        resp_id,
                        "claude session candidate routed to OpenAI; retrying"
                    );
                }
                Ok(Route::Unknown(_)) => {
                    last_reason = "stream ended without response id".to_string();
                    tracing::warn!(attempt = attempt + 1, total = total_attempts, error = %last_reason, "claude session creation attempt failed");
                }
                Err(err @ provider::ProviderError::InvalidGrant { .. }) => {
                    tracing::warn!(model = %upstream_model.key, error = %err, "credentials expired while creating claude session");
                    self.auth.mark_expired();
                    return Err(err);
                }
                Err(err) if self.cancel.is_cancelled() => return Err(err),
                Err(err) => {
                    last_reason = err.to_string();
                    tracing::warn!(attempt = attempt + 1, total = total_attempts, error = %last_reason, "claude session creation attempt failed");
                }
            }

            if attempt + 1 < total_attempts && !self.config.session_create.retry_interval.is_zero() {
                tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => {
                        return Err(provider::ProviderError::Transport("claude session creation cancelled".to_string()));
                    }
                    () = tokio::time::sleep(self.config.session_create.retry_interval) => {}
                }
            }
        }

        tracing::error!(model = %upstream_model.key, attempts = total_attempts, reason = %last_reason, "failed to create claude session");
        Err(provider::ProviderError::Protocol(format!("failed to create Claude session after {total_attempts} attempts: {last_reason}")))
    }

    /// 流结束后归还会话至空闲池，刷新活跃与心跳时间并确保后台保活/清理协程运行
    pub(super) fn return_session(self: &Arc<Self>, mut session: Session, upstream_model: provider::Model) {
        if self.cancel.is_cancelled() || !matches!(self.auth.state(), AuthState::Authenticated { .. }) {
            return;
        }

        let now = Instant::now();
        session.last_active = now;
        session.last_heartbeat = now;

        let session_id = session.id.clone();
        let idle_count = {
            let mut guard = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            guard.push(session);
            guard.len()
        };
        tracing::debug!(session_id = %session_id, idle_count, "returned claude session to idle pool");
        self.start_keepalive(upstream_model);
    }

    pub(super) fn shutdown(&self) {
        self.cancel.cancel();
        self.clear_and_stop_keepalive("shutdown");
    }

    fn take_idle(&self, now: Instant) -> Option<Session> {
        let idle_timeout = self.config.pool.idle_timeout;
        let (picked, evicted_ids, remaining) = {
            let mut guard = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            let mut evicted_ids = Vec::new();
            if !idle_timeout.is_zero() {
                guard.retain(|s| {
                    if s.is_idle_expired(idle_timeout, now) {
                        evicted_ids.push(s.id.clone());
                        false
                    } else {
                        true
                    }
                });
            }
            let picked = guard.pop();
            (picked, evicted_ids, guard.len())
        };

        for id in evicted_ids {
            tracing::info!(session_id = %id, idle_timeout_secs = idle_timeout.as_secs(), remaining, "evicted idle claude session");
        }
        if let Some(session) = &picked {
            tracing::debug!(session_id = %session.id, remaining, "reusing idle claude session");
        }
        picked
    }

    fn start_keepalive(self: &Arc<Self>, upstream_model: provider::Model) {
        if self.config.keepalive.interval.is_zero() && self.config.pool.idle_timeout.is_zero() {
            return;
        }

        {
            let guard = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.is_empty() || self.keepalive_running.swap(true, Ordering::AcqRel) {
                return;
            }
        }

        tracing::info!(
            model = %upstream_model.key,
            interval_secs = self.config.keepalive.interval.as_secs(),
            idle_timeout_secs = self.config.pool.idle_timeout.as_secs(),
            "started claude session keepalive"
        );
        let weak = Arc::downgrade(self);
        tokio::spawn(Self::run_keepalive(weak, upstream_model));
    }

    fn return_after_heartbeat(&self, mut session: Session, now: Instant) {
        if self.cancel.is_cancelled() || !matches!(self.auth.state(), AuthState::Authenticated { .. }) {
            return;
        }

        session.last_heartbeat = now;
        let mut guard = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        guard.push(session);
    }

    fn evict_idle_expired(&self, now: Instant) {
        let idle_timeout = self.config.pool.idle_timeout;
        if idle_timeout.is_zero() {
            return;
        }

        let (evicted_ids, remaining) = {
            let mut guard = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            let mut evicted_ids = Vec::new();
            guard.retain(|s| {
                if s.is_idle_expired(idle_timeout, now) {
                    evicted_ids.push(s.id.clone());
                    false
                } else {
                    true
                }
            });
            let remaining = guard.len();
            (evicted_ids, remaining)
        };
        for id in evicted_ids {
            tracing::info!(session_id = %id, idle_timeout_secs = idle_timeout.as_secs(), remaining, "evicted idle claude session");
        }
    }

    fn take_due_for_heartbeat(&self, now: Instant) -> Vec<Session> {
        let interval = self.config.keepalive.interval;
        if interval.is_zero() {
            return Vec::new();
        }

        let mut guard = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        let mut due = Vec::new();
        let mut idx = 0;
        while idx < guard.len() {
            if guard[idx].is_heartbeat_due(interval, now) {
                due.push(guard.swap_remove(idx));
            } else {
                idx += 1;
            }
        }
        due
    }

    fn next_wake_at_or_stop_keepalive(&self) -> Option<Instant> {
        let interval = self.config.keepalive.interval;
        let idle_timeout = self.config.pool.idle_timeout;
        let (wake_at, stopped) = {
            let guard = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            let wake_at = guard
                .iter()
                .filter_map(|s| {
                    let heartbeat_at = (!interval.is_zero()).then(|| s.next_heartbeat_at(interval));
                    let expires_at = s.idle_expires_at(idle_timeout);
                    match (heartbeat_at, expires_at) {
                        (Some(h), Some(e)) => Some(h.min(e)),
                        (Some(h), None) => Some(h),
                        (None, Some(e)) => Some(e),
                        (None, None) => None,
                    }
                })
                .min();

            let stopped = wake_at.is_none() && self.keepalive_running.swap(false, Ordering::AcqRel);
            (wake_at, stopped)
        };

        if stopped {
            tracing::info!(reason = "pool_empty", "stopped claude session keepalive");
        }
        wake_at
    }

    fn stop_keepalive(&self, reason: &'static str) {
        if self.keepalive_running.swap(false, Ordering::AcqRel) {
            tracing::info!(reason, "stopped claude session keepalive");
        }
    }

    fn clear_and_stop_keepalive(&self, reason: &'static str) {
        let (evicted_ids, was_running) = {
            let mut guard = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            let evicted_ids: Vec<String> = guard.drain(..).map(|s| s.id).collect();
            let was_running = self.keepalive_running.swap(false, Ordering::AcqRel);
            (evicted_ids, was_running)
        };
        if !evicted_ids.is_empty() {
            tracing::info!(reason, evicted_count = evicted_ids.len(), evicted_ids = ?evicted_ids, "cleared claude idle session pool");
        }
        if was_running {
            tracing::info!(reason, "stopped claude session keepalive");
        }
    }

    async fn run_keepalive(weak: Weak<Self>, upstream_model: provider::Model) {
        let Some(pool) = weak.upgrade() else {
            return;
        };
        let cancel = pool.cancel.clone();
        let mut auth_rx = pool.auth.subscribe();
        drop(pool);

        loop {
            let Some(pool) = weak.upgrade() else {
                return;
            };

            if cancel.is_cancelled() {
                pool.stop_keepalive("cancelled");
                return;
            }

            if !matches!(pool.auth.state(), AuthState::Authenticated { .. }) {
                pool.clear_and_stop_keepalive("unauthenticated");
                return;
            }

            let now = Instant::now();
            pool.evict_idle_expired(now);

            let Some(wake_at) = pool.next_wake_at_or_stop_keepalive() else {
                return;
            };
            drop(pool);

            if wake_at > now {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => {
                        if let Some(pool) = weak.upgrade() {
                            pool.stop_keepalive("cancelled");
                        }
                        return;
                    }
                    changed = auth_rx.changed() => {
                        let authenticated = changed.is_ok() && matches!(*auth_rx.borrow(), AuthState::Authenticated { .. });
                        if !authenticated {
                            if let Some(pool) = weak.upgrade() {
                                pool.clear_and_stop_keepalive("unauthenticated");
                            }
                            return;
                        }
                        continue;
                    }
                    () = tokio::time::sleep_until(wake_at) => {}
                }
            }

            let Some(pool) = weak.upgrade() else {
                return;
            };

            if cancel.is_cancelled() {
                pool.stop_keepalive("cancelled");
                return;
            }

            if !matches!(pool.auth.state(), AuthState::Authenticated { .. }) {
                pool.clear_and_stop_keepalive("unauthenticated");
                return;
            }

            let now = Instant::now();
            pool.evict_idle_expired(now);

            let due_sessions = pool.take_due_for_heartbeat(now);
            if due_sessions.is_empty() {
                continue;
            }

            let prompt = pool.config.effective_keepalive_prompt().to_owned();
            for session in due_sessions {
                match session.send_heartbeat(&upstream_model, &prompt, &cancel).await {
                    Ok(Route::Claude(_)) => {
                        tracing::debug!(session_id = %session.id(), "claude heartbeat succeeded");
                        pool.return_after_heartbeat(session, Instant::now());
                    }
                    Ok(Route::OpenAi(resp_id)) => {
                        tracing::warn!(session_id = %session.id(), resp_id, "claude heartbeat routed to OpenAI; discarding session");
                    }
                    Ok(Route::Unknown(_)) => {
                        tracing::warn!(session_id = %session.id(), "claude heartbeat stream ended without response id; discarding session");
                    }
                    Err(err @ provider::ProviderError::InvalidGrant { .. }) => {
                        tracing::warn!(session_id = %session.id(), error = %err, "credentials expired during claude heartbeat");
                        pool.auth.mark_expired();
                        pool.clear_and_stop_keepalive("invalid_grant");
                        return;
                    }
                    Err(_) if cancel.is_cancelled() => {
                        pool.stop_keepalive("cancelled");
                        return;
                    }
                    Err(err) => {
                        tracing::warn!(session_id = %session.id(), error = %err, "claude heartbeat failed; discarding session");
                    }
                }
            }
        }
    }
}

impl Session {
    pub(super) fn new(id: String, chat: Arc<dyn provider::ChatProvider>, now: Instant) -> Self {
        Self {
            id,
            chat,
            last_active: now,
            last_heartbeat: now,
        }
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) async fn send_heartbeat(
        &self,
        upstream_model: &provider::Model,
        prompt: &str,
        cancel: &CancellationToken,
    ) -> Result<Route, provider::ProviderError> {
        if cancel.is_cancelled() {
            return Err(provider::ProviderError::Transport("claude heartbeat cancelled".to_string()));
        }

        let req = provider::ChatRequest {
            model: upstream_model.clone(),
            tools: Vec::new(),
            messages: vec![provider::ChatMessage::User {
                content: provider::ChatContent::Text(prompt.to_owned()),
            }],
            session_id: self.id.clone(),
            parameters: provider::ChatParameters {
                max_tokens: Some(HEARTBEAT_MAX_TOKENS),
                reasoning_effort: Some(HEARTBEAT_REASONING_EFFORT.to_owned()),
                ..provider::ChatParameters::default()
            },
        };

        let fut = async {
            let stream = self.chat.stream_chat(&req).await?;
            let route = detect_stream(stream).await?;
            let Route::Claude(mut stream) = route else { return Ok(route) };

            while let Some(item) = stream.next().await {
                if let provider::ChatEvent::Error { code, message } = item? {
                    return Err(provider::ProviderError::InvalidResponse(format!("claude heartbeat error ({code}): {message}")));
                }
            }

            Ok(Route::Claude(Box::pin(stream::empty())))
        };

        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(provider::ProviderError::Transport("claude heartbeat cancelled".to_string())),
            result = tokio::time::timeout(HEARTBEAT_TIMEOUT, fut) => {
                result.unwrap_or_else(|_| Err(provider::ProviderError::Transport("claude heartbeat timed out".to_string())))
            }
        }
    }

    fn is_idle_expired(&self, idle_timeout: Duration, now: Instant) -> bool {
        !idle_timeout.is_zero() && now.saturating_duration_since(self.last_active) >= idle_timeout
    }

    fn is_heartbeat_due(&self, interval: Duration, now: Instant) -> bool {
        now.saturating_duration_since(self.last_heartbeat) >= interval
    }

    fn next_heartbeat_at(&self, interval: Duration) -> Instant {
        self.last_heartbeat + interval
    }

    fn idle_expires_at(&self, idle_timeout: Duration) -> Option<Instant> {
        (!idle_timeout.is_zero()).then(|| self.last_active + idle_timeout)
    }
}

impl From<&Session> for ChatSession {
    fn from(session: &Session) -> Self {
        Self::new(session.id.clone(), Arc::clone(&session.chat))
    }
}

pub(super) async fn detect_stream(mut stream: provider::ChatStream) -> Result<Route, provider::ProviderError> {
    let mut buffered = Vec::new();
    while let Some(item) = stream.next().await {
        let ev = item?;
        match ev {
            provider::ChatEvent::ResponseId(id) => {
                if id.starts_with(OPENAI_RESPONSE_ID_PREFIX) {
                    return Ok(Route::OpenAi(id));
                }
                buffered.push(Ok(provider::ChatEvent::ResponseId(id)));
                return Ok(Route::Claude(Box::pin(stream::iter(buffered).chain(stream))));
            }
            ev @ (provider::ChatEvent::Error { .. } | provider::ChatEvent::Done) => {
                buffered.push(Ok(ev));
                return Ok(Route::Unknown(Box::pin(stream::iter(buffered).chain(stream))));
            }
            other => buffered.push(Ok(other)),
        }
    }

    Ok(Route::Unknown(Box::pin(stream::iter(buffered).chain(stream))))
}

#[cfg(test)]
mod tests {
    use super::*;

    impl ClaudePool {
        pub(crate) fn idle_session_ids(&self) -> Vec<String> {
            let guard = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            guard.iter().map(|s| s.id.clone()).collect()
        }

        pub(crate) fn is_keepalive_running(&self) -> bool {
            self.keepalive_running.load(Ordering::Acquire)
        }
    }
}
