//! 应用层配置：YAML schema、文件加载、路径展开、环境变量覆盖，以及向 `qoxy-core` 与上游 Qoder 适配器的拆分转换

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use serde::Deserialize;

/// 未显式指定 `--conf` 时的默认配置文件路径
pub const DEFAULT_PATH: &str = "qoxy.yaml";

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct ProtocolConfig {
    pub report_turn_completion: bool,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct SessionConfig {
    pub sticky: bool,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct ClaudePoolConfig {
    #[serde(with = "humantime_serde")]
    pub idle_timeout: Duration,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct ClaudeKeepaliveConfig {
    pub prompt: String,
    #[serde(with = "humantime_serde")]
    pub interval: Duration,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct ClaudeSessionCreateConfig {
    pub max_retries: usize,
    #[serde(with = "humantime_serde")]
    pub retry_interval: Duration,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct ClaudeConfig {
    pub model: String,
    pub enabled: bool,

    pub pool: ClaudePoolConfig,
    pub keepalive: ClaudeKeepaliveConfig,
    pub session_create: ClaudeSessionCreateConfig,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct QoderConfig {
    pub claude: ClaudeConfig,
    pub session: SessionConfig,
    pub protocol: ProtocolConfig,
    pub profile_dir: String,
}

#[derive(Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub addr: String,
    pub api_key: Option<String>,
    pub timeout_seconds: u64,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct DebugConfig {
    pub enabled: bool,
    pub output_dir: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub debug: DebugConfig,
    pub qoder: QoderConfig,
    pub server: ServerConfig,
    pub model_aliases: HashMap<String, String>,
}

/// 展开后的认证与设备状态文件路径
#[derive(Debug, Clone)]
pub struct StoragePaths {
    pub machine_id_path: PathBuf,
    pub credentials_path: PathBuf,
}

/// 组装上游 Qoder 后端所需的强类型选项
#[derive(Debug, Clone)]
pub struct QoderCliOptions {
    pub paths: StoragePaths,
    pub report_turn_completion: bool,
}

/// `serve` 子命令所需的展开后运行配置
pub struct ServeRuntime {
    pub claude: qoxy_core::ClaudeConfig,
    pub cli_opts: QoderCliOptions,
    pub server_config: qoxy::ServerConfig,

    pub model_aliases: HashMap<String, String>,
    pub sticky_session: bool,
    pub debug_output_dir: Option<PathBuf>,
}

impl AppConfig {
    /// 从 YAML 文件加载配置并应用环境变量覆盖（`QOXY_DEBUG` / `QOXY_DEBUG_DIR`）
    ///
    /// # Errors
    ///
    /// 显式指定的配置文件不存在、读取失败或 YAML 解析失败时返回错误。
    pub fn load(path: Option<&Path>) -> anyhow::Result<Self> {
        let (target, required) = match path {
            Some(p) => (p, true),
            None => (Path::new(DEFAULT_PATH), false),
        };

        let mut config = match std::fs::read_to_string(target) {
            Ok(content) => serde_yaml::from_str(&content).context("parse config file")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => Self::default(),
            Err(e) => return Err(e).with_context(|| format!("read config file: {}", target.display())),
        };

        if std::env::var("QOXY_DEBUG").is_ok_and(|v| v == "1" || v == "true") {
            config.debug.enabled = true;
        }

        if let Ok(dir) = std::env::var("QOXY_DEBUG_DIR") {
            config.debug.output_dir = dir;
        }

        Ok(config)
    }

    /// 拆分为 `serve` 子命令所需的运行配置
    ///
    /// # Errors
    ///
    /// `server.api_key` 缺失或为空时返回错误。
    pub fn into_runtime_parts(self) -> anyhow::Result<ServeRuntime> {
        let cli_opts = QoderCliOptions::from(&self.qoder);
        let server_config = qoxy::ServerConfig::try_from(self.server)?;
        let claude = qoxy_core::ClaudeConfig::from(self.qoder.claude);
        let model_aliases = self.model_aliases;
        let sticky_session = self.qoder.session.sticky;
        let debug_output_dir = self.debug.enabled.then(|| expand_tilde(&self.debug.output_dir));

        Ok(ServeRuntime {
            claude,
            cli_opts,
            model_aliases,
            server_config,
            sticky_session,
            debug_output_dir,
        })
    }
}

impl std::fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerConfig")
            .field("addr", &self.addr)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:27680".to_string(),
            api_key: None,
            timeout_seconds: 3600,
        }
    }
}

impl Default for QoderConfig {
    fn default() -> Self {
        Self {
            claude: ClaudeConfig::default(),
            session: SessionConfig::default(),
            protocol: ProtocolConfig::default(),
            profile_dir: "~/.qoxy".to_string(),
        }
    }
}

impl Default for ClaudeConfig {
    fn default() -> Self {
        let defaults = qoxy_core::ClaudeConfig::default();
        Self {
            model: defaults.model,
            enabled: defaults.enabled,
            pool: ClaudePoolConfig::default(),
            keepalive: ClaudeKeepaliveConfig::default(),
            session_create: ClaudeSessionCreateConfig::default(),
        }
    }
}

impl Default for ClaudePoolConfig {
    fn default() -> Self {
        let defaults = qoxy_core::PoolConfig::default();
        Self {
            idle_timeout: defaults.idle_timeout,
        }
    }
}

impl Default for ClaudeKeepaliveConfig {
    fn default() -> Self {
        let defaults = qoxy_core::KeepaliveConfig::default();
        Self {
            prompt: defaults.prompt,
            interval: defaults.interval,
        }
    }
}

impl Default for ClaudeSessionCreateConfig {
    fn default() -> Self {
        let defaults = qoxy_core::SessionCreateConfig::default();
        Self {
            max_retries: defaults.max_retries,
            retry_interval: defaults.retry_interval,
        }
    }
}

impl Default for DebugConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            output_dir: "./debug-traces".to_string(),
        }
    }
}

impl Default for ProtocolConfig {
    fn default() -> Self {
        Self { report_turn_completion: true }
    }
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self { sticky: true }
    }
}

impl From<ClaudeConfig> for qoxy_core::ClaudeConfig {
    fn from(cfg: ClaudeConfig) -> Self {
        Self {
            model: cfg.model,
            enabled: cfg.enabled,
            pool: qoxy_core::PoolConfig {
                idle_timeout: cfg.pool.idle_timeout,
            },
            keepalive: qoxy_core::KeepaliveConfig {
                prompt: cfg.keepalive.prompt,
                interval: cfg.keepalive.interval,
            },
            session_create: qoxy_core::SessionCreateConfig {
                max_retries: cfg.session_create.max_retries,
                retry_interval: cfg.session_create.retry_interval,
            },
        }
    }
}

impl From<&QoderConfig> for QoderCliOptions {
    fn from(qoder: &QoderConfig) -> Self {
        Self {
            paths: StoragePaths::from(qoder),
            report_turn_completion: qoder.protocol.report_turn_completion,
        }
    }
}

impl From<&QoderConfig> for StoragePaths {
    fn from(qoder: &QoderConfig) -> Self {
        let dir = expand_tilde(&qoder.profile_dir);
        Self {
            machine_id_path: dir.join("machine_id"),
            credentials_path: dir.join("credentials.json"),
        }
    }
}

impl TryFrom<ServerConfig> for qoxy::ServerConfig {
    type Error = anyhow::Error;

    fn try_from(server: ServerConfig) -> Result<Self, Self::Error> {
        let api_key = server.api_key.filter(|k| !k.is_empty()).ok_or_else(|| anyhow::anyhow!("server.api_key is required but not set in config"))?;
        let timeout = (server.timeout_seconds > 0).then(|| Duration::from_secs(server.timeout_seconds));
        Ok(Self {
            api_key,
            timeout,
            addr: server.addr,
        })
    }
}

fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(raw));
    }

    let rest = raw.strip_prefix("~/");
    #[cfg(windows)]
    let rest = rest.or_else(|| raw.strip_prefix("~\\"));

    if let Some(rest) = rest
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }

    PathBuf::from(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let c = AppConfig::default();
        assert_eq!(c.server.addr, "127.0.0.1:27680");
        assert!(c.server.api_key.is_none());
        assert_eq!(c.server.timeout_seconds, 3600);
        assert!(!c.debug.enabled);
        assert_eq!(c.qoder.profile_dir, "~/.qoxy");
        assert!(c.qoder.protocol.report_turn_completion);
        assert!(c.qoder.session.sticky);
        assert!(c.qoder.claude.enabled);
        assert_eq!(c.qoder.claude.model, "claude");
        assert_eq!(c.qoder.claude.pool.idle_timeout, Duration::from_secs(3600));
        assert_eq!(c.qoder.claude.keepalive.interval, Duration::from_secs(480));
        assert_eq!(c.qoder.claude.keepalive.prompt, "Reply with 1");
        assert_eq!(c.qoder.claude.session_create.max_retries, 5);
        assert_eq!(c.qoder.claude.session_create.retry_interval, Duration::from_secs(1));
    }

    #[test]
    fn test_example_config_splits_into_cli_and_core_parts() {
        let example_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../conf/config.example");
        let app = AppConfig::load(Some(&example_path)).expect("config.example should parse cleanly");
        assert_eq!(app.model_aliases["qoder-ult"], "ultimate");

        let runtime = app.into_runtime_parts().expect("example config should split cleanly");
        assert_eq!(runtime.server_config.addr, "127.0.0.1:27680");
        assert_eq!(runtime.server_config.api_key, "your-secret-key");
        assert_eq!(runtime.server_config.timeout, Some(Duration::from_secs(3600)));
        assert!(runtime.debug_output_dir.is_none());
        assert!(runtime.sticky_session);
        assert!(runtime.cli_opts.report_turn_completion);
        assert!(!runtime.cli_opts.paths.credentials_path.starts_with("~"));
        assert!(!runtime.cli_opts.paths.machine_id_path.starts_with("~"));
        assert!(runtime.cli_opts.paths.credentials_path.ends_with("credentials.json"));
        assert!(runtime.cli_opts.paths.machine_id_path.ends_with("machine_id"));
        assert!(runtime.claude.enabled);
        assert_eq!(runtime.claude.model, "claude");
        assert_eq!(runtime.claude.pool.idle_timeout, Duration::from_secs(3600));
        assert_eq!(runtime.claude.keepalive.interval, Duration::from_secs(480));
        assert_eq!(runtime.claude.keepalive.prompt, "Reply with 1");
        assert_eq!(runtime.claude.session_create.max_retries, 5);
        assert_eq!(runtime.claude.session_create.retry_interval, Duration::from_secs(1));
    }

    #[test]
    fn test_zero_timeout_disables_request_timeout() {
        let mut cfg = AppConfig::default();
        cfg.server.api_key = Some("k".to_string());
        cfg.server.timeout_seconds = 0;

        let runtime = cfg.into_runtime_parts().expect("zero timeout should convert cleanly");
        assert!(runtime.server_config.timeout.is_none());
    }

    #[test]
    fn test_convert_requires_non_empty_api_key() {
        assert!(AppConfig::default().into_runtime_parts().is_err());

        let mut empty = AppConfig::default();
        empty.server.api_key = Some(String::new());
        assert!(empty.into_runtime_parts().is_err());
    }
}
