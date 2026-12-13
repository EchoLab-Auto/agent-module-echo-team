//! 进程内的 MCP 会话：一侧是 MCP server（`echoteam-mcp`），另一侧是本模块。
//!
//! # 为什么在进程内跑一遍 MCP，而不是直接调函数
//!
//! 因为它解决了一个具体的责任归属问题：**"有哪些工具、有哪些提示词"到底
//! 该由谁定义？**
//!
//! - 直接调函数 → 定义在模块里，第三方宿主想要就得再抄一份；
//! - 进程内跑 MCP → 定义在 server 里，模块只是**问出来再转交**。
//!
//! 于是同一份 `echoteam-mcp` crate 既能编成独立二进制给 Claude Desktop 用，
//! 也能被本模块内嵌，两边永远看到同一批工具与提示词。
//!
//! # 为什么不会拖慢握手
//!
//! MCP server 的 `tools/list` 是**静态表**，不等 Team 连上（那是它自己的
//! 后台任务）。所以这里的握手是毫秒级——不涉及网络、不涉及子进程。
//! 宿主那 5 秒的握手预算绰绰有余。
//!
//! # 换设置时怎么办
//!
//! 整代重建：丢掉旧的 `RunningService`（它 drop 时会关掉会话并让 WS 断开），
//! 用新设置起新一代。不做"热改字段"——两代之间不存在半新半旧的状态。

use std::sync::Arc;
use std::time::Duration;

use echoteam_mcp::{Client, LinkHandle, McpServer};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, GetPromptRequestParams, GetPromptResult, JsonObject,
    PaginatedRequestParams, Prompt, Tool,
};
use rmcp::service::{Peer, RunningService};
use rmcp::service::RoleClient;
use rmcp::ServiceExt;
use tokio::sync::{Mutex, RwLock};

use crate::config::Settings;

/// 一次 MCP 会话的连接与目录（工具 + 提示词）。
///
/// 拿着它就意味着"这一代会话活着"——`_service` drop 时会关连接。
pub struct Session {
    pub tools: Vec<Tool>,
    pub prompts: Vec<Prompt>,
    peer: Peer<RoleClient>,
    /// 保活：字段名带下划线是有意的，不要在重构时"清理"掉它。
    _service: RunningService<RoleClient, ()>,
    /// 监督循环的停止句柄：drop 掉这一代会话时，连它的 WS 循环一起停。
    /// 不持有的话，改一次设置就多一个用旧令牌连旧地址的循环。
    _link: LinkHandle,
}

impl Session {
    /// 调一个工具。
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Option<JsonObject>,
    ) -> Result<CallToolResult, String> {
        let mut params = CallToolRequestParams::new(name.to_string());
        params.arguments = arguments;
        self.peer
            .call_tool(params)
            .await
            .map_err(|error| format!("MCP 调用失败：{error}"))
    }

    /// 取一份提示词正文。
    pub async fn get_prompt(&self, name: &str) -> Result<GetPromptResult, String> {
        // `GetPromptRequestParams` 是 non_exhaustive：只能用构造函数
        self.peer
            .get_prompt(GetPromptRequestParams::new(name.to_string()))
            .await
            .map_err(|error| format!("取提示词失败：{error}"))
    }
}

/// MCP 会话的所有者：按当前设置维护一代会话，设置变了就重建。
pub struct McpHost {
    settings: RwLock<Settings>,
    session: RwLock<Option<Arc<Session>>>,
    /// 重建闸：两次并发的 `apply` 不能交叉建出两代会话。
    gate: Mutex<()>,
}

impl McpHost {
    /// 用初始设置建好第一代会话。
    ///
    /// 失败时**不返回错误**，只是没有会话：模块照样挂上，工具表为空，而
    /// `whoami` 之类的调用会拿到一句明确的"还没连上"。把模块启动失败当成
    /// 配置错误来报，会让"填错一个地址"变成"整个模块消失"。
    pub async fn start(settings: Settings) -> Self {
        let host = Self {
            settings: RwLock::new(settings.clone()),
            session: RwLock::new(None),
            gate: Mutex::new(()),
        };
        match host.connect(&settings).await {
            Ok(session) => {
                tracing::info!(
                    tools = session.tools.len(),
                    prompts = session.prompts.len(),
                    "MCP 会话就绪"
                );
                *host.session.write().await = Some(Arc::new(session));
            }
            Err(error) => tracing::error!(%error, "MCP 会话建立失败"),
        }
        host
    }

    /// 当前设置的一份快照。
    pub async fn settings(&self) -> Settings {
        self.settings.read().await.clone()
    }

    /// 当前会话（`None` = 没连上 / 没配置）。
    pub async fn session(&self) -> Option<Arc<Session>> {
        self.session.read().await.clone()
    }

    /// 换设置并重建会话。返回新会话的目录规模，供面板显示。
    pub async fn apply(&self, settings: Settings) -> anyhow::Result<(usize, usize)> {
        let _guard = self.gate.lock().await;
        *self.settings.write().await = settings.clone();

        // 先断开旧的：同一条 Team 连接上，同一个 agent 只允许一条，新连接
        // 建起来之前必须把旧的放掉，否则服务端会把新连接顶掉旧连接、旧连接
        // 又反过来重连——两个客户端互相踢。
        *self.session.write().await = None;

        let session = self.connect(&settings).await?;
        let sizes = (session.tools.len(), session.prompts.len());
        *self.session.write().await = Some(Arc::new(session));
        Ok(sizes)
    }

    /// 起一代会话：duplex 管道 + 服务端任务 + 客户端握手 + 拉目录。
    async fn connect(&self, settings: &Settings) -> anyhow::Result<Session> {
        if let Some(reason) = settings.missing() {
            anyhow::bail!("{reason}");
        }

        // 64 KiB：帧里会走消息历史，太小会频繁背压；太大纯属浪费。
        let (server_io, client_io) = tokio::io::duplex(64 * 1024);

        let link = settings.link_config();
        let client = Client::new(&link);
        let handle = client.spawn();
        let server = McpServer::new(client, link);
        // 服务端跑在后台：它自己管 WS 连接与重连，本模块不碰那一层。
        tokio::spawn(async move {
            let handler = server;
            match ServiceExt::serve(handler, server_io).await {
                Ok(service) => {
                    if let Err(error) = service.waiting().await {
                        tracing::warn!(%error, "MCP 服务端会话异常结束");
                    }
                }
                Err(error) => tracing::warn!(%error, "MCP 服务端握手失败"),
            }
        });

        let service = tokio::time::timeout(HANDSHAKE_BUDGET, ().serve(client_io))
            .await
            .map_err(|_| anyhow::anyhow!("MCP 客户端握手超时（{}s）", HANDSHAKE_BUDGET.as_secs()))??;

        let tools = service
            .list_tools(Some(PaginatedRequestParams::default()))
            .await?
            .tools;
        let prompts = service
            .list_prompts(Some(PaginatedRequestParams::default()))
            .await?
            .prompts;

        Ok(Session {
            tools,
            prompts,
            peer: service.peer().clone(),
            _service: service,
            _link: handle,
        })
    }
}

/// 进程内握手预算。
///
/// 不走网络、不拉子进程，正常情况下是毫秒级。给 3 秒是为了兜住"宿主机极慢"
/// 这种极端情况，同时留在宿主 5 秒握手超时之内——超了就说明有东西卡死了，
/// 报错比默默挂住有用。
const HANDSHAKE_BUDGET: Duration = Duration::from_secs(3);

/// 供 `config` 测试用：把设置转成 MCP 参数时不能丢字段。
#[cfg(test)]
mod tests {
    use super::*;
    use echoteam_mcp::LinkConfig;

    #[test]
    fn 设置到链路参数不丢字段() {
        let settings = Settings {
            url: "ws://example/ws/agent".into(),
            token: "atk_x".into(),
            query_timeout_secs: 7,
            wait_secs: 11,
            max_wait_secs: 13,
        };
        let link: LinkConfig = settings.link_config();
        assert_eq!(link.url, "ws://example/ws/agent");
        assert_eq!(link.token, "atk_x");
        assert_eq!(link.query_timeout_secs, 7);
        assert_eq!(link.default_wait_secs, 11);
        assert_eq!(link.max_wait_secs, 13);
    }
}
