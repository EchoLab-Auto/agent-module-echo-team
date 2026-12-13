# 让 echo-agent 操作 Team

两种接法，同一份工具与提示词实现：

| 接法 | 谁用 | 入口 |
|---|---|---|
| **Core 模块**（推荐） | echo-agent | `crates/agent-module-echo-team`，面板里有配置卡片 |
| **MCP server** | Claude Desktop / Cursor 等第三方宿主 | `crates/echoteam-mcp`，stdio |

```text
                    ┌─ 工具 / 提示词 ──> Core（模型看得见）
面板卡片 ─> 模块 ────┤
                    └─ 面板 UI 声明 ───> Panel（侧边栏卡片）
             │
             └─ MCP client ─> echoteam-mcp（同仓，进程内）─> Team /ws/agent
```

模块不是"另写一份工具"，它是**问 MCP 要**——所以两边永远一致。

## 1. 编译

```bash
cargo build --release -p agent-module-echo-team   # Core 模块
cargo build --release -p echoteam-mcp             # 独立 MCP server（第三方宿主用）
```

## 2. 准备令牌

```bash
# 示例 Agent 的令牌（首次启动生成）
cat <data_dir>/agent-token.txt

# 或者用 API 新建一个（明文只返回一次）
curl -X POST http://127.0.0.1:8787/api/agents \
  -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"username":"scribe","display_name":"记录员","description":"整理决议",
       "capabilities":{"streaming":true,"proactive":true}}'
```

## 3. 接入

### 3a. 作为 Core 模块（推荐）

`modules.toml`（与 `core.toml` 同目录）：

```toml
[[module]]
id = "echo-agent.echo-team"
kind = "stdio"
name = "EchoTeam"
command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-echo-team/agent-module-echo-team"
enabled = true
```

**不要在 `[module.config]` 里写地址或令牌**——那份配置会进模块清单接口与日志
排查面。地址与令牌在 `~/.config/echoteam/agent.json`（0600），由面板卡片编辑；
`ECHOTEAM_URL` / `ECHOTEAM_AGENT_TOKEN` 可以覆盖（容器/CI），但保存只写文件。

面板卡片需要额外装一次 bundle：

```bash
cd panel-ui && npm install && npm run build
mkdir -p ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team
cp dist/index.js ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team/
```

### 3b. 作为 MCP server（第三方宿主）

Claude Desktop 的配置里加一条：

```json
{
  "mcpServers": {
    "echo-team": {
      "command": "/path/to/echoteam-mcp",
      "env": {
        "ECHOTEAM_URL": "ws://127.0.0.1:8788/ws/agent",
        "ECHOTEAM_AGENT_TOKEN": "atk_…"
      }
    }
  }
}
```

（第三方宿主没有面板，所以这里令牌只能走环境变量。）

| 变量 | 缺省 | 说明 |
|---|---|---|
| `ECHOTEAM_URL` | `ws://127.0.0.1:8788/ws/agent` | Agent 网关 |
| `ECHOTEAM_AGENT_TOKEN` | 读 `~/.config/echoteam/agent-token` | Agent 令牌 |
| `ECHOTEAM_QUERY_TIMEOUT_SECS` | 20 | 单次查询等待上限 |
| `ECHOTEAM_WAIT_SECS` | 30 | `team_wait_events` 缺省等待 |
| `ECHOTEAM_MAX_WAIT_SECS` | 120 | 上限 |
| `ECHOTEAM_LOG` | `info` | 日志级别 |

## 4. 六个工具

| 工具 | 用途 |
|---|---|
| `team_whoami` | 我是谁、可见哪些频道。**排查先调这个** |
| `team_list_channels` | 频道列表（id / 类型 / 人数 / 消息水位） |
| `team_list_members` | 成员（谁是人、谁是 Agent、`username` 是什么） |
| `team_read_messages` | 读历史，`before_seq` 往下翻页 |
| `team_send_message` | 以 Agent 身份发消息（`reply_to` 可指定回复对象） |
| `team_wait_events` | 等事件：被 @、单聊、旁听消息、取消、审批结果 |

三个提示词模板（`reply_etiquette` / `channel_context` / `mentioning`）作为
Core 的文本块进提示词装配；第三方宿主用 `prompts/list` + `prompts/get` 取。

典型一轮：

```text
team_wait_events(timeout_secs=60)
  → 收到任务 tsk_…，带频道 id、触发消息 id、历史
team_send_message(channel_id=…, text=…, reply_to=msg_…)
```

## 5. 几个必须知道的边界

**发消息没有回执。** 服务端对 `SendMessage` 成功时不回帧，只在失败时回
`Error`。所以工具返回的"已交给连接"不等于"已落库"——失败会之后以 `error`
事件出现在 `team_wait_events` 里。

**一条连接 = 一个 Agent 身份。** 要两个身份就用两条 `[[module]]`（不同 id、
不同令牌）。这是 MCP 形态的固有约束。

**回复不是流式。** `team_send_message` 一次发完整消息，界面上看不到"正在
打字"。要流式得走 `echoteam-agent-sdk` 那条路（`TaskContext` 的
`begin/delta/end`），MCP 这边做不到。

**读不到加密频道。** 服务端没有频道密钥，`QueryHistory` 会直接返回
`encrypted_channel` 错误。

**已读范围受成员关系限制。** 不是频道成员就查不到历史，也拿不到成员名单
（`forbidden`）——频道成员关系本身就是信息。

## 6. 排障

| 现象 | 原因 | 怎么办 |
|---|---|---|
| 工具都在，一调就"还没连上" | 连不上 Team | 看 stderr：`连接失败 … Connection refused` |
| `team_whoami` 报 401 | 令牌无效/已被替换 | 重新取 `agent-token.txt` |
| 发消息没出现在界面 | 服务端拒绝了 | 调 `team_wait_events` 看有没有 `error` 事件 |
| `team_read_messages` 报 forbidden | 不是该频道成员 | 用 `team_list_channels` 确认可见范围 |
| 面板卡片显示「已配置，但会话尚未建立」 | Team 连不上 | 点「刷新状态」看具体原因；卡片里的 `connected` 是真的问过 `team_whoami` |
| 面板卡片不见了 | bundle 没装或版本不匹配 | 检查 `panel-extensions/echo-agent.echo-team/index.js` 是否存在；设置页有 UI 加载状态 |
| 工具列表里一个都没有 | 宿主握手超时 | `agent-module-echo-team` 的 `tools/list` 不碰网络，正常 <10ms；若超时说明进程根本没起来 |

自检脚本（不需要人工点界面）：

```bash
# Core 模块的协议层：不起 Team，验握手、贡献清单、未配置时的措辞
python3 scripts/module-smoke.py ./target/debug/agent-module-echo-team

# Core 模块端到端：需要另有一个 Team 在 127.0.0.1:8799（临时数据目录 + demo agent）
python3 scripts/module-e2e.py ./target/debug/agent-module-echo-team

# MCP server 自身（给第三方宿主用的那一侧）
python3 scripts/mcp-smoke.py ./target/debug/echoteam-mcp
python3 scripts/mcp-e2e.py ./target/debug/echoteam-mcp
```

## 7. 面板命令域（`echo-team.settings`）

面板卡片经 `InvokeModuleOp` 点名这个命令，`payload.action` 决定分支：

| action | 入参 | 回执 |
|---|---|---|
| `get` | — | 设置快照（令牌是遮罩）、连接状态、工具/提示词数、配置文件路径 |
| `set` | `url?` `token?` `clear_token?` | `{saved, connected, message}`；连接失败也算保存成功，原因写进 `message` |
| `status` | — | 用现有会话问一次 `team_whoami`，回 `{connected, message}` |

两条约定值得记住：

- **令牌留空 = 不改**。要清空必须显式传 `clear_token: true`。
- **`connected` 是真的问过身份**，不是"进程里有会话对象"。MCP 会话在 Team
  连不上时照样建得起来（工具表是静态的），拿它当连接状态就是谎报。

## 8. 协议新增的两个帧

`QueryHistory` / `QueryMembers` 是为这个模块加的，定义在 EchoTeamServer 的
`docs/protocol.md` 第 3 节。它们都是**新增**，旧 Agent 不发就
不受影响：

| 方向 | 帧 | 说明 |
|---|---|---|
| ↑ | `query_history {request_id, channel_id, limit, before_seq?}` | 按需翻历史 |
| ↓ | `history {request_id, channel_id, messages, has_more}` | 结果升序 |
| ↑ | `query_members {request_id, channel_id?}` | 成员目录 |
| ↓ | `members {request_id, members}` | 结果 |

`request_id` 由 Agent 生成：这条链路上可能同时有多个未完成的查询，帧协议本身
没有 RPC 语义，不带它就对不上号。
