//! EchoTeam 的 MCP server（工具 + 提示词）。
//!
//! # 两种使用方式，一份实现
//!
//! | 用法 | 入口 | 场景 |
//! |---|---|---|
//! | 独立进程 | `echoteam-mcp` 二进制 + stdio | Claude Desktop / Cursor 等第三方 MCP 宿主 |
//! | 被内嵌 | [`McpServer`] + 任意 `AsyncRead/AsyncWrite` | `agent-module-echo-team` 在进程内跑一遍 MCP |
//!
//! 第二种不是为了炫技：它让 **MCP 成为模块能力的真实来源**——模块自己不认识
//! "有哪些工具、有哪些提示词"，它是从 MCP 这边问来的，再原样转交给宿主。
//! 于是工具/提示词只有一处定义，嵌进 Core 与给第三方宿主用永远是同一份。
//!
//! # 分工
//!
//! - [`client`]：连 Team 的 `/ws/agent`（这一层与 MCP 无关，是传输）
//! - [`tools`]：六个工具的定义（MCP `Tool`）
//! - [`prompts`]：提示词模板（MCP `Prompt`）
//! - [`server`]：把上面三样装成 `ServerHandler`
//!
//! 日志一律走 stderr：stdout 是 MCP 的帧通道。

pub mod client;
pub mod config;
pub mod prompts;
pub mod server;
pub mod tools;

pub use client::{Client, LinkHandle};
pub use config::Config as LinkConfig;
pub use server::TeamServer as McpServer;

/// 本 crate 在 MCP `serverInfo` 里报的名字。
pub const SERVER_NAME: &str = "echoteam-mcp";
/// 版本（跟随 workspace）。
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
