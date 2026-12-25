//! `echo-team-mcp` —— EchoTeam 的 MCP server（独立入口）。
//!
//! 给 Core 的 `agent-module-mcp`（以及 Claude Desktop / Cursor 等第三方宿主）
//! 用：一侧说 MCP（stdio），另一侧长连 Team 的 `/ws/agent`。
//!
//! ```text
//! agent-module-mcp ──stdio(MCP)──> echo-team-mcp ──ws──> Team /ws/agent ──> 频道
//! ```
//!
//! # 配置从哪来
//!
//! | 来源 | 用途 |
//! |---|---|
//! | `~/.config/echoteam/agent.json`（0600） | 主来源。面板侧边栏卡片写的就是它 |
//! | 环境变量 | 覆盖（容器 / CI / 第三方宿主） |
//!
//! 本进程**只读**配置文件，并且每秒看一次它的 mtime：面板改完立刻重连，
//! 不用重启 Core，更不用重启本进程。
//!
//! **令牌不进 `modules.toml`**：那份配置会进模块清单接口与日志排查面。
//!
//! # 一个附带的产出
//!
//! 本进程把连接状态写进 `~/.config/echoteam/status.json`（每 2 秒一次）。
//! 面板卡片读它来显示"连上没有"——它自己不能连 Team（同一个 agent 只保留最后
//! 一条连接，两个客户端会互相踢）。详见 [`status`](crate::status)。
//!
//! # 日志
//!
//! 帧只走 stdout（MCP 的传输），日志一律走 stderr。往 stdout 写一个字符都会
//! 破坏帧格式。

use anyhow::Context;
use echo_team_mcp::{config, runtime, status, Client, McpServer};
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

    let settings = config::Config::load();
    tracing::info!(
        url = %settings.url,
        configured = settings.is_ready(),
        path = %config::settings_path().display(),
        profile = %config::profile(),
        "echo-team-mcp 启动"
    );

    let client = Client::new(settings);
    // 连接放后台常驻：Team 没起时进程照样活着，工具返回「正在连接」而不是崩溃。
    // 句柄活到进程结束（`_link`），drop 即关连接。
    let _link = client.spawn();
    // 面板改完设置 → 这里自己发现并重连
    runtime::watch_config(client.clone());
    // 把连接状态写给面板读
    runtime::publish_status(client.clone());

    let handler = McpServer::new(client);
    let service = rmcp::ServiceExt::serve(handler, rmcp::transport::stdio())
        .await
        .context("MCP 握手失败")?;
    // 正常收尾时删掉状态文件：不留一条"已连接"骗下一任读取者。
    // `waiting()` 返回的是退出原因（Closed / Cancelled / TransportClosed），
    // 都是正常结束，不需要转成错误。
    if let Ok(reason) = service.waiting().await {
        tracing::info!(?reason, "MCP 会话结束");
    }
    status::clear();
    Ok(())
}
