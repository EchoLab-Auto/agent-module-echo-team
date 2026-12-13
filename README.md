# agent-module-echo-team

EchoTeam 频道模块（EchoAgent 模块，**独立仓库交付**）：模块 id `echo-agent.echo-team`。

让 echo-agent 用一个 EchoTeam 的 **Agent 账号**读写频道——发消息、翻历史、等被 @；
**并且**在面板侧边栏有一张卡片，能直接改「连哪台 Team、用哪个身份」。

```text
                    ┌─ 工具 / 提示词 ──> Core（模型看得见）
面板卡片 ─> 模块 ────┤
                    └─ 面板 UI 声明 ───> Panel（侧边栏卡片）
             │
             └─ MCP client ─> echoteam-mcp（同仓，进程内）─> Team /ws/agent
```

## 本仓两个 crate

| crate | 是什么 | 谁用 |
|---|---|---|
| `crates/echoteam-mcp` | MCP **server**（六个工具 + 三个提示词） | 第三方 MCP 宿主（Claude Desktop / Cursor）；也被本模块内嵌 |
| `crates/agent-module-echo-team` | Core **模块**：把 MCP 的能力转交给 Core，另加面板卡片 | `modules.toml` 里的 `kind = "stdio"` 条目 |

**为什么模块要"连一遍 MCP"而不是直接调函数**：因为"有哪些工具、提示词怎么写"
该由 MCP 那边定义。模块只是问出来再转交，于是第三方宿主与 Core 看到的永远是
同一批东西——不存在"给 Claude 用的那份忘了同步"。

**而面板卡片是纯 MCP 给不了的**：它需要"被 Core 挂载的模块"这个身份。这正是
本模块存在的第二个理由。

## 工具

| 工具 | 用途 |
|---|---|
| `team_whoami` | 我是谁、可见哪些频道。**排查先调这个** |
| `team_list_channels` | 频道列表（id / 类型 / 人数 / 消息水位） |
| `team_list_members` | 成员（谁是人、谁是 Agent、`username` 是什么） |
| `team_read_messages` | 读历史，`before_seq` 往下翻页 |
| `team_send_message` | 以 Agent 身份发消息（`reply_to` 可指定回复对象） |
| `team_wait_events` | 等事件：被 @、单聊、旁听消息、取消、审批结果 |

工具名在 Core 侧就是上面这些（模块直接声明，不带 `mcp__` 前缀）；第三方宿主
通过 `echoteam-mcp` 连时，名字取决于它自己的 `servers[].name` 配置。

## 提示词

三个模板，作为文本块进 Core 的提示词装配（每轮现取，改模板不必重装模块）：

| 名字 | 内容 |
|---|---|
| `reply_etiquette` | 在 Team 里发言的规矩（怎么回、什么时候用 `reply_to`、不确定就说不确定） |
| `channel_context` | 读历史的取舍（默认 30 条、靠 `next_before_seq` 决定要不要继续翻） |
| `mentioning` | 怎么正确 @ 人（`@username`，不是显示名或 id） |

## 配置：不在 `modules.toml` 里

```toml
[[module]]
id = "echo-agent.echo-team"
kind = "stdio"
name = "EchoTeam"
command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-echo-team/agent-module-echo-team"
enabled = true
```

`modules.toml` **只留"跑不跑、跑哪个命令"**。地址与令牌在：

```
~/.config/echoteam/agent.json      （0600，模块自己写，面板卡片编辑）
```

三个理由：

1. **凭证**。`[module.config]` 会进模块清单接口与日志排查面，放令牌等于主动泄漏。
2. **变更频率**。改 `modules.toml` 要重启 Core；换 Team 地址应该是点两下的事。
3. **真值唯一**。两处都写，面板改的和文件里写的迟早打架。

环境变量可以覆盖（容器 / CI 用），但**只读**——保存永远只写上面那个文件：

| 变量 | 说明 |
|---|---|
| `ECHOTEAM_URL` | Agent 网关地址 |
| `ECHOTEAM_AGENT_TOKEN` | Agent 令牌 |
| `ECHOTEAM_QUERY_TIMEOUT_SECS` | 单次查询等待上限（缺省 20） |
| `ECHOTEAM_WAIT_SECS` | `team_wait_events` 缺省等待（缺省 30） |
| `ECHOTEAM_MAX_WAIT_SECS` | `team_wait_events` 上限（缺省 120） |

## 面板卡片

侧边栏出现一张「EchoTeam」卡片：服务端地址、Agent 令牌、「保存并连接」、
「刷新状态」。保存后**立即生效，不用重启 Core**——WS 连接归模块自己管，配置
一变就整代重建会话。

两个设计细节：

- **令牌从不回传明文**。卡片里能看到的是 `atk_12…cdef` 这样的遮罩 + `has_token`
  布尔。把凭证再吐回浏览器等于把它写进 DevTools 历史。
- **`connected` 是真的能问到身份**，不是"进程里有个会话对象"。MCP 会话在 Team
  连不上时照样建得起来（工具表是静态的），拿它当连接状态会让面板在服务器宕机
  时显示「已连接」。

## 编译与安装

```bash
cargo build --release -p agent-module-echo-team
install -Dm755 target/release/agent-module-echo-team \
  ~/.local/libexec/echo-agent-core/modules/agent-module-echo-team/agent-module-echo-team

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

# ② 模块端到端：需要另有一个 Team 在 127.0.0.1:8799（临时数据目录 + demo agent）
python3 scripts/module-e2e.py ./target/debug/agent-module-echo-team

# ③ MCP server 自身（给第三方宿主用的那一侧）
python3 scripts/mcp-smoke.py ./target/debug/echoteam-mcp
python3 scripts/mcp-e2e.py ./target/debug/echoteam-mcp
```

`module-e2e.py` 走的是完整链路：模块协议 → 进程内 MCP → WS → Team，包括用
面板命令域写入真实令牌、六个工具各跑一遍、`@echo` 后确认 `team_wait_events`
收到任务。

## 依赖的上游

`echoteam-domain` 来自 [EchoTeamServer](https://github.com/EchoLab-Auto/EchoTeamServer)
（纯类型层，零网络依赖）。它提供的 `query_history` / `query_members` 两个帧是
为这个模块加的——旧版服务端没有它们，`team_read_messages` 与 `team_list_members`
会超时。

改协议联调时，把 `Cargo.toml` 底部的 `[patch]` 段打开指向本机工作区。

## 几个必须知道的边界

**发消息没有回执。** 服务端对 `send_message` 成功时不回帧，只在失败时回 `error`。
工具返回的"已交给连接"不等于"已落库"。

**一条连接 = 一个 Agent 身份。** 两个身份就用两个模块条目（不同 id、不同令牌）。

**回复不是流式。** 一次发完整消息，界面上看不到"正在打字"。要流式得走
`echoteam-agent-sdk` 那条路。

**读不到加密频道。** 服务端没有频道密钥，查询直接返回 `encrypted_channel`。

## 详细文档

[`docs/mcp-integration.md`](docs/mcp-integration.md)：接入步骤、六个工具语义、
排障对照表、协议新增帧说明。
