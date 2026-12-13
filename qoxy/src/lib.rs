//! `qoxy`：本地 HTTP 代理服务外壳（[`Server`]、[`ServerConfig`]）与共享发布物拉取模块（[`release`]）

#![allow(unused_crate_dependencies)]

pub mod release;
mod server;

pub use server::{ApiKeyExtractor, Server, ServerConfig};
