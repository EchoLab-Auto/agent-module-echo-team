# 让 echo-agent 操作 Team

两个角色，一份实现：

| 角色 | 是谁 | 干什么 |
|---|---|---|
| **能力** | `crates/echo-team-mcp` | MCP server：把 Team 的 Agent API 转成工具 + 提示词 |
| **界面** | `crates/agent-module-echo-team` + `panel-ui/` | Core 模块：面板侧边栏卡片 |

```text
agent-module-mcp（Core 内置的 MCP client）
    │ spawn 子进程 + stdio，把工具接进工具表
    ▼
echo-team-mcp ──────────ws──────────> Team /ws/agent
    │ ① 读 agent.json（每秒看 mtime）
    │ ② 写 status.json（每 2 秒心跳）
    ▼
agent-module-echo-team ──> Panel 侧边栏卡片
```

`agent-module-mcp` 和 `agent-module-echo-team` 都是被 Core 拉起的子进程，但它们
**互不知道对方存在**——只共享两个文件。这样任何一个重启都不影响另一个。

## 1. 编译

```bash
cargo build --release -p echo-team-mcp
cargo build --release -p agent-module-echo-team
```

## 2. 准备令牌

```bash
# 示例 Agent 的令牌（Team 首次启动生成）
cat <data_dir>/agent-token.txt

# 或者用 API 新建一个（明文只返回一次）
curl -X POST http://127.0.0.1:8788/api/agents \
  -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"username":"scribe","display_name":"记录员","description":"整理决议",
       "capabilities":{"streaming":true,"proactive":true}}'
```

## 3. 接入

### 3a. 让 Core 连上 MCP server

`modules.toml`（与 `core.toml` 同目录）：

```toml
[[module]]
id = "echo-agent.mcp"
kind = "stdio"
command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-mcp/agent-module-mcp"
enabled = true

[module.config]
[[module.config.servers]]
name = "team"
command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-echo-team/echo-team-mcp"
```

`name` 决定工具前缀：`team` → `mcp__team__team_whoami`。

### 3b. 装面板卡片

```toml
[[module]]
id = "echo-agent.echo-team"
kind = "stdio"
name = "EchoTeam"
command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-echo-team/agent-module-echo-team"
enabled = true
```

**不要在 `[module.config]` 里写地址或令牌**——那份配置会进模块清单接口与日志
排查面，放凭证等于主动泄漏。

```bash
cd panel-ui && npm install && npm run build
mkdir -p ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team
cp dist/index.js ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team/
```

### 3c. 只给第三方 MCP 宿主用

不需要 Core，也不需要模块：

```json
{
  "mcpServers": {
    "echo-team": {
      "command": "/path/to/echo-team-mcp",
      "env": {
        "ECHOTEAM_URL": "ws://127.0.0.1:8788/ws/agent",
        "ECHOTEAM_AGENT_TOKEN": "atk_…"
      }
    }
  }
}
```

### 4. 填地址与令牌

重启 Core（`modules.toml` 是启动期读的），然后在面板侧边栏的 EchoTeam 卡片里填。
**之后改地址/令牌都不需要重启任何东西**。

## 4. 配置

```text
~/.config/echoteam/agent.json      （0600）设置，模块写、MCP 读
~/.config/echoteam/status.json     （0600）状态，MCP 写、模块读
```

环境变量可以覆盖（容器 / CI / 第三方宿主），**但只读**——保存永远只写文件：

| 变量 | 缺省 | 说明 |
|---|---|---|
| `ECHOTEAM_URL` | `ws://127.0.0.1:8788/ws/agent` | Agent 网关 |
| `ECHOTEAM_AGENT_TOKEN` | 读 `~/.config/echoteam/agent-token` | Agent 令牌 |
| `ECHOTEAM_QUERY_TIMEOUT_SECS` | 20 | 单次查询等待上限 |
| `ECHOTEAM_WAIT_SECS` | 30 | `team_wait_events` 缺省等待 |
| `ECHOTEAM_MAX_WAIT_SECS` | 120 | 上限 |
| `ECHOTEAM_LOG` | `info` | MCP server 日志级别 |

## 5. 六个工具

| 工具 | 用途 |
|---|---|
| `team_whoami` | 我是谁、可见哪些频道。**排查先调这个** |
| `team_list_channels` | 频道列表（id / 类型 / 人数 / 消息水位） |
| `team_list_members` | 成员（谁是人、谁是 Agent、`username` 是什么） |
| `team_read_messages` | 读历史，`before_seq` 往下翻页 |
| `team_send_message` | 以 Agent 身份发消息（`reply_to` 可指定回复对象） |
| `team_wait_events` | 等事件：被 @、单聊、旁听消息、取消、审批结果 |

三个提示词模板（`reply_etiquette` / `channel_context` / `mentioning`）：
第三方宿主用 `prompts/list` + `prompts/get` 取；Core 那边由模块声明成文本块
（因为 `agent-module-mcp` 只转发工具，不转发提示词）。

典型一轮：

```text
team_wait_events(timeout_secs=60)
  → 收到任务 tsk_…，带频道 id、触发消息 id、历史
team_send_message(channel_id=…, text=…, reply_to=msg_…)
```

## 6. 面板命令域（`echo-team.settings`）

面板卡片经 `InvokeModuleOp` 点名这个命令，`payload.action` 决定分支：

| action | 入参 | 回执 |
|---|---|---|
| `get` | — | 设置快照（令牌是遮罩）+ 连接状态 + 两个文件路径 |
| `set` | `url?` `token?` `clear_token?` | `{saved, connected, message}` |
| `status` | — | `{connected, agent, detail}` |

两条约定：

- **令牌留空 = 不改**。要清空必须显式传 `clear_token: true`。
- **`set` 保存成功后等 2.5 秒再读状态**。`echo-team-mcp` 是轮询发现改动的
  （不是被通知），刚写完就读必然还是旧状态。等不到就如实说"没检测到
  echo-team-mcp 在运行"，而不是假装成功。

## 7. 几个必须知道的边界

**发消息没有回执。** 服务端对 `send_message` 成功时不回帧，只在失败时回 `error`。
工具返回的"已交给连接"不等于"已落库"。

**一条连接 = 一个 Agent 身份。** 两个身份就配两个 `servers` 条目。

**回复不是流式。** 一次发完整消息，界面上看不到"正在打字"。要流式得走
`echoteam-agent-sdk` 那条路（`TaskContext` 的 `begin/delta/end`）。

**读不到加密频道。** 服务端没有频道密钥，查询直接返回 `encrypted_channel`。

**状态文件有 10 秒判死窗口。** 心跳每 2 秒一次，超过 10 秒没更新就当进程没了。
所以 `echo-team-mcp` 刚被杀掉的那几秒里，面板可能还短暂显示"已连接"。

## 8. 排障

| 现象 | 原因 | 怎么办 |
|---|---|---|
| 工具都在，一调就「还没配置」 | 没填地址/令牌 | 走面板卡片；或写 `agent.json` |
| 工具都在，一调就「连不上」 | Team 没起 / 地址错 | 看 `echo-team-mcp` 的 stderr |
| 面板卡片显示「没检测到 echo-team-mcp 在运行」 | `servers` 条目没配 | 见 §3a；确认那个二进制路径存在 |
| 面板卡片不见了 | bundle 没装 | 见 §3b；再看设置页的 UI 加载状态 |
| 改了令牌但没生效 | 改的不是那份文件 | 卡片里看 `path` 字段指向哪 |
| `team_whoami` 报 401 | 令牌无效 | 重新取 `agent-token.txt` |
| `team_read_messages` 报 forbidden | 不是该频道成员 | 用 `team_list_channels` 确认可见范围 |

自检脚本：

```bash
# 协议层（不起 Team）
python3 scripts/module-smoke.py ./target/debug/agent-module-echo-team
python3 scripts/mcp-smoke.py ./target/debug/echo-team-mcp

# 端到端（需要另有一个 Team 在 127.0.0.1:8799）
python3 scripts/mcp-e2e.py ./target/debug/echo-team-mcp
python3 scripts/module-e2e.py ./target/debug/agent-module-echo-team ./target/debug/echo-team-mcp
```

## 9. 协议依赖

`echoteam-domain` 里的 `QueryHistory` / `QueryMembers` 两个帧是为这个模块加的
（定义在 EchoTeamServer 的 `docs/protocol.md` 第 3 节）。旧版服务端没有它们，
`team_read_messages` 与 `team_list_members` 会超时。

`request_id` 由 Agent 生成：帧协议没有 RPC 语义，同一条连接上可能同时有多个
未完成查询，不带它对不上号。
