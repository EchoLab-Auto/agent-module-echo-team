# agent-module-echo-team

EchoTeam 频道相关的两件东西（**独立仓库交付**）：

| crate / 目录 | 是什么 | 谁拉起它 |
|---|---|---|
| `crates/echo-team-mcp` | **MCP server**：把 Team 的 Agent API 转成 MCP 工具 + 提示词 | Core 的 `agent-module-mcp`（以及 Claude Desktop 等） |
| `crates/agent-module-echo-team` | **Core 模块**：面板侧边栏卡片（改地址/令牌、看状态） | `modules.toml` 的 `kind = "stdio"` 条目 |
| `panel-ui/` | 卡片的 ES bundle | Panel 运行期 `import()` |

```text
agent-module-mcp（Core 内置的 MCP client）
    │ spawn 子进程 + stdio，把工具接进工具表
    ▼
echo-team-mcp ──────────ws──────────> Team /ws/agent
    │ ① 读 agent.json（每秒看 mtime）
    │ ② 写 status.json（每 2 秒心跳）
    ▼
agent-module-echo-team ──> Panel 侧边栏卡片
    │ ① 写 agent.json（面板改了设置）
    │ ② 读 status.json（显示连没连上）
    │ ③ 把提示词模板交给 Core
```

## 为什么这么切

**能力和界面分开。** 工具是"模型能做什么"，由 MCP 定义；卡片是"人怎么配置它"，
由 Core 模块提供。合在一起要么两套工具定义，要么一个模块里塞一个 MCP client
（Core 里已经有一个了）。

**模块不连 Team。** 服务端同一个 agent 只保留最后一条连接。模块要是也连一条，
两个客户端会互相踢——那比"看不到状态"严重得多。所以连接只有 `echo-team-mcp`
一条，模块通过两个文件跟它协作。

**提示词为什么要经过模块。** `agent-module-mcp` 目前只转发 MCP 的工具，不转发
`prompts`。所以提示词进不了 Core 的提示词装配，得由模块声明成文本块——但正文
取自 `echo_team_mcp::prompts::TEMPLATES`，同一个常量，不是另一份副本。

## 工具

| 工具 | 用途 |
|---|---|
| `team_whoami` | 我是谁、可见哪些频道。**排查先调这个** |
| `team_list_channels` | 频道列表（id / 类型 / 人数 / 消息水位） |
| `team_list_members` | 成员（谁是人、谁是 Agent、`username` 是什么） |
| `team_read_messages` | 读历史，`before_seq` 往下翻页 |
| `team_send_message` | 以 Agent 身份发消息（`reply_to` 可指定回复对象） |
| `team_wait_events` | 等事件：被 @、单聊、旁听消息、取消、审批结果 |

工具名由 `agent-module-mcp` 按配置拼：`mcp__<servers[].name>__<工具名>`。
下面的例子用 `team` 作 server 名，工具就叫 `mcp__team__team_whoami`。

## 提示词

三个模板，作为文本块进 Core 的提示词装配（每轮现取，改模板不必重装模块）：

| 名字 | 内容 |
|---|---|
| `reply_etiquette` | 在 Team 里发言的规矩（怎么回、什么时候用 `reply_to`、不确定就说不确定） |
| `channel_context` | 读历史的取舍（默认 30 条、靠 `next_before_seq` 决定要不要继续翻） |
| `mentioning` | 怎么正确 @ 人（`@username`，不是显示名或 id） |

## 接入

### 1. 让 Core 连上 MCP server

在 `modules.toml` 的 `echo-agent.mcp` 那一条下加一个 server：

```toml
[[module]]
id = "echo-agent.mcp"
kind = "stdio"
command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-mcp/agent-module-mcp"
enabled = true

[module.config]
# …这条下面加：
[[module.config.servers]]
name = "team"
command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-echo-team/echo-team-mcp"
```

`name` 决定工具前缀（`team` → `mcp__team__team_whoami`）。

### 2. 装模块（面板卡片）

```toml
[[module]]
id = "echo-agent.echo-team"
kind = "stdio"
name = "EchoTeam"
command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-echo-team/agent-module-echo-team"
enabled = true
```

**不要在 `[module.config]` 里写地址或令牌**——那份配置会进模块清单接口与日志
排查面。

### 3. 装卡片 bundle

```bash
cd panel-ui && npm install && npm run build
mkdir -p ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team
cp dist/index.js ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team/
```

### 4. 重启 Core，然后在卡片里填地址与令牌

重启是给 `modules.toml` 的改动用的。之后**改地址/令牌都不用重启**：卡片写文件
→ `echo-team-mcp` 一秒内发现 → 重连。

## 配置：一个文件，两个进程读

```text
~/.config/echoteam/agent.json      （0600）设置，模块写、MCP 读
~/.config/echoteam/status.json     （0600）状态，MCP 写、模块读
```

三个理由不把它放进 `modules.toml`：

1. **凭证**。`[module.config]` 会进模块清单接口与日志排查面，放令牌等于主动泄漏。
2. **变更频率**。改 `modules.toml` 要重启 Core；换 Team 地址应该是点两下的事。
3. **真值唯一**。两处都写，面板改的和文件里写的迟早打架。

环境变量可以覆盖（容器 / CI / 第三方宿主），**但只读**——保存永远只写文件：

| 变量 | 说明 |
|---|---|
| `ECHOTEAM_URL` | Agent 网关地址 |
| `ECHOTEAM_AGENT_TOKEN` | Agent 令牌 |
| `ECHOTEAM_QUERY_TIMEOUT_SECS` | 单次查询等待上限（缺省 20） |
| `ECHOTEAM_WAIT_SECS` | `team_wait_events` 缺省等待（缺省 30） |
| `ECHOTEAM_MAX_WAIT_SECS` | 上限（缺省 120） |
| `ECHOTEAM_LOG` | MCP server 日志级别 |

## 面板卡片

侧边栏出现一张「EchoTeam」卡片：服务端地址、Agent 令牌、「保存并连接」、
「刷新状态」。保存后**不用重启 Core**：卡片写文件 → `echo-team-mcp` 一秒内
发现（mtime 轮询）→ 重连 → 状态文件跟上 → 卡片显示「已连接」。

三个设计细节：

- **令牌从不回传明文**。卡片里能看到的是 `atk_12…cdef` 这样的遮罩 + `has_token`
  布尔。把凭证再吐回浏览器等于把它写进 DevTools 历史。
- **`connected` 来自 `echo-team-mcp` 的心跳**，不是"面板觉得应该连上了"。心跳
  超过 10 秒没更新就当作"没在运行"——服务器崩了、进程也没了的时候，面板不会
  拿着最后一条"已连接"骗人。
- **地址不匹配的旧状态视为未知**。用户刚把地址从 A 改成 B，那份关于 A 的"已
  连接"是过时信息，不能拿来显示。

## 编译与安装

```bash
cargo build --release -p echo-team-mcp -p agent-module-echo-team

DEST=~/.local/libexec/echo-agent-core/modules/agent-module-echo-team
install -Dm755 target/release/echo-team-mcp            "$DEST/echo-team-mcp"
install -Dm755 target/release/agent-module-echo-team   "$DEST/agent-module-echo-team"

# 面板 UI（可选：不做这一步就没有侧边栏卡片，其余功能不受影响）
cd panel-ui && npm install && npm run build
mkdir -p ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team
cp dist/index.js ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team/
```

改完 `modules.toml` 或装了面板 bundle 都要重启 Core（模块清单是启动期读的；
卡片本身改设置不需要重启）。

## 自检

```bash
# ① 模块协议层：不起 Team，验握手、贡献清单、未配置时的错误措辞
python3 scripts/module-smoke.py ./target/debug/agent-module-echo-team

# ② 两个进程的协作：模块写设置 → MCP 自己发现 → 模块读状态
python3 scripts/module-e2e.py ./target/debug/agent-module-echo-team ./target/debug/echo-team-mcp

# ③ MCP server 自身（含热重载与状态文件）
python3 scripts/mcp-smoke.py ./target/debug/echo-team-mcp
python3 scripts/mcp-e2e.py ./target/debug/echo-team-mcp
```

②③ 需要另有一个 Team 在 `127.0.0.1:8799`（临时数据目录 + demo agent）。

`mcp-e2e.py` 里有一段专门验热重载：先写一个连不上的地址，进程起来后再改文件，
不重启进程，确认它自己换到新地址并连上。`module-e2e.py` 验两个进程的配合：
模块 `set` 写文件 → MCP 发现 → 状态文件变成"已连接" → 模块 `get` 读得到。

## 依赖的上游

`echoteam-domain` 来自 [EchoTeamServer](https://github.com/EchoLab-Auto/EchoTeamServer)
（纯类型层，零网络依赖）。它提供的 `query_history` / `query_members` 两个帧是
为这个模块加的——旧版服务端没有它们，`team_read_messages` 与 `team_list_members`
会超时。

改协议联调时，把 `Cargo.toml` 底部的 `[patch]` 段打开指向本机工作区。

## 几个必须知道的边界

**发消息没有回执。** 服务端对 `send_message` 成功时不回帧，只在失败时回 `error`。
工具返回的"已交给连接"不等于"已落库"。

**一条连接 = 一个 Agent 身份。** 两个身份就在 `echo-agent.mcp` 下配两个
`servers` 条目（不同 `name`、不同令牌），各自指向一个 `echo-team-mcp`。

**回复不是流式。** 一次发完整消息，界面上看不到"正在打字"。要流式得走
`echoteam-agent-sdk` 那条路。

**读不到加密频道。** 服务端没有频道密钥，查询直接返回 `encrypted_channel`。

## 详细文档

[`document/`](document/index.md) 是一个 ProDoc 文档群（每个 `.md` 是画布上一个框）：

| 文档 | 写什么 |
|---|---|
| [架构](document/architecture.md) | 三方分工、为什么模块不自己连 Team、提示词为什么要绕一道 |
| [设置与状态文件](document/settings-store.md) | 两个单向文件、优先级、热重载、10 秒判死 |
| [MCP server](document/mcp-server.md) | 六个工具、三个提示词、连接与重连 |
| [Core 模块](document/module.md) | 贡献清单、面板命令域、为什么不声明工具 |
| [面板卡片](document/panel-card.md) | 卡片结构、数据通路、状态口径、令牌遮罩 |
| [接入与排障](document/integration.md) | 安装步骤、`modules.toml`、环境变量、对照表 |

改了文档先跑一遍结构自查（等价于 Core 的 `prodoc_check`，离线版）：

```bash
python3 scripts/prodoc-check.py
```
