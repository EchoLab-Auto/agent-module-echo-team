//! `echoteam-mcp` —— EchoTeam 的 MCP server（独立入口）。
//!
//! 给第三方 MCP 宿主（Claude Desktop / Cursor）用：一侧说 MCP（stdio），
//! 另一侧长连 Team 的 `/ws/agent`。
//!
//! ```text
//! 第三方宿主 ──stdio(MCP)──> echoteam-mcp ──ws──> Team /ws/agent ──> 频道
//! ```
//!
//! `agent-module-echo-team`（Core 模块）用的是**同一份实现**，只是不走进程
//! 边界——它在自己进程里起一遍 MCP，把工具与提示词问出来再转交给 Core。
//! 详见 [`echoteam_mcp`](index.html) 的 crate 文档。
//!
//! # 配置（环境变量，不是 modules.toml）
//!
//! | 变量 | 缺省 | 作用 |
//! |---|---|---|
//! | `ECHOTEAM_URL` | `ws://127.0.0.1:8788/ws/agent` | Agent 网关地址 |
//! | `ECHOTEAM_AGENT_TOKEN` | 读令牌文件 | Agent 令牌 |
//! | `ECHOTEAM_QUERY_TIMEOUT_SECS` | 20 | 单次查询等待上限 |
//! | `ECHOTEAM_WAIT_SECS` | 30 | `team_wait_events` 缺省等待 |
//! | `ECHOTEAM_MAX_WAIT_SECS` | 120 | `team_wait_events` 最长等待 |
//!
//! 令牌不进 `modules.toml`：那份配置会进模块清单接口与日志排查面，放凭证
//! 等于主动泄漏（框架 `modules.example.toml` 里也写了这条）。
//!
//! # 日志
//!
//! 帧只走 stdout（MCP 的传输），日志一律走 stderr。往 stdout 写一个字符都会
//! 破坏帧格式。

use anyhow::Context;
use echoteam_mcp::{config, Client, McpServer};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 日志走 stderr：stdout 是 MCP 的帧通道，混进一行日志就会让客户端解析失败
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("ECHOTEAM_LOG").unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let config = config::Config::from_env().context("读取运行参数失败")?;
    tracing::info!(url = %config.url, "echoteam-mcp 启动");

    let client = Client::new(&config);
    // 连接放后台常驻：服务端没起时进程照样活着，工具返回「正在连接」而不是崩溃。
    // 句柄活到进程结束（`_link`），drop 即关连接——这里不需要手动停。
    let _link = client.spawn();

    let handler = McpServer::new(client, config);
    let service = rmcp::ServiceExt::serve(handler, rmcp::transport::stdio())
        .await
        .context("MCP 握手失败")?;
    service.waiting().await.context("MCP 会话异常结束")?;
    Ok(())
}
