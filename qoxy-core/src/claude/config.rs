//! Claude 路由与会话池配置值对象

use std::time::Duration;

const DEFAULT_MODEL: &str = "claude";
const DEFAULT_KEEPALIVE_PROMPT: &str = "Reply with 1";

const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(3600);
const DEFAULT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(8 * 60);
const DEFAULT_MAX_RETRIES: usize = 5;
const DEFAULT_RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// 值对象 PoolConfig：空闲会话池配置
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolConfig {
    /// 收不到真实用户请求多久后过期释放（`Duration::ZERO` 表示不过期）
    pub idle_timeout: Duration,
}

/// 值对象 KeepaliveConfig：后台续期与心跳配置
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepaliveConfig {
    /// 心跳使用的最小提示词
    pub prompt: String,
    /// 后台续期间隔（`Duration::ZERO` 表示关闭后台续期）
    pub interval: Duration,
}

/// 值对象 SessionCreateConfig：创建会话的重试配置
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCreateConfig {
    /// 创建 Claude 会话失败时的最大重试次数（总尝试 `1 + max_retries` 次）
    pub max_retries: usize,
    /// 创建会话失败后的重试间隔
    pub retry_interval: Duration,
}

/// 值对象 ClaudeConfig：`qoxy-core` 导出配置（与 YAML `qoder.claude` 一一对应）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeConfig {
    pub model: String,
    pub enabled: bool,

    pub pool: PoolConfig,
    pub keepalive: KeepaliveConfig,
    pub session_create: SessionCreateConfig,
}

impl ClaudeConfig {
    /// 启用且模型名非空时返回去空白后的模型名
    pub fn effective_model_name(&self) -> Option<&str> {
        self.enabled.then(|| self.model.trim()).filter(|s| !s.is_empty())
    }

    /// `keepalive.prompt` 为空时回退 `"Reply with 1"`
    pub fn effective_keepalive_prompt(&self) -> &str {
        let trimmed = self.keepalive.prompt.trim();
        if trimmed.is_empty() { DEFAULT_KEEPALIVE_PROMPT } else { trimmed }
    }
}

impl Default for ClaudeConfig {
    fn default() -> Self {
        Self {
            model: DEFAULT_MODEL.to_owned(),
            enabled: true,
            pool: PoolConfig::default(),
            keepalive: KeepaliveConfig::default(),
            session_create: SessionCreateConfig::default(),
        }
    }
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
        }
    }
}

impl Default for KeepaliveConfig {
    fn default() -> Self {
        Self {
            prompt: DEFAULT_KEEPALIVE_PROMPT.to_owned(),
            interval: DEFAULT_KEEPALIVE_INTERVAL,
        }
    }
}

impl Default for SessionCreateConfig {
    fn default() -> Self {
        Self {
            max_retries: DEFAULT_MAX_RETRIES,
            retry_interval: DEFAULT_RETRY_INTERVAL,
        }
    }
}
