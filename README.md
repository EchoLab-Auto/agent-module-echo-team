# agent-module-echo-team

两种接入方式，**同一个 Agent 身份只选一种**。同时连接会互相挤掉。

- Core：`agent-module-echo-team` 自己连接 `/ws/agent`，向 Core 注册 `echoteam` 实例、六个工具、提示词和面板入口。任务通过 `core_api.submit_input` 交给 Core，回复调用 `team_send_message`。
- 第三方 MCP 宿主：启动 `echo-team-mcp`，通过 stdio 使用七个工具和提示词。不需要 Core。

两个入口共享工具实现。不同身份应使用不同的配置目录。

## 工具

| 工具 | 用途 |
|---|---|
| `team_whoami` | 我是谁、可见哪些频道。**排查先调这个** |
| `team_list_channels` | 频道列表（id / 类型 / 人数 / 消息水位） |
| `team_list_members` | 成员（谁是人、谁是 Agent、`username` 是什么） |
| `team_read_messages` | 读历史，`before_seq` 往下翻页 |
| `team_send_message` | 以 Agent 身份发消息（`reply_to` 可指定回复对象） |
| `team_send_file` | 以 Agent 身份发图片 / 文件（上传本机文件；可带 `text` / `reply_to`） |
| `team_wait_events` | 等事件：被 @、单聊、旁听消息、取消、审批结果 |

`team_wait_events` 仅用于独立 MCP。Core 实例由 hook 接收任务，不主动轮询。

## 附件（图片 / 文件）

**收**：消息里带 `Block::Attachment` 时：

- 服务端把附件清单写进给 Agent 的指令正文（名称 / MIME / 大小 / 下载地址）；
- 模块把任务交给 Core 之前，用 Agent 自己的令牌（`atk_…`）把附件下载到本机：
  - 图片（`image/*`）交给 Core 媒体库（`core_api.store_media`），以 `/media/<id>`
    引用放进 `images` —— 视觉模型可以直接看到；
  - 所有附件落盘到 `$ECHO_MODULE_DATA_DIR/downloads/`，绝对路径放进 `files` ——
    模型可以用文件 / shell 工具读取；
- `team_read_messages` 与 `team_wait_events` 的输出同样附带附件清单。

下载失败或超过大小上限的附件只在对应 `files` 条目里带 `error`，不拦整条消息。

**发**：`team_send_file(channel_id, path, name?, text?, reply_to?)` 用同一个 Agent
令牌 `POST /api/attachments?channel_id=…&filename=…` 上传本机文件（≤32 MB，MIME
按扩展名推断），再把 `Block::Attachment` 放进消息发出。服务端对 Agent 上传的要求
比人类多两条：必须带 `channel_id`，且必须能在这个频道发言。

## 提示词

四个模板作为文本块进入 Core：

| 名字 | 内容 |
|---|---|
| `reply_etiquette` | 在 Team 里发言的规矩（怎么回、什么时候用 `reply_to`、不确定就说不确定） |
| `channel_context` | 读历史的取舍（默认 30 条、靠 `next_before_seq` 决定要不要继续翻） |
| `mentioning` | 怎么正确 @ 人（`@username`，不是显示名或 id） |
| `hook_transport` | 收到 hook 后用发送工具回复触发消息 |

## 接入

### 1. 在 modules.toml 注册模块（从旧版本迁移时删除同身份的 MCP server 条目）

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

### 2. 装卡片 bundle

```bash
cd panel-ui && npm install && npm run build
mkdir -p ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team
cp dist/index.js ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team/
```

### 3. 重启 Core，然后在卡片里填地址与令牌

重启是给 `modules.toml` 的改动用的。之后**改地址/令牌都不用重启**：卡片写文件
→ 模块一秒内发现 → 重连。

## 配置

`ECHOTEAM_CONFIG_DIR` 可指定配置根目录。其下 `echoteam/agent.json` 保存设置，`echoteam/status.json` 记录连接心跳。

### 多个 EchoTeam 身份并存（多 Agent）

一个 EchoTeam 账号 = 一条 `[[module]]` 条目 = 一个模块进程。让两个 Agent
（例如 `alice` 与 `Coder-002`）同时在线，各加一条条目、各用一档配置：

```toml
# 默认档：模块 id = echo-agent.echo-team，实例名 = echoteam，配置在 echoteam/agent.json
[[module]]
id = "echo-agent.echo-team"
kind = "stdio"
name = "EchoTeam"
enabled = true
command = "/path/to/agent-module-echo-team"

# 具名档：模块 id = echo-agent.echo-team.<profile>，实例名 = echoteam-<profile>
[[module]]
id = "echo-agent.echo-team.coder-002"
kind = "stdio"
name = "EchoTeam（Coder-002）"
enabled = true
command = "/path/to/agent-module-echo-team"
env = { ECHOTEAM_PROFILE = "coder-002", ECHOTEAM_PERSONA = "Coder-002" }
```

| 维度 | 默认档（无 `ECHOTEAM_PROFILE`） | 具名档 `ECHOTEAM_PROFILE=<p>` |
|---|---|---|
| 模块 id（manifest / 文本块键 / 工具包） | `echo-agent.echo-team` | `echo-agent.echo-team.<p>` |
| Core 模块实例名（`InstanceContribution.name`） | `echoteam` | `echoteam-<p>` |
| 归属人格（`ECHOTEAM_PERSONA`，缺省 `Alice`） | `Alice` | 显式写，如 `Coder-002` |
| 设置 / 状态文件 | `echoteam/{agent,status}.json` | `echoteam/profiles/<p>/{agent,status}.json` |
| 模块数据目录（`ECHO_MODULE_DATA_DIR`） | `modules/echo-agent.echo-team/` | `modules/echo-agent.echo-team.<p>/` |
| WS 连接 | 一条 | 各自一条（互不顶替） |

隔离靠四层：

1. **进程**：每个档一个模块进程，崩溃/重连互不影响；
2. **配置**：各自的 `agent.json` / `status.json`，改一档的令牌不会覆盖另一档；
3. **会话**：实例名 ≠ 平台名（`echoteam`）时 Core 在 SessionKey 上带 `account`
   维度（`echoteam:group:<频道>:<用户>@echoteam-<p>`），两人的对话历史不串；
4. **人格与工具**：实例按 `ECHOTEAM_PERSONA` 归属人格；每个 persona 只拿到
   自己那档实例的 `team_*` 工具（工具包标签 = 该档模块 id）。人格的
   `enabled_modules` 要列出自己的档（如 `echo-agent.echo-team.coder-002`），
   才会收到该档的提示词文本块。

面板卡片读 `state.modules` 找出全部 `echo-agent.echo-team*` 模块，顶部出现档
选择条，切换后可分别编辑地址与令牌（各自调用自己那条模块的
`echo-team.settings`）。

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
| `ECHOTEAM_PROFILE` | 配置档名（多身份并存；空 = 默认档） |
| `ECHOTEAM_PERSONA` | 该档实例归属的 Core 人格（仅 `agent-module-echo-team` 读；缺省 `Alice`） |

## 面板卡片

侧边栏出现一张「EchoTeam」卡片：服务端地址、Agent 令牌、「保存并连接」、
「刷新状态」。保存后**不用重启 Core**：卡片写文件 → 模块一秒内
发现（mtime 轮询）→ 重连 → 状态文件跟上 → 卡片显示「已连接」。

三个设计细节：

- **令牌从不回传明文**。卡片里能看到的是 `atk_12…cdef` 这样的遮罩 + `has_token`
  布尔。把凭证再吐回浏览器等于把它写进 DevTools 历史。
- **`connected` 来自模块的心跳**，不是"面板觉得应该连上了"。心跳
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

# ② 单进程实例：保存配置、验证心跳归属、发消息并查库、切换地址
python3 scripts/module-e2e.py ./target/debug/agent-module-echo-team

# ③ MCP server 自身（含热重载与状态文件）
python3 scripts/mcp-smoke.py ./target/debug/echo-team-mcp
python3 scripts/mcp-e2e.py ./target/debug/echo-team-mcp
```

两个 e2e 脚本需要单独的 demo 服务 `127.0.0.1:8799`。模块测试可用 `ET_TEST_TOKEN_FILE` 指定 demo 令牌文件。

## 依赖的上游

`echoteam-domain` 来自 [EchoTeamServer](https://github.com/EchoLab-Auto/EchoTeamServer)
（纯类型层，零网络依赖）。它提供的 `query_history` / `query_members` 两个帧是
为这个模块加的——旧版服务端没有它们，`team_read_messages` 与 `team_list_members`
会超时。

改协议联调时，把 `Cargo.toml` 底部的 `[patch]` 段打开指向本机工作区。

## 几个必须知道的边界

**发消息没有回执。** 服务端对 `send_message` 成功时不回帧，只在失败时回 `error`。
工具返回的"已交给连接"不等于"已落库"。

**一条连接 = 一个 Agent 身份。** Core 路线多身份 = 多条 `[[module]]` 条目（同一个
二进制、不同 `ECHOTEAM_PROFILE` / `ECHOTEAM_PERSONA`，见上「多个 EchoTeam 身份
并存」）；第三方 MCP 宿主就在 `servers` 下配多条，各自指向一个 `echo-team-mcp`。

**回复不是流式。** 一次发完整消息，界面上看不到"正在打字"。要流式得走
`echoteam-agent-sdk` 那条路。

**读不到加密频道。** 服务端没有频道密钥，查询直接返回 `encrypted_channel`。

## 详细文档

[`document/`](document/index.md) 是一个 ProDoc 文档群（每个 `.md` 是画布上一个框）：

| 文档 | 写什么 |
|---|---|
| [架构](document/architecture.md) | 两条接入路线、为什么同一个身份只走一条连接、实例 hook |
| [设置与状态文件](document/settings-store.md) | 两个单向文件、多档目录、优先级、热重载、10 秒判死 |
| [MCP server](document/mcp-server.md) | 七个工具、四个提示词、连接与重连 |
| [Core 模块](document/module.md) | 贡献清单、实例 hook、面板命令域 |
| [面板卡片](document/panel-card.md) | 卡片结构、数据通路、状态口径、令牌遮罩 |
| [接入与排障](document/integration.md) | 安装步骤、`modules.toml`、环境变量、对照表 |

改了文档先跑一遍结构自查（等价于 Core 的 `prodoc_check`，离线版）：

```bash
python3 scripts/prodoc-check.py
```
