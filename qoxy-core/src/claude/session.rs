//! Claude 单次请求会话句柄（[`ClaudeSession`]）与响应流归还封装（[`ClaudeChatStream`]）

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use async_trait::async_trait;
use futures_util::Stream;
use qoxy_provider as provider;

use super::pool::{ClaudePool, Route, Session as PoolSession, detect_stream};
use crate::session::{ChatSession, Session};

/// 实体 ClaudeChatStream（私有）：包装上游事件流，流结束或 Drop 时把独占的 Claude 会话归还至 [`ClaudePool`]
struct ClaudeChatStream {
    pool: Arc<ClaudePool>,
    inner: provider::ChatStream,
    session: Option<PoolSession>,
    upstream_model: provider::Model,
}

/// 实体 ClaudeSession（私有）：独占单个 Claude 会话，负责首段流路由识别、失效重放与响应流归还绑定
pub(super) struct ClaudeSession {
    pool: Arc<ClaudePool>,
    session: PoolSession,
}

impl ClaudeSession {
    pub(super) fn new(pool: Arc<ClaudePool>, session: PoolSession) -> Self {
        Self { pool, session }
    }
}

#[async_trait]
impl Session for ClaudeSession {
    fn id(&self) -> &str {
        self.session.id()
    }

    async fn stream_chat(self: Box<Self>, req: provider::ChatRequest) -> Result<provider::ChatStream, provider::ProviderError> {
        let upstream_model = req.model.clone();
        let initial_stream = ChatSession::from(&self.session).send(req.clone()).await?;
        match detect_stream(initial_stream).await? {
            Route::Unknown(stream) => {
                tracing::warn!(session_id = %self.session.id(), "claude stream ended without a response id");
                return Ok(Box::pin(ClaudeChatStream::new(stream, self.pool, self.session, upstream_model)));
            }
            Route::Claude(stream) => {
                return Ok(Box::pin(ClaudeChatStream::new(stream, self.pool, self.session, upstream_model)));
            }
            Route::OpenAi(_) => {
                tracing::warn!(session_id = %self.session.id(), "claude session routed to OpenAI; discarding and replaying once");
            }
        }

        let old_id = self.session.id().to_owned();
        let replacement = self.pool.open_claude_session(&upstream_model).await?;
        let replay_stream = ChatSession::from(&replacement).send(req).await?;

        match detect_stream(replay_stream).await? {
            Route::Claude(stream) => {
                tracing::info!(old_session_id = %old_id, new_session_id = %replacement.id(), "replayed request on new claude session");
                Ok(Box::pin(ClaudeChatStream::new(stream, self.pool, replacement, upstream_model)))
            }
            Route::OpenAi(_) => {
                tracing::error!(session_id = %replacement.id(), "claude replay still routed to OpenAI");
                Err(provider::ProviderError::InvalidResponse("claude replay still routed to OpenAI channel".to_string()))
            }
            Route::Unknown(stream) => {
                tracing::warn!(session_id = %replacement.id(), "claude stream ended without a response id");
                Ok(Box::pin(ClaudeChatStream::new(stream, self.pool, replacement, upstream_model)))
            }
        }
    }
}

impl ClaudeChatStream {
    fn new(inner: provider::ChatStream, pool: Arc<ClaudePool>, session: PoolSession, upstream_model: provider::Model) -> Self {
        Self {
            pool,
            inner,
            upstream_model,
            session: Some(session),
        }
    }
}

impl Stream for ClaudeChatStream {
    type Item = Result<provider::ChatEvent, provider::ProviderError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let next = this.inner.as_mut().poll_next(cx);
        if matches!(next, Poll::Ready(None))
            && let Some(session) = this.session.take()
        {
            this.pool.return_session(session, this.upstream_model.clone());
        }
        next
    }
}

impl Drop for ClaudeChatStream {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            self.pool.return_session(session, self.upstream_model.clone());
        }
    }
}
