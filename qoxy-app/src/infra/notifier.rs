//! 系统通知适配器（实现 [`Notifier`]）

use std::sync::mpsc::{self, Receiver, SyncSender};

use crate::Notifier;

const NOTIFICATION_QUEUE_CAPACITY: usize = 16;

struct NotificationMessage {
    body: String,
    title: String,
}

/// 基于 `notify-rust` 的跨平台桌面通知实现（通过后台线程串行投递，避免阻塞调用线程或重入主事件循环）
#[derive(Debug, Clone)]
pub struct SystemNotifier {
    sender: Option<SyncSender<NotificationMessage>>,
}

impl SystemNotifier {
    /// 创建系统通知适配器并启动后台投递线程
    pub fn new() -> Self {
        #[cfg(target_os = "macos")]
        if let Err(err) = notify_rust::check_bundle() {
            tracing::info!(%err, "当前进程未以 macOS 应用包运行，已禁用系统通知");
            return Self { sender: None };
        }

        let (tx, rx) = mpsc::sync_channel::<NotificationMessage>(NOTIFICATION_QUEUE_CAPACITY);
        let spawn_result = std::thread::Builder::new().name("qoxy-notifier".to_owned()).spawn(move || {
            run_worker(&rx);
        });

        let sender = match spawn_result {
            Ok(_) => Some(tx),
            Err(err) => {
                tracing::warn!(%err, "启动系统通知线程失败");
                None
            }
        };

        Self { sender }
    }
}

impl Notifier for SystemNotifier {
    fn notify(&self, title: &str, body: &str) {
        let Some(sender) = &self.sender else {
            return;
        };

        let message = NotificationMessage {
            body: body.to_owned(),
            title: title.to_owned(),
        };
        if let Err(err) = sender.try_send(message) {
            tracing::warn!(%err, "发送系统通知入队失败");
        }
    }
}

impl Default for SystemNotifier {
    fn default() -> Self {
        Self::new()
    }
}

fn run_worker(rx: &Receiver<NotificationMessage>) {
    #[cfg(target_os = "macos")]
    let mut auth_requested = false;

    while let Ok(message) = rx.recv() {
        #[cfg(target_os = "macos")]
        if !auth_requested {
            auth_requested = true;
            match notify_rust::request_auth_blocking() {
                Ok(true) => {}
                Ok(false) => tracing::warn!("macOS 系统通知权限未授予"),
                Err(err) => tracing::warn!(%err, "请求 macOS 系统通知权限失败"),
            }
        }

        if let Err(err) = notify_rust::Notification::new().summary(&message.title).body(&message.body).show() {
            tracing::warn!(%err, "发送系统通知失败");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_try_send_drops_when_queue_is_full() {
        let (tx, _rx) = mpsc::sync_channel::<NotificationMessage>(1);
        let notifier = SystemNotifier { sender: Some(tx) };

        notifier.notify("Qoxy", "first");
        notifier.notify("Qoxy", "second");
    }

    #[test]
    fn test_notify_is_noop_when_sender_absent() {
        let notifier = SystemNotifier { sender: None };
        notifier.notify("Qoxy", "ignored");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_new_disables_notifications_without_app_bundle() {
        let notifier = SystemNotifier::new();
        assert!(notifier.sender.is_none());
        notifier.notify("Qoxy", "ignored");
    }
}
