//! `115driver-115` — 115.com 网盘的纯 Rust 客户端。
//!
//! 从 115driver 的 Rust 重写版中拆出, 保留全部真实 API 交互与 115 私有密码学实现。
//!
//! 能力:
//! - cookie 登录态 / 列目录 / 网盘内搜索
//! - 分享解析 / 快照 / 转存
//! - 离线下载添加 / 任务列表 / 删除 / 文件夹列表
//! - 批量移动 / 删除
//! - 扫码登录(15 种客户端, 申请二维码 + 轮询 + POST login/qrcode/ 换 cookie)
//! - 列文件 / 按路径找文件 / 取下载直链
//! - **秒传/普通上传**: sig/token/k_ec 签名 + AES-128-CBC + CRC32 + LZ4 + OSS 回调
//!
//! 所有请求使用 cookie 鉴权, 不需要 OAuth App。

pub mod cipher;
pub mod client;
pub mod compat;
pub mod driver;
pub mod open;
pub mod error;
pub mod types;

pub use client::Client;
pub use driver::Item115;
pub use open::{OpenClient, OpenCreds};
pub use error::{Error, Result};
