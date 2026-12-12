//! YAML 配置文件存储实体（[`ConfigFile`]，实现 [`crate::SettingsStore`]）

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::SettingsStore;
use crate::settings::AppSettings;

const DEFAULT_CONFIG_DIR: &str = ".qoxy";
const DEFAULT_CONFIG_FILE: &str = "config.yaml";

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct ProtocolRecord {
    report_turn_completion: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct SessionRecord {
    sticky: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct PoolRecord {
    #[serde(with = "humantime_serde")]
    idle_timeout: Duration,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct KeepaliveRecord {
    prompt: String,
    #[serde(with = "humantime_serde")]
    interval: Duration,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct SessionCreateRecord {
    max_retries: usize,
    #[serde(with = "humantime_serde")]
    retry_interval: Duration,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct ClaudeRecord {
    model: String,
    enabled: bool,

    pool: PoolRecord,
    keepalive: KeepaliveRecord,
    session_create: SessionCreateRecord,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct QoderRecord {
    #[serde(default)]
    claude: ClaudeRecord,
    session: SessionRecord,
    protocol: ProtocolRecord,
    profile_dir: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct ServerRecord {
    addr: String,
    api_key: Option<String>,
    timeout_seconds: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct DebugRecord {
    enabled: bool,
    output_dir: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct UpdateRecord {
    auto_check: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct ConfigRecord {
    debug: DebugRecord,
    qoder: QoderRecord,
    server: ServerRecord,
    update: UpdateRecord,
    model_aliases: BTreeMap<String, String>,
}

/// 配置文件存储实体：负责 `~/.qoxy/config.yaml` 的解析、初始化与原子落盘
pub struct ConfigFile {
    path: PathBuf,
}

impl ConfigFile {
    /// 使用指定配置文件路径构造存储实体
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// 打开默认配置路径（`~/.qoxy/config.yaml`）
    ///
    /// # Errors
    ///
    /// 无法解析系统用户主目录时返回错误。
    pub fn open_default() -> Result<Self> {
        let home = dirs::home_dir().context("无法确定用户主目录")?;
        Ok(Self::new(home.join(DEFAULT_CONFIG_DIR).join(DEFAULT_CONFIG_FILE)))
    }
}

impl SettingsStore for ConfigFile {
    fn load_or_init(&self) -> Result<AppSettings> {
        let mut settings = match fs::read_to_string(&self.path) {
            Ok(content) => {
                let record: ConfigRecord = serde_yaml::from_str(&content).context("解析配置文件失败")?;
                AppSettings::from(record)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => AppSettings::default(),
            Err(err) => return Err(err).with_context(|| format!("读取配置文件失败: {}", self.path.display())),
        };

        if settings.api_key.trim().is_empty() {
            settings.api_key = AppSettings::generate_api_key();
            self.save(&settings)?;
        }

        Ok(settings)
    }

    fn save(&self, settings: &AppSettings) -> Result<()> {
        settings.validate()?;

        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("创建配置目录失败: {}", parent.display()))?;
        }

        let yaml = serde_yaml::to_string(&ConfigRecord::from(settings)).context("序列化配置失败")?;
        let staging_path = temp_sibling_path(&self.path);

        fs::write(&staging_path, yaml.as_bytes()).with_context(|| format!("写入临时配置文件失败: {}", staging_path.display()))?;
        set_private_permissions(&staging_path)?;
        fs::rename(&staging_path, &self.path).with_context(|| format!("替换配置文件失败: {}", self.path.display()))?;

        Ok(())
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Default for QoderRecord {
    fn default() -> Self {
        let defaults = AppSettings::default();
        Self {
            claude: ClaudeRecord::default(),
            session: SessionRecord::default(),
            protocol: ProtocolRecord::default(),
            profile_dir: defaults.profile_dir,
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

impl Default for ServerRecord {
    fn default() -> Self {
        let defaults = AppSettings::default();
        Self {
            addr: defaults.addr,
            api_key: None,
            timeout_seconds: defaults.timeout_seconds,
        }
    }
}

impl Default for DebugRecord {
    fn default() -> Self {
        let defaults = AppSettings::default();
        Self {
            enabled: defaults.debug_enabled,
            output_dir: defaults.debug_output_dir,
        }
    }
}

impl Default for ProtocolRecord {
    fn default() -> Self {
        Self { report_turn_completion: true }
    }
}

impl Default for SessionRecord {
    fn default() -> Self {
        Self { sticky: true }
    }
}

impl Default for UpdateRecord {
    fn default() -> Self {
        Self {
            auto_check: AppSettings::default().auto_check_update,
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

impl From<&qoxy_core::ClaudeConfig> for ClaudeRecord {
    fn from(cfg: &qoxy_core::ClaudeConfig) -> Self {
        Self {
            model: cfg.model.clone(),
            enabled: cfg.enabled,
            pool: PoolRecord {
                idle_timeout: cfg.pool.idle_timeout,
            },
            keepalive: KeepaliveRecord {
                prompt: cfg.keepalive.prompt.clone(),
                interval: cfg.keepalive.interval,
            },
            session_create: SessionCreateRecord {
                max_retries: cfg.session_create.max_retries,
                retry_interval: cfg.session_create.retry_interval,
            },
        }
    }
}

impl From<ConfigRecord> for AppSettings {
    fn from(record: ConfigRecord) -> Self {
        Self {
            addr: record.server.addr,
            api_key: record.server.api_key.unwrap_or_default(),
            timeout_seconds: record.server.timeout_seconds,

            sticky: record.qoder.session.sticky,
            debug_enabled: record.debug.enabled,
            auto_check_update: record.update.auto_check,
            report_turn_completion: record.qoder.protocol.report_turn_completion,

            claude: qoxy_core::ClaudeConfig::from(record.qoder.claude),
            profile_dir: record.qoder.profile_dir,
            model_aliases: record.model_aliases,
            debug_output_dir: record.debug.output_dir,
        }
    }
}

impl From<&AppSettings> for ConfigRecord {
    fn from(settings: &AppSettings) -> Self {
        Self {
            debug: DebugRecord {
                enabled: settings.debug_enabled,
                output_dir: settings.debug_output_dir.clone(),
            },
            qoder: QoderRecord {
                claude: ClaudeRecord::from(&settings.claude),
                session: SessionRecord { sticky: settings.sticky },
                protocol: ProtocolRecord {
                    report_turn_completion: settings.report_turn_completion,
                },
                profile_dir: settings.profile_dir.clone(),
            },
            server: ServerRecord {
                addr: settings.addr.clone(),
                api_key: Some(settings.api_key.clone()),
                timeout_seconds: settings.timeout_seconds,
            },
            update: UpdateRecord {
                auto_check: settings.auto_check_update,
            },
            model_aliases: settings.model_aliases.clone(),
        }
    }
}

fn temp_sibling_path(path: &Path) -> PathBuf {
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("config.yaml");
    let pid = std::process::id();
    path.with_file_name(format!(".{file_name}.{pid}.tmp"))
}

#[cfg(unix)]
fn set_private_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).with_context(|| format!("设置配置文件权限失败: {}", path.display()))
}

#[cfg(not(unix))]
fn set_private_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("qoxy-app-config-file-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.yaml");

        let store = ConfigFile::new(path.clone());
        let initialized = store.load_or_init().unwrap();
        assert!(initialized.api_key.starts_with("sk-qoxy-"));
        assert!(path.exists());
        assert_eq!(store.path(), path.as_path());

        let mut updated = initialized;
        updated.addr = "127.0.0.1:9090".to_owned();
        updated.debug_enabled = true;
        updated.model_aliases.insert("sonnet".to_owned(), "claude-sonnet-4".to_owned());
        updated.claude.model = "my-claude".to_owned();
        updated.claude.pool.idle_timeout = Duration::from_secs(1800);
        updated.claude.keepalive.interval = Duration::from_secs(300);
        updated.claude.keepalive.prompt = "1".to_owned();
        updated.claude.session_create.max_retries = 8;
        updated.claude.session_create.retry_interval = Duration::from_secs(5);
        store.save(&updated).unwrap();

        assert_eq!(store.load_or_init().unwrap(), updated);

        let _ = fs::remove_dir_all(&dir);
    }
}
