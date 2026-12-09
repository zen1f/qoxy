//! `qoxy`：本地 HTTP 代理服务外壳（[`Server`]、[`ServerConfig`]）

#![allow(unused_crate_dependencies)]

mod server;

pub use server::{Server, ServerConfig};
