//! `agent-module-echo-team` —— EchoTeam 频道模块的独立产物入口。
//!
//! 宿主经 `modules.toml` 的 `kind = "stdio"` 条目拉起它：
//!
//! ```toml
//! [[module]]
//! id = "echo-agent.echo-team"
//! kind = "stdio"
//! name = "EchoTeam"
//! command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-echo-team/agent-module-echo-team"
//! enabled = true
//! ```
//!
//! **配置不写在 `modules.toml` 里**：服务端地址与 Agent 令牌在
//! `~/.config/echoteam/agent.json`（0600），由面板侧边栏卡片编辑；环境变量
//! `ECHOTEAM_URL` / `ECHOTEAM_AGENT_TOKEN` 可以覆盖（容器/CI 场景）。
//!
//! # 它和 MCP 的关系
//!
//! 工具与提示词都来自 MCP（`echoteam-mcp`），本模块在自己进程里跑一遍 MCP
//! 把它们问出来，再转交给 Core。这样同一份 `echoteam-mcp` 既能编成独立
//! 二进制给第三方宿主用，也能被 Core 用上，两边永远是同一批工具。
//!
//! 而 **面板卡片是纯 MCP 给不了的那一块**——它需要"被 Core 挂载的模块"这个
//! 身份，这正是本 crate 存在的第二个理由。
//!
//! # 日志
//!
//! stdout 是模块协议的帧通道，日志一律走 stderr。

use agent_module_echo_team::{config, serve::EchoTeamModule};
use echo_module_sdk::serve_stdio;

#[tokio::main]
async fn main() {
    // stdout 归协议帧独占，日志混进去就是帧损坏
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let settings = config::load();
    tracing::info!(
        url = %settings.url,
        configured = settings.is_ready(),
        path = %config::path().display(),
        "agent-module-echo-team 启动"
    );

    if let Err(error) = serve_stdio(EchoTeamModule::start().await).await {
        tracing::error!(%error, "模块异常退出");
        std::process::exit(1);
    }
}
