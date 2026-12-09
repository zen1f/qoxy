//! 会话域：单次请求会话句柄（[`Session`]）、受管会话池（[`SessionPool`]）、基础对话会话（[`ChatSession`]）、
//! 粘性会话兜底池（[`ChatSessionPool`]）与按模型键分发路由器（[`SessionRouter`]）
//!
//! 兜底池 [`ChatSessionPool`] 为无状态 OpenAI 多轮请求分配并维持稳定的上游 `session_id`：
//! 1. 请求显式携带对话键（OpenAI `prompt_cache_key` 翻译而来，结合 `model_key` 派生确定性 UUID v5）；
//! 2. `sticky == true` 时基于系统/开发者提示词 + 首条用户消息 + 目标 `model_key` 派生确定性 UUID v5；
//! 3. `sticky == false` 时每次生成新的 UUID v4。

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use qoxy_provider as provider;
use uuid::Uuid;

use crate::Error;
use crate::model::ModelEntry;

// Qoxy 会话指纹固定 UUID v5 命名空间
const SESSION_UUID_NAMESPACE: Uuid = Uuid::from_bytes([0x71, 0x6f, 0x78, 0x79, 0x2d, 0x73, 0x65, 0x73, 0x73, 0x69, 0x6f, 0x6e, 0x2d, 0x76, 0x31, 0x00]);

/// 值对象 SessionRequest：向会话池申请 [`Session`] 时的请求上下文
pub struct SessionRequest<'a> {
    pub entry: &'a ModelEntry,
    pub messages: &'a [provider::ChatMessage],
    pub conversation_key: Option<&'a str>,
}

/// 契约 Session：单次请求的会话句柄，消费自身发起推理流
#[async_trait]
pub trait Session: Send {
    fn id(&self) -> &str;

    async fn stream_chat(self: Box<Self>, req: provider::ChatRequest) -> Result<provider::ChatStream, provider::ProviderError>;
}

/// 契约 SessionPool：受管会话池接口
#[async_trait]
pub trait SessionPool: Send + Sync {
    /// 绑定的对外模型 key；`None` 表示兜底池（[`ChatSessionPool`]）
    fn model(&self) -> Option<&str>;

    async fn acquire(&self, req: &SessionRequest<'_>) -> Result<Box<dyn Session>, Error>;
}

/// 实体 ChatSession：基础对话会话，直接实现 [`Session`]，也可作为装饰型 [`Session`]（如 `ClaudeSession`）的 `inner`
pub struct ChatSession {
    id: String,
    chat: Arc<dyn provider::ChatProvider>,
}

/// 聚合根 ChatSessionPool：实现 [`SessionPool`]（`model()` 返回 `None`），零 `auth` 依赖
pub struct ChatSessionPool {
    sticky: bool,

    chat: Arc<dyn provider::ChatProvider>,
}

/// 聚合根 SessionRouter：按 `entry.model.key` O(1) 路由到专属池，未命中走 `fallback`（[`ChatSessionPool`]）
pub struct SessionRouter {
    pools: HashMap<String, Arc<dyn SessionPool>>,
    fallback: Arc<dyn SessionPool>,
}

impl SessionRouter {
    pub fn new(fallback: Arc<dyn SessionPool>, pools: Vec<Arc<dyn SessionPool>>) -> Self {
        let mut by_model = HashMap::with_capacity(pools.len());
        for pool in pools {
            if let Some(model) = pool.model() {
                by_model.insert(model.to_owned(), pool);
            }
        }
        Self { fallback, pools: by_model }
    }

    pub(crate) async fn acquire(&self, req: &SessionRequest<'_>) -> Result<Box<dyn Session>, Error> {
        let pool = self.pools.get(&req.entry.model.key).unwrap_or(&self.fallback);
        pool.acquire(req).await
    }
}

impl ChatSessionPool {
    pub fn new(sticky: bool, chat: Arc<dyn provider::ChatProvider>) -> Self {
        Self { chat, sticky }
    }

    fn resolve_session_id(&self, conversation_key: Option<&str>, messages: &[provider::ChatMessage], model_key: &str) -> String {
        if let Some(key) = conversation_key.map(str::trim).filter(|s| !s.is_empty()) {
            return derive_affinity_uuid(key, model_key).to_string();
        }

        if !self.sticky {
            return Uuid::new_v4().to_string();
        }

        derive_conversation_uuid(messages, model_key).to_string()
    }
}

#[async_trait]
impl SessionPool for ChatSessionPool {
    fn model(&self) -> Option<&str> {
        None
    }

    async fn acquire(&self, req: &SessionRequest<'_>) -> Result<Box<dyn Session>, Error> {
        let id = self.resolve_session_id(req.conversation_key, req.messages, &req.entry.model.key);
        Ok(Box::new(ChatSession::new(id, Arc::clone(&self.chat))))
    }
}

impl ChatSession {
    pub fn new(id: impl Into<String>, chat: Arc<dyn provider::ChatProvider>) -> Self {
        Self { id: id.into(), chat }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn with_id(&self, id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            chat: Arc::clone(&self.chat),
        }
    }

    pub async fn send(&self, mut req: provider::ChatRequest) -> Result<provider::ChatStream, provider::ProviderError> {
        req.session_id.clone_from(&self.id);
        self.chat.stream_chat(&req).await
    }
}

#[async_trait]
impl Session for ChatSession {
    fn id(&self) -> &str {
        &self.id
    }

    async fn stream_chat(self: Box<Self>, req: provider::ChatRequest) -> Result<provider::ChatStream, provider::ProviderError> {
        self.send(req).await
    }
}

fn derive_affinity_uuid(affinity_key: &str, model_key: &str) -> Uuid {
    let mut seed = Vec::with_capacity(affinity_key.len() + model_key.len() + 16);
    seed.extend_from_slice(b"affinity:");
    seed.extend_from_slice(model_key.as_bytes());
    seed.push(0);
    seed.extend_from_slice(affinity_key.as_bytes());
    Uuid::new_v5(&SESSION_UUID_NAMESPACE, &seed)
}

fn derive_conversation_uuid(messages: &[provider::ChatMessage], model_key: &str) -> Uuid {
    let mut anchor = Vec::with_capacity(256);
    anchor.extend_from_slice(b"model:");
    anchor.extend_from_slice(model_key.as_bytes());
    anchor.push(0);

    for msg in messages {
        match msg {
            provider::ChatMessage::System { content } => {
                anchor.extend_from_slice(b"sys:");
                anchor.extend_from_slice(content.as_bytes());
                anchor.push(0);
            }
            provider::ChatMessage::Developer { content } => {
                anchor.extend_from_slice(b"dev:");
                anchor.extend_from_slice(content.as_bytes());
                anchor.push(0);
            }
            _ => {}
        }
    }

    if let Some(first_user) = messages.iter().find_map(|msg| match msg {
        provider::ChatMessage::User { content } => Some(content.as_text()),
        _ => None,
    }) {
        anchor.extend_from_slice(b"u0:");
        anchor.extend_from_slice(first_user.as_bytes());
    }

    Uuid::new_v5(&SESSION_UUID_NAMESPACE, &anchor)
}

#[cfg(test)]
mod tests {
    use qoxy_provider::ChatContent;

    use super::*;

    struct NoopChatProvider;

    #[async_trait]
    impl provider::ChatProvider for NoopChatProvider {
        async fn stream_chat(&self, _req: &provider::ChatRequest) -> Result<provider::ChatStream, provider::ProviderError> {
            Ok(Box::pin(futures_util::stream::empty()))
        }
    }

    fn user_msg(text: &str) -> provider::ChatMessage {
        provider::ChatMessage::User {
            content: ChatContent::Text(text.to_string()),
        }
    }

    fn system_msg(text: &str) -> provider::ChatMessage {
        provider::ChatMessage::System { content: text.to_string() }
    }

    #[test]
    fn test_prompt_cache_key_takes_priority_and_isolates_models() {
        let pool = ChatSessionPool::new(false, Arc::new(NoopChatProvider));
        let s1 = pool.resolve_session_id(Some("cache-key-42"), &[user_msg("a")], "ultimate");
        let s2 = pool.resolve_session_id(Some("cache-key-42"), &[user_msg("completely different")], "ultimate");
        let s_fast = pool.resolve_session_id(Some("cache-key-42"), &[user_msg("a")], "fast");

        assert!(Uuid::parse_str(&s1).is_ok());
        assert_eq!(s1, s2);
        assert_ne!(s1, s_fast);
    }

    #[test]
    fn test_sticky_reuses_same_id_across_turns_and_isolates_models() {
        let pool = ChatSessionPool::new(true, Arc::new(NoopChatProvider));

        let turn1 = vec![system_msg("be helpful"), user_msg("first question")];
        let turn2 = vec![
            system_msg("be helpful"),
            user_msg("first question"),
            provider::ChatMessage::Assistant {
                content: Some(ChatContent::Text("answer".to_string())),
                reasoning_content: None,
                reasoning_signature: None,
                reasoning_item: None,
                tool_calls: vec![],
            },
            user_msg("follow-up"),
        ];

        let s1 = pool.resolve_session_id(None, &turn1, "ultimate");
        let s2 = pool.resolve_session_id(None, &turn2, "ultimate");
        let s_fast = pool.resolve_session_id(None, &turn1, "fast");

        assert_eq!(s1, s2);
        assert_ne!(s1, s_fast);
    }

    #[test]
    fn test_non_sticky_generates_unique_ids() {
        let pool = ChatSessionPool::new(false, Arc::new(NoopChatProvider));
        let msgs = vec![user_msg("hi")];

        let a = pool.resolve_session_id(None, &msgs, "ultimate");
        let b = pool.resolve_session_id(None, &msgs, "ultimate");
        assert_ne!(a, b);
    }
}
