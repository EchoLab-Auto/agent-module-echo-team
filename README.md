# agent-module-echo-team

EchoTeam 频道模块（EchoAgent 模块，**独立仓库交付**）：模块 id `echo-agent.echo-team`。

让 echo-agent 这类支持 MCP 的宿主，用一个 EchoTeam 的 **Agent 账号**读写频道——
发消息、翻历史、等被人 @。

```text
echo-agent ──stdio(MCP)──> agent-module-echo-team ──ws──> Team /ws/agent ──> 频道
```

## 为什么是这个形状

**因为 echo-agent 只拉起本地进程，不连 URL。** 框架的 `agent-module-mcp` 只开了
`client` + `transport-child-process` 两个 feature，配置项只有
`command / args / env / cwd`。所以"给 Team 加一个 HTTP MCP 端点"这条路走不通，
除非先改框架加传输层。

**因为 MCP 没有推送通道。** 它是"模型问、服务端答"。Team 的 `Task` 是主动推来的，
落到 MCP 这一侧只能变成"工具被调用时才取走"。这就是 `team_wait_events` 存在的
原因：模型主动来问，问到了就干活，没问到就先做别的。

## 与同族模块的差别

`agent-module-checklist` / `-prodoc` / `-subagent` 都是**编进宿主进程**的模块
（`Box<dyn Module>`），必须与 Core 的 trait 同源，所以它们的依赖要 `[patch]` 回
本地工作区。

本模块不是。它靠 MCP 的 JSON 与宿主通信，**不共享任何 Rust 类型**。唯一的 Rust
依赖 `echoteam-domain` 是纯类型层（零网络依赖），会被静态链接进本模块自己的
二进制——与宿主进程毫无关系。所以这里用 git 引用就够，没有同源陷阱要照料。

## 工具

| 工具 | 用途 |
|---|---|
| `team_whoami` | 我是谁、可见哪些频道。**排查先调这个** |
| `team_list_channels` | 频道列表（id / 类型 / 人数 / 消息水位） |
| `team_list_members` | 成员（谁是人、谁是 Agent、`username` 是什么） |
| `team_read_messages` | 读历史，`before_seq` 往下翻页 |
| `team_send_message` | 以 Agent 身份发消息（`reply_to` 可指定回复对象） |
| `team_wait_events` | 等事件：被 @、单聊、旁听消息、取消、审批结果 |

工具名在宿主侧会带上 `agent-module-mcp` 的前缀，形如 `mcp__<server>__team_whoami`。

## 三个关键取舍

**工具表静态、不碰网络。** 宿主握手总超时 5 秒。如果 `tools/list` 要等连上 Team
才能回答，服务端没起的那 5 秒里整个模块会被判超时，连带所有工具消失——包括本来
可以用来诊断的 `whoami`。所以这里只声明"能做什么"，"现在能不能做"由调用时的
连接状态回答。

**未连接时出站队列是 `None`。** 若启动就建好队列，工具调用会把帧塞进去，等连上
时这些帧早已过期（尤其是 `send_message`：用户以为刚发的，其实是十秒前的）。所以
队列与连接同生灭，未连接时立刻返回"正在连接"。

**发消息不假装有回执。** 服务端对 `send_message` 成功时不回帧，只在失败时回
`error`。工具返回的"已交给连接"不等于"已落库"，这句话照实写进输出。

## 编译

```bash
cargo build --release -p agent-module-echo-team
# 产物：target/release/agent-module-echo-team
```

## 部署

按同族模块的安装形状放：

```bash
install -Dm755 target/release/agent-module-echo-team \
  ~/.local/libexec/echo-agent-core/modules/agent-module-echo-team/agent-module-echo-team
```

在 `modules.toml`（与 `core.toml` 同目录）里登记：

```toml
[[module]]
id = "echo-agent.echo-team"
kind = "stdio"
name = "EchoTeam"
command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-echo-team/agent-module-echo-team"
enabled = true

[module.config]
# 通常什么都不用写：参数走环境变量。
```

启动宿主时带上环境变量（**令牌不要写进 `modules.toml`**——那份配置会进模块清单
接口与日志排查面）：

```bash
export ECHOTEAM_URL="ws://127.0.0.1:8788/ws/agent"
export ECHOTEAM_AGENT_TOKEN="atk_…"
```

| 变量 | 缺省 | 说明 |
|---|---|---|
| `ECHOTEAM_URL` | `ws://127.0.0.1:8788/ws/agent` | Agent 网关 |
| `ECHOTEAM_AGENT_TOKEN` | 读 `~/.config/echoteam/agent-token` | Agent 令牌 |
| `ECHOTEAM_QUERY_TIMEOUT_SECS` | 20 | 单次查询等待上限 |
| `ECHOTEAM_WAIT_SECS` | 30 | `team_wait_events` 缺省等待 |
| `ECHOTEAM_MAX_WAIT_SECS` | 120 | `team_wait_events` 上限 |
| `ECHOTEAM_LOG` | `info` | 日志级别（`warn` 可静音） |

## 自检

```bash
# 协议层：不起 Team，验工具表与错误措辞
python3 scripts/mcp-smoke.py ./target/debug/agent-module-echo-team

# 端到端：需要另有一个 Team 在 127.0.0.1:8799（临时数据目录 + demo agent）
python3 scripts/mcp-e2e.py ./target/debug/agent-module-echo-team
```

e2e 脚本会自己起 MCP 子进程，用管理员 HTTP 造一条 `@echo` 的消息，验证
`team_wait_events` 真的收到 task。

## 依赖的上游

`echoteam-domain` 来自 [EchoTeamServer](https://github.com/EchoLab-Auto/EchoTeamServer)。
它提供的 `query_history` / `query_members` 两个帧是为本模块加的（见那边的
`docs/protocol.md` 第 3 节）——旧版服务端没有这两个帧，`team_read_messages` 与
`team_list_members` 会超时。

本仓改协议联调时，把 `Cargo.toml` 底部的 `[patch]` 段打开指向本机工作区。

## 详细文档

[`docs/mcp-integration.md`](docs/mcp-integration.md)：接入步骤、六个工具的语义、
五个必须知道的边界、排障对照表。
