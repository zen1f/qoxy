//! 通信错误值对象（[`Error`]）、私有协议报文与帧通道（[`FrameChannel`]）

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

use interprocess::local_socket::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::{Model, ModelPromotion};
use crate::settings::AppSettings;

/// 值对象 Error：配置窗口跨进程通信错误
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("通信地址格式无效: {0}")]
    InvalidAddr(String),
    #[error("通信令牌认证失败")]
    Unauthorized,
    #[error("对端通信通道已关闭")]
    ConnectionClosed,
    #[error("收到意外的响应类型")]
    UnexpectedResponse,
    #[error("本地套接字读写失败: {0}")]
    Transport(#[from] std::io::Error),
    #[error("通信报文编解码失败: {0}")]
    Codec(#[from] serde_json::Error),
    #[error("{0}")]
    Remote(String),
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ModelPromotionRecord {
    active: bool,
    badge: Option<String>,
    window_end: Option<String>,
    description: Option<String>,
    window_start: Option<String>,

    discount_factor: Option<f64>,
    before_price_factor: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct ModelRecord {
    key: String,
    display_name: String,

    #[serde(default)]
    is_free: bool,
    #[serde(default)]
    price_factor: Option<f64>,
    #[serde(default)]
    original_price_factor: Option<f64>,
    #[serde(default)]
    promotion: Option<ModelPromotionRecord>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct PoolRecord {
    #[serde(with = "humantime_serde")]
    idle_timeout: Duration,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct KeepaliveRecord {
    prompt: String,
    #[serde(with = "humantime_serde")]
    interval: Duration,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct SessionCreateRecord {
    max_retries: usize,
    #[serde(with = "humantime_serde")]
    retry_interval: Duration,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ClaudeRecord {
    model: String,
    enabled: bool,

    pool: PoolRecord,
    keepalive: KeepaliveRecord,
    session_create: SessionCreateRecord,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct SettingsRecord {
    addr: String,
    api_key: String,
    timeout_seconds: u64,

    sticky: bool,
    debug_enabled: bool,
    #[serde(default = "default_true")]
    auto_check_update: bool,
    report_turn_completion: bool,

    #[serde(default)]
    claude: ClaudeRecord,
    profile_dir: String,
    model_aliases: BTreeMap<String, String>,
    debug_output_dir: String,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub(super) enum Request {
    Authenticate { token: String },
    LoadSettings,
    SaveSettings { settings: SettingsRecord },
    OpenConfigFile,
    ListModels,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub(super) enum Response {
    Authenticated,
    Settings { settings: SettingsRecord },
    Accepted,
    Models { models: Vec<ModelRecord> },
    Error { message: String },
}

/// 私有实体 FrameChannel：封装单条本地套接字连接的单行 JSON 帧收发
pub(super) struct FrameChannel {
    io: BufReader<LocalSocketStream>,
}

impl FrameChannel {
    pub(super) fn new(conn: LocalSocketStream) -> Self {
        Self { io: BufReader::new(conn) }
    }

    pub(super) fn send<T: Serialize>(&mut self, message: &T) -> Result<(), Error> {
        let encoded = serde_json::to_string(message)?;
        let writer = self.io.get_mut();
        writeln!(writer, "{encoded}")?;
        writer.flush()?;
        Ok(())
    }

    pub(super) fn recv<T: DeserializeOwned>(&mut self) -> Result<Option<T>, Error> {
        let mut line = String::new();
        loop {
            line.clear();
            let bytes = self.io.read_line(&mut line)?;
            if bytes == 0 {
                return Ok(None);
            }

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let message = serde_json::from_str(trimmed)?;
            return Ok(Some(message));
        }
    }
}

impl Default for ClaudeRecord {
    fn default() -> Self {
        let defaults = qoxy_core::ClaudeConfig::default();
        Self {
            model: defaults.model,
            enabled: defaults.enabled,
            pool: PoolRecord::default(),
            keepalive: KeepaliveRecord::default(),
            session_create: SessionCreateRecord::default(),
        }
    }
}

impl Default for PoolRecord {
    fn default() -> Self {
        let defaults = qoxy_core::PoolConfig::default();
        Self {
            idle_timeout: defaults.idle_timeout,
        }
    }
}

impl Default for KeepaliveRecord {
    fn default() -> Self {
        let defaults = qoxy_core::KeepaliveConfig::default();
        Self {
            prompt: defaults.prompt,
            interval: defaults.interval,
        }
    }
}

impl Default for SessionCreateRecord {
    fn default() -> Self {
        let defaults = qoxy_core::SessionCreateConfig::default();
        Self {
            max_retries: defaults.max_retries,
            retry_interval: defaults.retry_interval,
        }
    }
}

impl From<Model> for ModelRecord {
    fn from(model: Model) -> Self {
        let promotion = model.promotion.map(ModelPromotionRecord::from);
        Self {
            promotion,
            key: model.key,
            display_name: model.display_name,
            is_free: model.is_free,
            price_factor: model.price_factor,
            original_price_factor: model.original_price_factor,
        }
    }
}

impl From<ModelRecord> for Model {
    fn from(record: ModelRecord) -> Self {
        let promotion = record.promotion.map(ModelPromotion::from);
        Self {
            promotion,
            key: record.key,
            display_name: record.display_name,
            is_free: record.is_free,
            price_factor: record.price_factor,
            original_price_factor: record.original_price_factor,
        }
    }
}

impl From<ModelPromotion> for ModelPromotionRecord {
    fn from(promo: ModelPromotion) -> Self {
        Self {
            active: promo.active,
            badge: promo.badge,
            window_end: promo.window_end,
            description: promo.description,
            window_start: promo.window_start,
            discount_factor: promo.discount_factor,
            before_price_factor: promo.before_price_factor,
        }
    }
}

impl From<ModelPromotionRecord> for ModelPromotion {
    fn from(record: ModelPromotionRecord) -> Self {
        Self {
            active: record.active,
            badge: record.badge,
            window_end: record.window_end,
            description: record.description,
            window_start: record.window_start,
            discount_factor: record.discount_factor,
            before_price_factor: record.before_price_factor,
        }
    }
}

impl From<qoxy_core::ClaudeConfig> for ClaudeRecord {
    fn from(cfg: qoxy_core::ClaudeConfig) -> Self {
        Self {
            model: cfg.model,
            enabled: cfg.enabled,
            pool: PoolRecord {
                idle_timeout: cfg.pool.idle_timeout,
            },
            keepalive: KeepaliveRecord {
                prompt: cfg.keepalive.prompt,
                interval: cfg.keepalive.interval,
            },
            session_create: SessionCreateRecord {
                max_retries: cfg.session_create.max_retries,
                retry_interval: cfg.session_create.retry_interval,
            },
        }
    }
}

impl From<ClaudeRecord> for qoxy_core::ClaudeConfig {
    fn from(record: ClaudeRecord) -> Self {
        Self {
            model: record.model,
            enabled: record.enabled,
            pool: qoxy_core::PoolConfig {
                idle_timeout: record.pool.idle_timeout,
            },
            keepalive: qoxy_core::KeepaliveConfig {
                prompt: record.keepalive.prompt,
                interval: record.keepalive.interval,
            },
            session_create: qoxy_core::SessionCreateConfig {
                max_retries: record.session_create.max_retries,
                retry_interval: record.session_create.retry_interval,
            },
        }
    }
}

impl From<AppSettings> for SettingsRecord {
    fn from(settings: AppSettings) -> Self {
        Self {
            addr: settings.addr,
            api_key: settings.api_key,
            timeout_seconds: settings.timeout_seconds,

            sticky: settings.sticky,
            debug_enabled: settings.debug_enabled,
            auto_check_update: settings.auto_check_update,
            report_turn_completion: settings.report_turn_completion,

            claude: ClaudeRecord::from(settings.claude),
            profile_dir: settings.profile_dir,
            model_aliases: settings.model_aliases,
            debug_output_dir: settings.debug_output_dir,
        }
    }
}

impl From<SettingsRecord> for AppSettings {
    fn from(record: SettingsRecord) -> Self {
        Self {
            addr: record.addr,
            api_key: record.api_key,
            timeout_seconds: record.timeout_seconds,

            sticky: record.sticky,
            debug_enabled: record.debug_enabled,
            auto_check_update: record.auto_check_update,
            report_turn_completion: record.report_turn_completion,

            claude: qoxy_core::ClaudeConfig::from(record.claude),
            profile_dir: record.profile_dir,
            model_aliases: record.model_aliases,
            debug_output_dir: record.debug_output_dir,
        }
    }
}

const fn default_true() -> bool {
    true
}
