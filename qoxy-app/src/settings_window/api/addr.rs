//! 本机通信地址与一次性认证令牌值对象（[`Addr`]）

use std::io;
use std::path::Path;

use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{GenericFilePath, GenericNamespaced, ListenerOptions, Name};
use rand::Rng;

use super::message::Error;

const TOKEN_BYTES: usize = 16;

/// 值对象 Addr：配置窗口父子进程之间的本地套接字地址与一次性认证令牌
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addr {
    token: String,
    target: String,
}

impl Addr {
    /// 解析 `"{token}:{target}"` 格式的通信地址字符串
    ///
    /// # Errors
    ///
    /// 缺少分隔符、令牌为空或目标地址为空时返回 [`Error::InvalidAddr`]。
    pub fn parse(raw: &str) -> Result<Self, Error> {
        let Some((token, target)) = raw.split_once(':') else {
            return Err(Error::InvalidAddr("缺少令牌与地址分隔符".to_owned()));
        };

        if token.is_empty() || target.is_empty() {
            return Err(Error::InvalidAddr("令牌或目标地址为空".to_owned()));
        }

        Ok(Self {
            token: token.to_owned(),
            target: target.to_owned(),
        })
    }

    /// 编码为单行字符串，供父进程写入子进程环境变量
    pub fn encode(&self) -> String {
        format!("{}:{}", self.token, self.target)
    }

    pub(super) fn generate() -> Self {
        let token = random_hex(TOKEN_BYTES);
        let pid = std::process::id();

        let target = if GenericNamespaced::is_supported() {
            format!("qoxy-settings-{pid}-{}", &token[..12])
        } else {
            let path = std::env::temp_dir().join(format!("qoxy-{pid}-{}.sock", &token[..12]));
            path.to_string_lossy().into_owned()
        };

        Self { token, target }
    }

    pub(super) fn token(&self) -> &str {
        &self.token
    }

    pub(super) fn verify_token(&self, candidate: &str) -> bool {
        let expected = self.token.as_bytes();
        let actual = candidate.as_bytes();
        if expected.len() != actual.len() {
            return false;
        }

        let mut diff = 0u8;
        for (&a, &b) in expected.iter().zip(actual.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }

    pub(super) fn bind(&self) -> Result<LocalSocketListener, Error> {
        let name = self.to_socket_name()?;
        let listener = ListenerOptions::new().name(name).reclaim_name(true).create_sync()?;
        Ok(listener)
    }

    pub(super) fn connect(&self) -> Result<LocalSocketStream, Error> {
        let name = self.to_socket_name()?;
        let conn = LocalSocketStream::connect(name)?;
        Ok(conn)
    }

    fn to_socket_name(&self) -> io::Result<Name<'static>> {
        if GenericNamespaced::is_supported() {
            return self.target.as_str().to_ns_name::<GenericNamespaced>().map(Name::into_owned);
        }
        Path::new(&self.target).to_fs_name::<GenericFilePath>().map(Name::into_owned)
    }
}

fn random_hex(byte_len: usize) -> String {
    let mut bytes = vec![0u8; byte_len];
    rand::rng().fill_bytes(&mut bytes);

    let mut encoded = String::with_capacity(byte_len * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut encoded, "{byte:02x}");
    }
    encoded
}
