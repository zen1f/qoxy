//! 桌面端标准日志路径与文件日志初始化

use std::backtrace::Backtrace;
use std::fs::{self, OpenOptions};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::Once;

use anyhow::{Context, Result};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

static PANIC_HOOK_INSTALLED: Once = Once::new();

/// 返回当前系统标准应用日志路径
pub fn default_log_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join("Library").join("Logs").join("qoxy").join("app.log")
    }

    #[cfg(target_os = "windows")]
    {
        dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("Qoxy").join("logs").join("app.log")
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        dirs::state_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join(".local").join("state")))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("qoxy")
            .join("app.log")
    }
}

/// 初始化追加写入指定文件的 `tracing` 订阅者
///
/// # Errors
///
/// 创建日志目录或打开日志文件失败时返回错误。
pub fn init_file_logging(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("创建日志目录失败: {}", parent.display()))?;
    }

    let file = OpenOptions::new().create(true).append(true).open(path).with_context(|| format!("打开日志文件失败: {}", path.display()))?;

    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::from("info"));

    let _ = tracing_subscriber::registry().with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(file).with_filter(filter)).try_init();
    install_panic_hook();

    Ok(())
}

fn install_panic_hook() {
    PANIC_HOOK_INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            let thread_name = thread.name().unwrap_or("<unnamed>");
            let location = match info.location() {
                Some(loc) => format!("{}:{}:{}", loc.file(), loc.line(), loc.column()),
                None => "<unknown>".to_owned(),
            };
            let payload = panic_payload(info);
            let backtrace = Backtrace::force_capture();
            tracing::error!(thread = thread_name, %location, %payload, %backtrace, "进程发生 panic");
            previous(info);
        }));
    });
}

fn panic_payload<'a>(info: &'a PanicHookInfo<'_>) -> &'a str {
    if let Some(msg) = info.payload().downcast_ref::<&str>() {
        return msg;
    }
    if let Some(msg) = info.payload().downcast_ref::<String>() {
        return msg.as_str();
    }

    "<non-string panic payload>"
}

#[cfg(test)]
mod tests {
    use std::path::Component;

    use super::*;

    #[test]
    fn test_default_log_path_is_normalized() {
        let path = default_log_path();
        assert!(!path.components().any(|c| matches!(c, Component::ParentDir)), "unexpected parent component in {}", path.display());

        #[cfg(target_os = "macos")]
        assert!(path.ends_with(Path::new("Library/Logs/qoxy/app.log")), "unexpected macOS log path: {}", path.display());

        #[cfg(target_os = "windows")]
        assert!(path.ends_with(Path::new("Qoxy/logs/app.log")), "unexpected Windows log path: {}", path.display());

        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        assert!(path.ends_with(Path::new("qoxy/app.log")), "unexpected Linux log path: {}", path.display());
    }
}
