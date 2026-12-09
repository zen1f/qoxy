//! 配置窗口子进程启动器实体（[`Launcher`]，实现 [`crate::SettingsWindowLauncher`]）

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};

use super::api::{ADDR_ENV_KEY, ModelCatalogService, Server, SettingsService};
use crate::SettingsWindowLauncher;

const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(80);

struct RunningProcess {
    child: Child,
    _server: Server,
}

/// 实体 Launcher：拉起独立 `settings` 子进程并托管配套本地套接字服务端生命周期
pub struct Launcher {
    models: Arc<dyn ModelCatalogService>,
    settings: Arc<dyn SettingsService>,

    active: Arc<Mutex<Option<RunningProcess>>>,
    extra_args: Vec<String>,
}

impl Launcher {
    pub fn new(settings: Arc<dyn SettingsService>, models: Arc<dyn ModelCatalogService>, extra_args: Vec<String>) -> Self {
        Self {
            models,
            settings,
            extra_args,
            active: Arc::new(Mutex::new(None)),
        }
    }
}

impl SettingsWindowLauncher for Launcher {
    fn open_settings(&self, logged_in: bool) -> Result<()> {
        let mut guard = self.active.lock().map_err(|_| anyhow!("配置窗口状态锁已损坏"))?;
        if let Some(existing) = guard.as_mut()
            && existing.is_alive()
        {
            return Ok(());
        }
        let stale = guard.take();
        drop(guard);
        drop(stale);

        let server = Server::start(Arc::clone(&self.settings), Arc::clone(&self.models)).context("启动配置窗口本地通信服务失败")?;

        let exe = std::env::current_exe().context("定位当前可执行文件失败")?;
        let mut command = Command::new(exe);
        command.arg("settings");
        if logged_in {
            command.arg("--logged-in");
        }
        command.args(&self.extra_args);
        command.env(ADDR_ENV_KEY, server.addr().encode());
        command.stderr(Stdio::piped());

        let mut child = command.spawn().context("启动配置窗口子进程失败")?;
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || forward_child_stderr(stderr));
        }

        let mut guard = self.active.lock().map_err(|_| anyhow!("配置窗口状态锁已损坏"))?;
        *guard = Some(RunningProcess::new(child, server));
        drop(guard);

        let active_slot = Arc::clone(&self.active);
        std::thread::spawn(move || watch_child_exit(&active_slot));

        Ok(())
    }
}

impl RunningProcess {
    const fn new(child: Child, server: Server) -> Self {
        Self { child, _server: server }
    }

    fn is_alive(&mut self) -> bool {
        self.child.try_wait().ok().flatten().is_none()
    }

    fn poll_exit(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.child.try_wait()
    }
}

fn forward_child_stderr(stderr: std::process::ChildStderr) {
    let reader = BufReader::new(stderr);
    for line in reader.lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            tracing::warn!(stderr = %trimmed, "配置窗口子进程输出错误");
        }
    }
}

fn watch_child_exit(active_slot: &Mutex<Option<RunningProcess>>) {
    loop {
        std::thread::sleep(CHILD_POLL_INTERVAL);
        let Ok(mut slot) = active_slot.lock() else {
            return;
        };
        let Some(running) = slot.as_mut() else {
            return;
        };

        match running.poll_exit() {
            Ok(Some(status)) => {
                if !status.success() {
                    tracing::warn!(?status, "配置窗口子进程非正常退出");
                }
                let finished = slot.take();
                drop(slot);
                drop(finished);
                return;
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(%err, "监控配置窗口子进程状态失败");
                let finished = slot.take();
                drop(slot);
                drop(finished);
                return;
            }
        }
    }
}
