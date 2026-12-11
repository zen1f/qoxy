//! Claude 固定路由与空闲会话池（[`ClaudeConfig`]、[`ClaudeProvider`]）
//!
//! - [`ClaudeProvider`] 同时实现 [`ModelProvider`] 与 [`SessionPool`]（不实现 `ChatProvider`）；
//! - 请求到达时从空闲池取出一个未过期的 Claude 会话独占使用，无空闲会话时按需通过最小探测请求新建；
//! - 私有 `ClaudeSession` 发送真实请求后通过 `detect_stream` 识别路由：
//!   命中 Claude 时由响应流继续独占会话并在流结束或 `Drop` 时归还空闲池；
//!   发现被服务端切到 `resp_*` 时直接丢弃旧会话、新开 Claude 会话并重放一次；
//! - 后台续期按 `keepalive.interval` 取出空闲会话发心跳（仅刷新 `last_heartbeat`，不改 `last_active`），
//!   遇到 `resp_*` 或瞬时失败直接丢弃；空闲超过 `pool.idle_timeout`、认证失效或实例释放时清理并退出。

mod config;
mod pool;
mod session;

use std::sync::Arc;

use async_trait::async_trait;
pub use config::{ClaudeConfig, KeepaliveConfig, PoolConfig, SessionCreateConfig};
use pool::ClaudePool;
use qoxy_provider as provider;
use session::ClaudeSession;

use crate::Error;
use crate::auth::AccountAuth;
use crate::model::{ModelEntry, ModelProvider};
use crate::session::{Session, SessionPool, SessionRequest};

const DEFAULT_BASE_KEY: &str = "ultimate";
const DEFAULT_DISPLAY_NAME: &str = "Claude (via Ultimate)";

/// 聚合根 ClaudeProvider：同时实现 [`ModelProvider`] 与 [`SessionPool`]，不实现 `ChatProvider`
pub struct ClaudeProvider {
    pool: Arc<ClaudePool>,
    source: Arc<dyn ModelProvider>,
}

impl ClaudeProvider {
    pub fn new(config: ClaudeConfig, source: Arc<dyn ModelProvider>, auth: Arc<AccountAuth>, chat: Arc<dyn provider::ChatProvider>) -> Self {
        let pool = ClaudePool::new(config, auth, chat);
        Self { pool, source }
    }

    async fn resolve_entry(&self) -> Result<Option<ModelEntry>, Error> {
        let Some(model_name) = self.pool.config().effective_model_name() else {
            return Ok(None);
        };

        let Some(base) = self.source.resolve(DEFAULT_BASE_KEY).await? else {
            return Ok(None);
        };

        let mut model = base.upstream.clone();
        model.key = model_name.to_owned();
        model.display_name = DEFAULT_DISPLAY_NAME.to_owned();
        Ok(Some(ModelEntry {
            model,
            upstream: base.upstream,
        }))
    }
}

#[async_trait]
impl ModelProvider for ClaudeProvider {
    async fn list(&self) -> Result<Vec<ModelEntry>, Error> {
        Ok(self.resolve_entry().await?.into_iter().collect())
    }

    async fn resolve(&self, requested: &str) -> Result<Option<ModelEntry>, Error> {
        if self.pool.config().effective_model_name() != Some(requested) {
            return Ok(None);
        }
        self.resolve_entry().await
    }
}

#[async_trait]
impl SessionPool for ClaudeProvider {
    fn model(&self) -> Option<&str> {
        self.pool.config().effective_model_name()
    }

    async fn acquire(&self, req: &SessionRequest<'_>) -> Result<Box<dyn Session>, Error> {
        let session = self.pool.acquire(&req.entry.upstream).await?;
        Ok(Box::new(ClaudeSession::new(Arc::clone(&self.pool), session)))
    }
}

impl Drop for ClaudeProvider {
    fn drop(&mut self) {
        self.pool.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use futures_util::{StreamExt, stream};
    use qoxy_provider::{AuthProvider, LoginSession, Model, ModelCatalog, ProviderError};
    use uuid::Uuid;

    use super::*;
    use crate::auth::{AccountRegion, AuthService, AuthState};
    use crate::model::{AliasModelProvider, ModelRegistry, UpstreamModelProvider};

    struct FixedAuthProvider(AuthState);

    #[async_trait]
    impl AuthProvider for FixedAuthProvider {
        async fn state(&self) -> AuthState {
            self.0
        }

        async fn begin_login(&self, _region: AccountRegion) -> Result<Box<dyn LoginSession>, ProviderError> {
            Err(ProviderError::Unauthenticated)
        }

        async fn logout(&self) -> Result<bool, ProviderError> {
            Ok(true)
        }
    }

    struct CountingModelProvider {
        models: Vec<Model>,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl provider::ModelProvider for CountingModelProvider {
        async fn list_models(&self) -> Result<ModelCatalog, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut groups = HashMap::new();
            groups.insert("assistant".to_string(), self.models.clone());
            Ok(ModelCatalog { groups })
        }
    }

    type StreamFactory = Box<dyn Fn(&provider::ChatRequest) -> Result<provider::ChatStream, ProviderError> + Send + Sync>;

    struct ScriptedChatProvider {
        recorded: Mutex<Vec<provider::ChatRequest>>,
        script: Mutex<VecDeque<StreamFactory>>,
    }

    impl ScriptedChatProvider {
        fn new(responses: Vec<Result<Vec<provider::ChatEvent>, ProviderError>>) -> Self {
            let script = responses
                .into_iter()
                .map(|res| -> StreamFactory {
                    Box::new(move |_| match &res {
                        Ok(events) => {
                            let items: Vec<Result<provider::ChatEvent, ProviderError>> = events.clone().into_iter().map(Ok).collect();
                            Ok(Box::pin(stream::iter(items)))
                        }
                        Err(ProviderError::InvalidGrant { detail }) => Err(ProviderError::InvalidGrant { detail: detail.clone() }),
                        Err(other) => Err(ProviderError::Transport(other.to_string())),
                    })
                })
                .collect();
            Self {
                recorded: Mutex::new(Vec::new()),
                script: Mutex::new(script),
            }
        }

        fn recorded(&self) -> Vec<provider::ChatRequest> {
            self.recorded.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl provider::ChatProvider for ScriptedChatProvider {
        async fn stream_chat(&self, req: &provider::ChatRequest) -> Result<provider::ChatStream, ProviderError> {
            self.recorded.lock().unwrap().push(req.clone());
            let next = self.script.lock().unwrap().pop_front().expect("unexpected extra stream_chat call");
            next(req)
        }
    }

    fn ultimate_model() -> Model {
        Model {
            key: "ultimate".to_string(),
            display_name: "Ultimate".to_string(),
            source: "system".to_string(),
            format: "openai".to_string(),
            is_vl: true,
            is_reasoning: true,
            enable: true,
            max_input_tokens: Some(1_000_000),
            default_context_window: Some(200_000),
            supported_reasoning_efforts: vec!["low".to_string(), "high".to_string()],
            default_reasoning_effort: Some("high".to_string()),
            ..Model::default()
        }
    }

    fn fast_model() -> Model {
        Model {
            key: "fast".to_string(),
            display_name: "Fast".to_string(),
            enable: true,
            ..Model::default()
        }
    }

    fn claude_events(content: &str) -> Result<Vec<provider::ChatEvent>, ProviderError> {
        Ok(vec![
            provider::ChatEvent::ResponseId(Uuid::new_v4().to_string()),
            provider::ChatEvent::ContentDelta(content.to_string()),
            provider::ChatEvent::Finish("stop".to_string()),
            provider::ChatEvent::Done,
        ])
    }

    fn openai_events(content: &str) -> Result<Vec<provider::ChatEvent>, ProviderError> {
        Ok(vec![
            provider::ChatEvent::ResponseId("resp_openai_001".to_string()),
            provider::ChatEvent::ContentDelta(content.to_string()),
            provider::ChatEvent::Finish("stop".to_string()),
            provider::ChatEvent::Done,
        ])
    }

    fn claude_entry() -> ModelEntry {
        let upstream = ultimate_model();
        let mut model = upstream.clone();
        model.key = "claude".to_string();
        model.display_name = "Claude (via Ultimate)".to_string();
        ModelEntry { model, upstream }
    }

    fn user_chat_req(text: &str) -> provider::ChatRequest {
        provider::ChatRequest {
            model: ultimate_model(),
            tools: Vec::new(),
            messages: vec![provider::ChatMessage::User {
                content: provider::ChatContent::Text(text.to_string()),
            }],
            parameters: provider::ChatParameters::default(),
            session_id: String::new(),
        }
    }

    #[tokio::test]
    async fn test_model_registry_integrates_alias_upstream_and_claude_with_single_fetch() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);
        let stub_catalog = Arc::new(CountingModelProvider {
            models: vec![ultimate_model(), fast_model()],
            calls: AtomicUsize::new(0),
        });
        let upstream = Arc::new(UpstreamModelProvider::new(stub_catalog.clone(), Arc::clone(&auth)));
        let chat: Arc<dyn provider::ChatProvider> = Arc::new(ScriptedChatProvider::new(vec![]));
        let claude = Arc::new(ClaudeProvider::new(ClaudeConfig::default(), Arc::clone(&upstream) as _, Arc::clone(&auth), chat));

        let base_models: Vec<Arc<dyn ModelProvider>> = vec![Arc::clone(&upstream) as _, Arc::clone(&claude) as _];
        let mut aliases = HashMap::new();
        aliases.insert("my-claude".to_string(), "claude".to_string());
        let alias_provider: Arc<dyn ModelProvider> = Arc::new(AliasModelProvider::new(aliases, base_models.clone()));

        let mut providers = vec![alias_provider];
        providers.extend(base_models);
        let registry = ModelRegistry::new(providers);

        let listed = registry.list_models().await.unwrap();
        let keys: Vec<&str> = listed.iter().map(|m| m.key.as_str()).collect();
        assert_eq!(keys, vec!["claude", "fast", "ultimate"]);
        assert_eq!(stub_catalog.calls.load(Ordering::SeqCst), 1);

        let direct = registry.resolve("claude").await.unwrap();
        assert_eq!(direct.model.key, "claude");
        assert_eq!(direct.upstream.key, "ultimate");

        let via_alias = registry.resolve("my-claude").await.unwrap();
        assert_eq!(via_alias.model.key, "claude");
        assert_eq!(via_alias.upstream.key, "ultimate");
        assert_eq!(stub_catalog.calls.load(Ordering::SeqCst), 1);

        let without_ult_catalog = Arc::new(CountingModelProvider {
            models: vec![fast_model()],
            calls: AtomicUsize::new(0),
        });
        let upstream2 = Arc::new(UpstreamModelProvider::new(without_ult_catalog, Arc::clone(&auth)));
        let chat2: Arc<dyn provider::ChatProvider> = Arc::new(ScriptedChatProvider::new(vec![]));
        let claude2 = Arc::new(ClaudeProvider::new(ClaudeConfig::default(), Arc::clone(&upstream2) as _, auth, chat2));
        let registry2 = ModelRegistry::new(vec![upstream2, claude2]);

        let listed2 = registry2.list_models().await.unwrap();
        let keys2: Vec<&str> = listed2.iter().map(|m| m.key.as_str()).collect();
        assert_eq!(keys2, vec!["fast"]);
        assert!(registry2.resolve("claude").await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn test_cold_start_retries_with_small_prompt_and_fails_after_max_retries() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);
        let catalog = Arc::new(CountingModelProvider {
            models: vec![ultimate_model()],
            calls: AtomicUsize::new(0),
        });
        let upstream: Arc<dyn ModelProvider> = Arc::new(UpstreamModelProvider::new(catalog, Arc::clone(&auth)));

        let chat = Arc::new(ScriptedChatProvider::new(vec![openai_events("gpt-1"), openai_events("gpt-2"), claude_events("1"), claude_events("real answer")]));

        let mut cfg = ClaudeConfig::default();
        cfg.keepalive.interval = Duration::ZERO;
        cfg.session_create.max_retries = 3;
        cfg.session_create.retry_interval = Duration::from_secs(3);

        let claude = ClaudeProvider::new(cfg, Arc::clone(&upstream), Arc::clone(&auth), chat.clone());
        let entry = claude_entry();
        let session_req = SessionRequest {
            entry: &entry,
            messages: &[],
            conversation_key: None,
        };

        let session = claude.acquire(&session_req).await.unwrap();
        let mut stream = session.stream_chat(user_chat_req("huge user prompt")).await.unwrap();
        let mut content = String::new();
        while let Some(ev) = stream.next().await {
            if let provider::ChatEvent::ContentDelta(t) = ev.unwrap() {
                content.push_str(&t);
            }
        }
        assert_eq!(content, "real answer");

        let recorded = chat.recorded();
        assert_eq!(recorded.len(), 4);
        for heartbeat in &recorded[..3] {
            assert_eq!(heartbeat.parameters.max_tokens, Some(16));
            assert_eq!(heartbeat.parameters.reasoning_effort.as_deref(), Some("low"));
            assert!(matches!(
                &heartbeat.messages[0],
                provider::ChatMessage::User { content: provider::ChatContent::Text(t) } if t == "Reply with 1"
            ));
        }
        assert_eq!(recorded[3].session_id, recorded[2].session_id);

        let chat_fail = Arc::new(ScriptedChatProvider::new(vec![openai_events("gpt-1"), openai_events("gpt-2")]));
        let mut cfg_fail = ClaudeConfig::default();
        cfg_fail.keepalive.interval = Duration::ZERO;
        cfg_fail.session_create.max_retries = 1;
        cfg_fail.session_create.retry_interval = Duration::from_secs(2);
        let claude_fail = ClaudeProvider::new(cfg_fail, upstream, auth, chat_fail);
        assert!(claude_fail.acquire(&session_req).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn test_concurrent_acquire_uses_distinct_sessions_and_reuses_after_stream_finishes() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);
        let catalog = Arc::new(CountingModelProvider {
            models: vec![ultimate_model()],
            calls: AtomicUsize::new(0),
        });
        let upstream: Arc<dyn ModelProvider> = Arc::new(UpstreamModelProvider::new(catalog, Arc::clone(&auth)));
        let chat = Arc::new(ScriptedChatProvider::new(vec![
            claude_events("p1"),
            claude_events("p2"),
            claude_events("r1"),
            claude_events("r2"),
            claude_events("r3"),
            claude_events("r4"),
        ]));

        let mut cfg = ClaudeConfig::default();
        cfg.keepalive.interval = Duration::ZERO;

        let claude = ClaudeProvider::new(cfg, upstream, auth, chat.clone());
        let entry = claude_entry();
        let req = SessionRequest {
            entry: &entry,
            messages: &[],
            conversation_key: None,
        };

        // 并发借出两条会话：尚未归还前各自获得不同 session_id
        let s1 = claude.acquire(&req).await.unwrap();
        let s2 = claude.acquire(&req).await.unwrap();
        assert_ne!(s1.id(), s2.id());
        assert!(claude.pool.idle_session_ids().is_empty());

        let mut st1 = s1.stream_chat(user_chat_req("hi-1")).await.unwrap();
        let mut st2 = s2.stream_chat(user_chat_req("hi-2")).await.unwrap();
        // 流未消费完前仍不归还空闲池
        assert!(claude.pool.idle_session_ids().is_empty());

        while st1.next().await.is_some() {}
        while st2.next().await.is_some() {}
        assert_eq!(claude.pool.idle_session_ids().len(), 2);

        // 归还后继续发起两次请求：直接复用空闲会话，不再发探测请求
        let s3 = claude.acquire(&req).await.unwrap();
        let s4 = claude.acquire(&req).await.unwrap();
        let mut st3 = s3.stream_chat(user_chat_req("hi-3")).await.unwrap();
        while st3.next().await.is_some() {}
        let mut st4 = s4.stream_chat(user_chat_req("hi-4")).await.unwrap();
        while st4.next().await.is_some() {}

        let recorded = chat.recorded();
        assert_eq!(recorded.len(), 6);
        let id1 = &recorded[0].session_id;
        let id2 = &recorded[1].session_id;
        assert_ne!(id1, id2);
        assert_eq!(&recorded[4].session_id, id2);
        assert_eq!(&recorded[5].session_id, id1);
    }

    #[tokio::test(start_paused = true)]
    async fn test_claude_session_discards_and_replays_once_on_openai_response() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);
        let catalog = Arc::new(CountingModelProvider {
            models: vec![ultimate_model()],
            calls: AtomicUsize::new(0),
        });
        let upstream: Arc<dyn ModelProvider> = Arc::new(UpstreamModelProvider::new(catalog, Arc::clone(&auth)));
        let chat = Arc::new(ScriptedChatProvider::new(vec![
            claude_events("init"),
            openai_events("wrong-gpt-output"),
            claude_events("replacement"),
            claude_events("true-claude-output"),
        ]));

        let mut cfg = ClaudeConfig::default();
        cfg.keepalive.interval = Duration::ZERO;
        let claude = ClaudeProvider::new(cfg, upstream, auth, chat.clone());
        let entry = claude_entry();
        let req = SessionRequest {
            entry: &entry,
            messages: &[],
            conversation_key: None,
        };

        let session = claude.acquire(&req).await.unwrap();
        let mut st = session.stream_chat(user_chat_req("real question")).await.unwrap();
        let mut out = String::new();
        while let Some(ev) = st.next().await {
            if let provider::ChatEvent::ContentDelta(t) = ev.unwrap() {
                out.push_str(&t);
            }
        }
        assert_eq!(out, "true-claude-output");

        let recorded = chat.recorded();
        assert_eq!(recorded.len(), 4);
        assert_ne!(recorded[0].session_id, recorded[2].session_id);
        assert_eq!(recorded[3].session_id, recorded[2].session_id);
        assert_eq!(claude.pool.idle_session_ids(), vec![recorded[2].session_id.clone()]);
    }

    #[tokio::test(start_paused = true)]
    async fn test_keepalive_refreshes_heartbeat_only_and_expires_idle_session() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);
        let catalog = Arc::new(CountingModelProvider {
            models: vec![ultimate_model()],
            calls: AtomicUsize::new(0),
        });
        let upstream: Arc<dyn ModelProvider> = Arc::new(UpstreamModelProvider::new(catalog, Arc::clone(&auth)));
        let chat = Arc::new(ScriptedChatProvider::new(vec![
            claude_events("init"),
            claude_events("answer"),
            claude_events("heartbeat-1"),
            claude_events("heartbeat-2"),
        ]));

        let mut cfg = ClaudeConfig::default();
        cfg.pool.idle_timeout = Duration::from_secs(300);
        cfg.keepalive.interval = Duration::from_secs(120);

        let claude = ClaudeProvider::new(cfg, upstream, auth, chat.clone());
        let entry = claude_entry();
        let req = SessionRequest {
            entry: &entry,
            messages: &[],
            conversation_key: None,
        };

        let s = claude.acquire(&req).await.unwrap();
        let mut st = s.stream_chat(user_chat_req("hi")).await.unwrap();
        // 正在流式传输期间不在空闲池，也不会触发心跳
        tokio::time::advance(Duration::from_secs(150)).await;
        tokio::task::yield_now().await;
        assert_eq!(chat.recorded().len(), 2);

        while st.next().await.is_some() {}
        let initial_id = claude.pool.idle_session_ids()[0].clone();

        // 第一次心跳成功：仅更新 last_heartbeat，不改 last_active
        tokio::time::advance(Duration::from_secs(121)).await;
        tokio::task::yield_now().await;
        assert_eq!(chat.recorded().len(), 3);
        assert_eq!(claude.pool.idle_session_ids(), vec![initial_id.clone()]);

        // 第二次心跳成功：距用户活跃已 242s，仍未超过 300s idle_timeout
        tokio::time::advance(Duration::from_secs(121)).await;
        tokio::task::yield_now().await;
        assert_eq!(chat.recorded().len(), 4);
        assert_eq!(claude.pool.idle_session_ids(), vec![initial_id]);

        // 到达 300s idle_timeout（虽刚在 60s 前心跳成功）：按 last_active 过期驱逐并停止续期
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert!(claude.pool.idle_session_ids().is_empty());
        assert!(!claude.pool.is_keepalive_running());
    }

    #[tokio::test(start_paused = true)]
    async fn test_keepalive_discards_on_openai_and_transient_without_replacing() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);
        let catalog = Arc::new(CountingModelProvider {
            models: vec![ultimate_model()],
            calls: AtomicUsize::new(0),
        });
        let upstream: Arc<dyn ModelProvider> = Arc::new(UpstreamModelProvider::new(catalog, Arc::clone(&auth)));
        let chat = Arc::new(ScriptedChatProvider::new(vec![
            claude_events("init-1"),
            claude_events("ans-1"),
            openai_events("evicted-by-server"),
            claude_events("init-2"),
            claude_events("ans-2"),
            Err(ProviderError::Transport("network blip".to_string())),
        ]));

        let mut cfg = ClaudeConfig::default();
        cfg.pool.idle_timeout = Duration::from_secs(600);
        cfg.keepalive.interval = Duration::from_secs(120);

        let claude = ClaudeProvider::new(cfg, upstream, auth, chat.clone());
        let entry = claude_entry();
        let req = SessionRequest {
            entry: &entry,
            messages: &[],
            conversation_key: None,
        };

        let s1 = claude.acquire(&req).await.unwrap();
        let mut st1 = s1.stream_chat(user_chat_req("q1")).await.unwrap();
        while st1.next().await.is_some() {}
        let first_id = claude.pool.idle_session_ids()[0].clone();

        // 心跳收到 OpenAI：直接丢弃、不在后台补建，池空后停止续期
        tokio::time::advance(Duration::from_secs(121)).await;
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert_eq!(chat.recorded().len(), 3);
        assert!(claude.pool.idle_session_ids().is_empty());
        assert!(!claude.pool.is_keepalive_running());

        // 下次用户请求按需创建新会话，流结束归还后重新启动续期
        let s2 = claude.acquire(&req).await.unwrap();
        let mut st2 = s2.stream_chat(user_chat_req("q2")).await.unwrap();
        while st2.next().await.is_some() {}
        let second_id = claude.pool.idle_session_ids()[0].clone();
        assert_ne!(second_id, first_id);
        assert!(claude.pool.is_keepalive_running());

        // 心跳遇到瞬时错误：直接丢弃，池空后停止续期
        tokio::time::advance(Duration::from_secs(121)).await;
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert_eq!(chat.recorded().len(), 6);
        assert!(claude.pool.idle_session_ids().is_empty());
        assert!(!claude.pool.is_keepalive_running());
    }

    #[tokio::test(start_paused = true)]
    async fn test_keepalive_stops_on_logout_and_drop() {
        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);
        let catalog = Arc::new(CountingModelProvider {
            models: vec![ultimate_model()],
            calls: AtomicUsize::new(0),
        });
        let upstream: Arc<dyn ModelProvider> = Arc::new(UpstreamModelProvider::new(catalog, Arc::clone(&auth)));
        let chat = Arc::new(ScriptedChatProvider::new(vec![claude_events("init"), claude_events("ans")]));

        let claude = ClaudeProvider::new(ClaudeConfig::default(), Arc::clone(&upstream), Arc::clone(&auth), chat);
        let entry = claude_entry();
        let req = SessionRequest {
            entry: &entry,
            messages: &[],
            conversation_key: None,
        };
        let s = claude.acquire(&req).await.unwrap();
        let mut st = s.stream_chat(user_chat_req("hi")).await.unwrap();
        while st.next().await.is_some() {}
        assert!(claude.pool.is_keepalive_running());

        let _ = auth.logout().await.unwrap();
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert!(claude.pool.idle_session_ids().is_empty());
        assert!(!claude.pool.is_keepalive_running());

        // Drop 取消心跳
        let auth2 = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);
        let chat2 = Arc::new(ScriptedChatProvider::new(vec![claude_events("init"), claude_events("ans")]));
        let claude2 = ClaudeProvider::new(ClaudeConfig::default(), upstream, auth2, chat2);
        let s2 = claude2.acquire(&req).await.unwrap();
        let mut st2 = s2.stream_chat(user_chat_req("hi")).await.unwrap();
        while st2.next().await.is_some() {}
        let pool2 = Arc::clone(&claude2.pool);
        drop(claude2);
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert!(!pool2.is_keepalive_running());
    }

    #[tokio::test(start_paused = true)]
    async fn test_heartbeat_drains_claude_stream_and_retries_on_midstream_error() {
        use std::sync::atomic::AtomicBool;

        let auth = Arc::new(AccountAuth::new(Arc::new(FixedAuthProvider(AuthState::Authenticated { region: AccountRegion::Intl }))).await);
        let catalog = Arc::new(CountingModelProvider {
            models: vec![ultimate_model()],
            calls: AtomicUsize::new(0),
        });
        let upstream: Arc<dyn ModelProvider> = Arc::new(UpstreamModelProvider::new(catalog, Arc::clone(&auth)));

        let drained = Arc::new(AtomicBool::new(false));
        let drained_flag = Arc::clone(&drained);

        let err_probe: StreamFactory = Box::new(|_| {
            let items: Vec<Result<provider::ChatEvent, ProviderError>> = vec![
                Ok(provider::ChatEvent::ResponseId(Uuid::new_v4().to_string())),
                Ok(provider::ChatEvent::Error {
                    code: "500".to_string(),
                    message: "upstream failed".to_string(),
                }),
                Ok(provider::ChatEvent::Done),
            ];
            Ok(Box::pin(stream::iter(items)))
        });
        let ok_probe: StreamFactory = Box::new(move |_| {
            let flag = Arc::clone(&drained_flag);
            let items: Vec<Result<provider::ChatEvent, ProviderError>> = vec![
                Ok(provider::ChatEvent::ResponseId(Uuid::new_v4().to_string())),
                Ok(provider::ChatEvent::ContentDelta("1".to_string())),
                Ok(provider::ChatEvent::Finish("stop".to_string())),
                Ok(provider::ChatEvent::Done),
            ];
            let s = stream::iter(items).inspect(move |ev| {
                if matches!(ev, Ok(provider::ChatEvent::Done)) {
                    flag.store(true, Ordering::SeqCst);
                }
            });
            Ok(Box::pin(s))
        });

        let chat = Arc::new(ScriptedChatProvider {
            recorded: Mutex::new(Vec::new()),
            script: Mutex::new(VecDeque::from([err_probe, ok_probe])),
        });

        let mut cfg = ClaudeConfig::default();
        cfg.keepalive.interval = Duration::ZERO;
        cfg.session_create.max_retries = 2;
        cfg.session_create.retry_interval = Duration::ZERO;

        let claude = ClaudeProvider::new(cfg, upstream, auth, chat.clone());
        let entry = claude_entry();
        let req = SessionRequest {
            entry: &entry,
            messages: &[],
            conversation_key: None,
        };

        let _session = claude.acquire(&req).await.unwrap();
        assert!(drained.load(Ordering::SeqCst));
        assert_eq!(chat.recorded().len(), 2);
    }
}
