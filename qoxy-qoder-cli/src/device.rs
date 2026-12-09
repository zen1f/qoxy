//! 本机设备身份画像（[`Device`]）：`machine_id`、`Cosy-MachineOS` 与 `Cosy-MachineHostname`
//!
//! 负责 `machine_id` 原子持久化与宿主机平台/主机名采集（[`Device::load_or_create`]）。

use std::path::Path;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::Error;

/// 当前运行设备的身份画像
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    id: String,
    os: String,
    hostname: String,
}

impl Device {
    /// 从指定路径读取持久化 `machine_id`（不存在时原子生成 36 位 UUID v4 并保存），随后采集宿主机画像
    ///
    /// # Errors
    ///
    /// 读取或写入 `machine_id` 文件失败时返回 [`Error::Storage`]
    pub fn load_or_create(path: &Path) -> Result<Self, Error> {
        let id = load_or_create_machine_id(path)?;
        Ok(Self {
            id,
            os: detect_machine_os().to_string(),
            hostname: normalize_hostname(&detect_raw_hostname()),
        })
    }

    /// 返回持久化的 36 位带连字符 UUID v4
    pub fn id(&self) -> &str {
        &self.id
    }

    /// 返回映射后的平台标识（如 `aarch64_darwin` / `x86_64_linux`）
    pub fn os(&self) -> &str {
        &self.os
    }

    /// 返回经 CLI `Nb()` 规则清洗后的主机名（仅用于 API-1 推理流）
    pub fn hostname(&self) -> &str {
        &self.hostname
    }
}

fn load_or_create_machine_id(path: &Path) -> Result<String, Error> {
    match std::fs::read_to_string(path) {
        Ok(content) => {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(Error::Storage(format!("read machine_id from {}: {err}", path.display()))),
    }

    let id = Uuid::new_v4().to_string();
    write_atomic(path, format!("{id}\n").as_bytes()).map_err(|err| Error::Storage(format!("save machine_id to {}: {err}", path.display())))?;
    Ok(id)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let tmp_name = format!(".{}.{}.tmp", path.file_name().and_then(|n| n.to_str()).unwrap_or("qoxy"), Uuid::new_v4().simple());
    let tmp_path = path.with_file_name(tmp_name);

    let res = (|| -> std::io::Result<()> {
        std::fs::write(&tmp_path, bytes)?;
        std::fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if let Err(err) = res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

fn detect_machine_os() -> &'static str {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("aarch64", "macos") => "aarch64_darwin",
        ("x86_64", "macos") => "x86_64_darwin",
        ("aarch64", "linux") => "aarch64_linux",
        ("x86_64", "windows") => "x86_64_win32",
        ("aarch64", "windows") => "aarch64_win32",
        _ => "x86_64_linux",
    }
}

fn detect_raw_hostname() -> String {
    if let Ok(output) = std::process::Command::new("hostname").output()
        && output.status.success()
        && let Ok(name) = String::from_utf8(output.stdout)
    {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")).unwrap_or_default()
}

// 还原 CLI `Nb(hostname)` 清洗规则：
// - 安全 ASCII 且长度 `<= 96` 且首尾无空白：原样返回；
// - 否则清洗非 `0x21..=0x7E` 字符为 `-`，截断至 `<= 87` 字符并附加 8 位 SHA256 十六进制后缀。
fn normalize_hostname(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }

    let is_safe = s.bytes().all(|b| (0x20..=0x7E).contains(&b)) && !s.starts_with(' ') && !s.ends_with(' ');
    if is_safe && s.len() <= 96 {
        return s.to_string();
    }

    let digest = Sha256::digest(s.as_bytes());
    let mut h8 = String::with_capacity(8);
    for b in &digest[..4] {
        use std::fmt::Write as _;
        let _ = write!(h8, "{b:02x}");
    }

    let mut cleaned: String = s.chars().map(|c| if c.is_ascii() && (0x21..=0x7E).contains(&(c as u32)) { c } else { '-' }).collect();
    cleaned = cleaned.trim_matches('-').to_string();
    if cleaned.len() > 87 {
        cleaned.truncate(87);
        cleaned = cleaned.trim_end_matches('-').to_string();
    }

    if cleaned.is_empty() {
        format!("unknown-{h8}")
    } else {
        format!("{cleaned}-{h8}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_hostname_safe_ascii() {
        assert_eq!(normalize_hostname("  my-macbook.local \n"), "my-macbook.local");
        assert_eq!(normalize_hostname(""), "");
    }

    #[test]
    fn test_normalize_hostname_non_ascii_and_long() {
        let non_ascii = normalize_hostname("李浩的MacBook");
        assert!(non_ascii.ends_with(&format!("-{}", &non_ascii[non_ascii.len() - 8..])));
        assert!(non_ascii.contains("MacBook"));
        assert!(non_ascii.is_ascii());

        let long_host = "a".repeat(120);
        let normalized = normalize_hostname(&long_host);
        assert!(normalized.len() <= 96);
        assert_eq!(normalized.len(), 87 + 1 + 8);
    }

    #[test]
    fn test_device_load_or_create() {
        let dir = std::env::temp_dir().join(format!("qoxy-device-mid-{}", Uuid::new_v4()));
        let path = dir.join("machine_id");

        let d1 = Device::load_or_create(&path).expect("first call creates machine_id");
        assert!(Uuid::parse_str(d1.id()).is_ok());
        assert!(!d1.os().is_empty());

        let d2 = Device::load_or_create(&path).expect("second call reuses machine_id");
        assert_eq!(d1.id(), d2.id());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
