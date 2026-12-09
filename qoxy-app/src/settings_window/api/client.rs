//! 配置窗口子进程侧客户端实体（[`Client`]）：作为 [`super`] 的默认客户端实现

use std::sync::Mutex;

use anyhow::Result;

use super::addr::Addr;
use super::message::{Error, FrameChannel, Request, Response, SettingsRecord};
use super::{Model, ModelCatalogService, SettingsService};
use crate::settings::AppSettings;

/// 实体 Client：持有已认证的本地套接字会话，透明转发配置窗口操作回主进程
pub struct Client {
    channel: Mutex<FrameChannel>,
}

impl Client {
    /// 连接到主进程本地套接字并完成令牌握手
    ///
    /// # Errors
    ///
    /// 连接失败、握手失败或令牌认证被拒绝时返回错误。
    pub fn connect(addr: &Addr) -> Result<Self, Error> {
        let conn = addr.connect()?;
        let mut channel = FrameChannel::new(conn);

        let auth_req = Request::Authenticate {
            token: addr.token().to_owned(),
        };
        channel.send(&auth_req)?;

        match channel.recv::<Response>()? {
            Some(Response::Authenticated) => Ok(Self { channel: Mutex::new(channel) }),
            Some(Response::Error { .. }) => Err(Error::Unauthorized),
            Some(_) => Err(Error::UnexpectedResponse),
            None => Err(Error::ConnectionClosed),
        }
    }

    fn call(&self, request: &Request) -> Result<Response, Error> {
        let mut channel = self.channel.lock().map_err(|_| Error::ConnectionClosed)?;
        channel.send(request)?;
        channel.recv()?.ok_or(Error::ConnectionClosed)
    }
}

impl SettingsService for Client {
    fn load(&self) -> AppSettings {
        match self.call(&Request::LoadSettings) {
            Ok(Response::Settings { settings }) => AppSettings::from(settings),
            Ok(Response::Error { message }) => {
                tracing::warn!(%message, "向主进程读取配置失败");
                AppSettings::default()
            }
            Ok(_) => {
                tracing::warn!("读取配置收到意外响应");
                AppSettings::default()
            }
            Err(err) => {
                tracing::warn!(%err, "向主进程读取配置通信失败");
                AppSettings::default()
            }
        }
    }

    fn save(&self, updated: AppSettings) -> Result<()> {
        let request = Request::SaveSettings {
            settings: SettingsRecord::from(updated),
        };
        match self.call(&request)? {
            Response::Accepted => Ok(()),
            Response::Error { message } => Err(anyhow::Error::from(Error::Remote(message))),
            _ => Err(anyhow::Error::from(Error::UnexpectedResponse)),
        }
    }

    fn open_config_file(&self) -> Result<()> {
        match self.call(&Request::OpenConfigFile)? {
            Response::Accepted => Ok(()),
            Response::Error { message } => Err(anyhow::Error::from(Error::Remote(message))),
            _ => Err(anyhow::Error::from(Error::UnexpectedResponse)),
        }
    }
}

impl ModelCatalogService for Client {
    fn list_models(&self) -> Result<Vec<Model>> {
        match self.call(&Request::ListModels)? {
            Response::Models { models } => Ok(models.into_iter().map(Model::from).collect()),
            Response::Error { message } => Err(anyhow::Error::from(Error::Remote(message))),
            _ => Err(anyhow::Error::from(Error::UnexpectedResponse)),
        }
    }
}
