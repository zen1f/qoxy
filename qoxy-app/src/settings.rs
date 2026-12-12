//! `qoxy-app` 纯配置值对象（零文件 IO、零 UI 依赖）

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use rand::Rng;

const DEFAULT_ADDR: &str = "127.0.0.1:27680";
const DEFAULT_TIMEOUT_SECONDS: u64 = 3600;
const DEFAULT_PROFILE_DIR: &str = "~/.qoxy";
const DEFAULT_DEBUG_OUTPUT_DIR: &str = "~/.qoxy/debug-traces";
const API_KEY_PREFIX: &str = "sk-qoxy-";
const API_KEY_RANDOM_BYTES: usize = 16;

/// 配置校验失败原因值对象
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsValidationError {
    InvalidAddr,
    EmptyApiKey,
    EmptyClaudeModel,
}

/// 单条上游模型及其逗号分隔别名输入值对象
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelAliasInput {
    pub key: String,
    pub aliases: String,
}

/// 桌面端应用配置值对象
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppSettings {
    pub addr: String,
    pub api_key: String,
    pub timeout_seconds: u64,

    pub sticky: bool,
    pub debug_enabled: bool,
    pub auto_check_update: bool,
    pub report_turn_completion: bool,

    pub claude: qoxy_core::ClaudeConfig,
    pub profile_dir: String,
    pub model_aliases: BTreeMap<String, String>,
    pub debug_output_dir: String,
}

impl AppSettings {
    /// 生成 OpenAI 客户端可直接粘贴的基础 URL（`0.0.0.0` / `[::]` 归一化为 `127.0.0.1`）
    pub fn openai_base_url(&self) -> String {
        let host_port = match self.addr.trim().parse::<SocketAddr>() {
            Ok(sock) if sock.ip().is_unspecified() => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), sock.port()).to_string(),
            Ok(sock) => sock.to_string(),
            Err(_) => self.addr.trim().to_owned(),
        };

        format!("http://{host_port}{}", qoxy_openai::BASE_PATH)
    }

    /// 返回展开 `~` 后的 `(machine_id_path, credentials_path)`
    pub fn profile_paths(&self) -> (PathBuf, PathBuf) {
        let dir = expand_tilde(&self.profile_dir);
        (dir.join("machine_id"), dir.join("credentials.json"))
    }

    /// 返回展开 `~` 后的 Debug Traces 目录路径；相对路径基于 `profile_dir` 解析，避免桌面应用以 `/` 为工作目录时创建失败
    pub fn resolved_debug_output_dir(&self) -> PathBuf {
        let dir = expand_tilde(&self.debug_output_dir);
        if dir.is_relative() {
            let relative = dir.strip_prefix(".").unwrap_or(&dir);
            return expand_tilde(&self.profile_dir).join(relative);
        }

        dir
    }

    /// 启用 Debug 时返回展开后的落盘目录，否则返回 `None`
    pub fn debug_output_dir_if_enabled(&self) -> Option<PathBuf> {
        self.debug_enabled.then(|| self.resolved_debug_output_dir())
    }

    /// 生成 `sk-qoxy-<32位随机十六进制>` 格式的默认 API Key
    pub fn generate_api_key() -> String {
        let mut bytes = [0u8; API_KEY_RANDOM_BYTES];
        rand::rng().fill_bytes(&mut bytes);

        let mut key = String::with_capacity(API_KEY_PREFIX.len() + API_KEY_RANDOM_BYTES * 2);
        key.push_str(API_KEY_PREFIX);
        for byte in bytes {
            use std::fmt::Write as _;
            let _ = write!(&mut key, "{byte:02x}");
        }
        key
    }

    /// 聚合指向指定上游 `model_key` 的全部别名，以 `, ` 拼接供弹窗回填
    pub fn aliases_for_model(&self, model_key: &str) -> String {
        self.model_aliases.iter().filter_map(|(alias, target)| (target == model_key).then_some(alias.as_str())).collect::<Vec<_>>().join(", ")
    }

    /// 用表单提交的模型行更新 `model_aliases`（仅替换本次拉取到的模型对应映射，保留其他模型的既有映射）
    pub fn apply_model_aliases(&mut self, rows: &[ModelAliasInput]) {
        if rows.is_empty() {
            return;
        }

        let target_keys: HashSet<&str> = rows.iter().map(|row| row.key.as_str()).collect();
        self.model_aliases.retain(|_, target| !target_keys.contains(target.as_str()));

        for row in rows {
            for alias in row.aliases.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                self.model_aliases.insert(alias.to_owned(), row.key.clone());
            }
        }
    }

    /// 校验配置合法性：`addr` 可解析为 `SocketAddr`，`api_key` 非空
    ///
    /// # Errors
    ///
    /// 地址格式无效返回 [`SettingsValidationError::InvalidAddr`]，`api_key` 为空返回 [`SettingsValidationError::EmptyApiKey`]。
    pub fn validate(&self) -> Result<(), SettingsValidationError> {
        if self.addr.trim().parse::<SocketAddr>().is_err() {
            return Err(SettingsValidationError::InvalidAddr);
        }

        if self.api_key.trim().is_empty() {
            return Err(SettingsValidationError::EmptyApiKey);
        }

        if self.claude.enabled && self.claude.model.trim().is_empty() {
            return Err(SettingsValidationError::EmptyClaudeModel);
        }

        Ok(())
    }
}

impl fmt::Display for SettingsValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidAddr => f.write_str("监听地址格式无效，请输入 ip:port（例如 127.0.0.1:27680）"),
            Self::EmptyApiKey => f.write_str("API Key 不能为空"),
            Self::EmptyClaudeModel => f.write_str("启用 Claude 路由时模型名称不能为空"),
        }
    }
}

impl std::error::Error for SettingsValidationError {}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            addr: DEFAULT_ADDR.to_owned(),
            api_key: String::new(),
            timeout_seconds: DEFAULT_TIMEOUT_SECONDS,

            sticky: true,
            debug_enabled: false,
            auto_check_update: true,
            report_turn_completion: true,

            claude: qoxy_core::ClaudeConfig::default(),
            profile_dir: DEFAULT_PROFILE_DIR.to_owned(),
            model_aliases: BTreeMap::new(),
            debug_output_dir: DEFAULT_DEBUG_OUTPUT_DIR.to_owned(),
        }
    }
}

impl TryFrom<&AppSettings> for qoxy::ServerConfig {
    type Error = anyhow::Error;

    fn try_from(settings: &AppSettings) -> Result<Self, Self::Error> {
        settings.validate()?;
        let timeout = (settings.timeout_seconds > 0).then(|| Duration::from_secs(settings.timeout_seconds));
        Ok(Self {
            timeout,
            addr: settings.addr.trim().to_owned(),
            api_key: settings.api_key.trim().to_owned(),
        })
    }
}

/// 展开路径开头的 `~` 为当前用户主目录
pub fn expand_tilde(raw: &str) -> PathBuf {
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
    fn test_openai_base_url_normalizes_unspecified_host() {
        let mut settings = AppSettings {
            addr: "0.0.0.0:8080".to_owned(),
            ..AppSettings::default()
        };
        assert_eq!(settings.openai_base_url(), "http://127.0.0.1:8080/v1");

        settings.addr = "[::]:9090".to_owned();
        assert_eq!(settings.openai_base_url(), "http://127.0.0.1:9090/v1");

        settings.addr = "127.0.0.1:8080".to_owned();
        assert_eq!(settings.openai_base_url(), "http://127.0.0.1:8080/v1");
    }

    #[test]
    fn test_generate_api_key_format() {
        let first = AppSettings::generate_api_key();
        let second = AppSettings::generate_api_key();
        assert!(first.starts_with("sk-qoxy-"));
        assert_eq!(first.len(), "sk-qoxy-".len() + 32);
        assert_ne!(first, second);
    }

    #[test]
    fn test_aliases_roundtrip_preserves_unfetched_models() {
        let mut settings = AppSettings::default();
        settings.model_aliases.insert("legacy-alias".to_owned(), "other-model".to_owned());
        settings.model_aliases.insert("old-sonnet".to_owned(), "claude-sonnet-4".to_owned());

        assert_eq!(settings.aliases_for_model("claude-sonnet-4"), "old-sonnet");

        let alias_inputs = [ModelAliasInput {
            key: "claude-sonnet-4".to_owned(),
            aliases: " sonnet , claude-4 , ".to_owned(),
        }];
        settings.apply_model_aliases(&alias_inputs);

        assert_eq!(settings.aliases_for_model("claude-sonnet-4"), "claude-4, sonnet");
        assert_eq!(settings.aliases_for_model("other-model"), "legacy-alias");
    }

    #[test]
    fn test_validate_rejects_bad_addr_and_empty_key() {
        let mut settings = AppSettings {
            addr: "127.0.0.1".to_owned(),
            api_key: "sk-qoxy-1234".to_owned(),
            ..AppSettings::default()
        };
        assert_eq!(settings.validate(), Err(SettingsValidationError::InvalidAddr));

        settings.addr = "127.0.0.1:8080".to_owned();
        settings.api_key = "   ".to_owned();
        assert_eq!(settings.validate(), Err(SettingsValidationError::EmptyApiKey));

        settings.api_key = "sk-qoxy-1234".to_owned();
        assert_eq!(settings.validate(), Ok(()));

        settings.claude.enabled = true;
        settings.claude.model = "   ".to_owned();
        assert_eq!(settings.validate(), Err(SettingsValidationError::EmptyClaudeModel));

        settings.claude.enabled = false;
        assert_eq!(settings.validate(), Ok(()));
    }

    #[test]
    fn test_resolved_debug_output_dir_handles_default_relative_and_absolute() {
        let default_dir = AppSettings::default().resolved_debug_output_dir();
        assert!(default_dir.ends_with(std::path::Path::new(".qoxy/debug-traces")));

        let profile_root = std::env::temp_dir().join("qoxy-profile");
        let relative_settings = AppSettings {
            profile_dir: profile_root.display().to_string(),
            debug_output_dir: "./debug-traces".to_owned(),
            ..AppSettings::default()
        };
        assert_eq!(relative_settings.resolved_debug_output_dir(), profile_root.join("debug-traces"));

        let custom_dir = std::env::temp_dir().join("custom-traces");
        let absolute_settings = AppSettings {
            debug_output_dir: custom_dir.display().to_string(),
            ..AppSettings::default()
        };
        assert_eq!(absolute_settings.resolved_debug_output_dir(), custom_dir);
    }
}
