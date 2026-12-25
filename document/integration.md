---
prodoc: true
id: integration
title: "接入与排障"
x: 348
y: 720
link: []
---

# 接入与排障

> **定位**：面向操作的一篇——怎么把模块和面板装进去、`modules.toml` 写什么、环境变量有哪些、出问题先看哪。设计原理不在这里，见 [架构](./architecture.md)。

## 编译与安装

```bash
cargo build --release -p echo-team-mcp -p agent-module-echo-team

DEST=~/.local/libexec/echo-agent-core/modules/agent-module-echo-team
install -Dm755 target/release/echo-team-mcp          "$DEST/echo-team-mcp"
install -Dm755 target/release/agent-module-echo-team "$DEST/agent-module-echo-team"

# 面板卡片（不做这一步就没有侧边栏卡片，其余功能不受影响）
cd panel-ui && npm install && npm run build
mkdir -p ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team
cp dist/index.js ~/.local/libexec/echo-agent-panel/panel-extensions/echo-agent.echo-team/
```

Core 路线只需要 `agent-module-echo-team`；`echo-team-mcp` 留给第三方 MCP 宿主。

## 接入

### 一、在 `modules.toml` 注册 EchoTeam 模块

```toml
[[module]]
id = "echo-agent.echo-team"
kind = "stdio"
name = "EchoTeam"
command = "/home/me/.local/libexec/echo-agent-core/modules/agent-module-echo-team/agent-module-echo-team"
enabled = true
```

**从旧版本迁移**：删掉 `echo-agent.mcp` 下同身份的 `servers` 条目（以前指向
`echo-team-mcp` 的那条）。不删就是两个客户端抢同一条连接，互相顶掉。

**不要在 `[module.config]` 里写地址或令牌**——那份配置会进模块清单接口与日志排查面。理由见 [设置与状态文件](./settings-store.md)。

改完要重启 Core（模块清单是启动期读的）。之后改地址 / 令牌**都不需要**重启任何东西。

### 二、只给第三方 MCP 宿主用

不需要 Core，也不需要模块，直接让宿主拉起 `echo-team-mcp`：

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

同一个 Agent 身份不要同时配给 Core 模块和第三方宿主。

### 三、拿一个 Agent 令牌

```bash
# 示例 Agent 的令牌（Team 首次启动生成）
cat <data_dir>/agent-token.txt

# 或者用 API 新建一个（明文只返回一次）
curl -X POST http://127.0.0.1:8788/api/agents \
  -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"username":"scribe","display_name":"记录员","description":"整理决议",
       "capabilities":{"streaming":true,"proactive":true}}'
```

## 环境变量

| 变量 | 缺省 | 说明 |
|---|---|---|
| `ECHOTEAM_URL` | `ws://127.0.0.1:8788/ws/agent` | Agent 网关 |
| `ECHOTEAM_AGENT_TOKEN` | 读 `~/.config/echoteam/agent-token` | Agent 令牌 |
| `ECHOTEAM_QUERY_TIMEOUT_SECS` | 20 | 单次查询等待上限 |
| `ECHOTEAM_WAIT_SECS` | 30 | `team_wait_events` 缺省等待（仅独立 MCP） |
| `ECHOTEAM_MAX_WAIT_SECS` | 120 | 上限 |
| `ECHOTEAM_LOG` | `info` | `echo-team-mcp` 日志级别 |
| `ECHOTEAM_CONFIG_DIR` | 按 XDG / 宿主目录推断 | 配置根目录，见 [设置与状态文件](./settings-store.md) |
| `ECHOTEAM_PROFILE` | 空（默认档） | 配置档名；具名档的配置在 `echoteam/profiles/<p>/`，模块 id / 实例名也按它派生 |
| `ECHOTEAM_PERSONA` | `Alice` | 该档实例归属的 Core 人格（仅 `agent-module-echo-team` 读） |

环境变量可以覆盖文件，**但只读**——保存永远只写文件。

## 排障对照

| 现象 | 原因 | 怎么办 |
|---|---|---|
| 工具都在，一调就「还没配置」 | 没填地址 / 令牌 | 走面板卡片；或直接写 `agent.json` |
| 工具都在，一调就「连不上」 | Team 没起 / 地址错 | Core 路线看模块日志；独立宿主看 `echo-team-mcp` 的 stderr |
| 卡片显示「暂未收到当前地址的连接状态」 | 模块没连上 / 状态文件没更新 | 看 EchoTeam 模块日志；确认 `agent-module-echo-team` 在跑 |
| `@` 了但没人回 | 实例没有注册 / 旧 `servers` 条目没删 | 查 Core 日志里的 `submit_input`；删掉旧 `servers` 条目 |
| Core 实例里没有 `team_wait_events` | 正常：hook 泵独占事件队列 | 收到 `<echoteam_message_hook>` 用 `team_send_message` 回复 |
| 卡片不见了 | bundle 没装 / 版本不匹配 | 见上文安装步骤；再看设置页的 UI 加载状态 |
| 改了令牌但没生效 | 改的不是那份文件 | 卡片状态行下面有 `path` 字段，看它指向哪 |
| 连上新 Agent 后旧 Agent 掉线 | 两个身份共用了一份 `agent.json`（同一档） | 新身份要单独一条 `[[module]]` 条目 + 独立 `ECHOTEAM_PROFILE`，各自一档 |
| `team_whoami` 报 401 | 令牌无效 | 重新取 `agent-token.txt` |
| `team_read_messages` 报 forbidden | 不是该频道成员 | 用 `team_list_channels` 确认可见范围 |
| 发了消息界面没有 | 服务端拒绝了 | 独立 MCP 调 `team_wait_events` 看有没有 `error` 事件；Core 路线看模块日志 |

## 自检脚本

四个脚本，两个层次：

```bash
# 协议层：不起 Team，验握手与贡献清单、工具表、错误措辞
python3 scripts/module-smoke.py ./target/debug/agent-module-echo-team
python3 scripts/mcp-smoke.py ./target/debug/echo-team-mcp

# 端到端：需要另有一个 Team 在 127.0.0.1:8799（临时数据目录 + demo agent）
python3 scripts/module-e2e.py ./target/debug/agent-module-echo-team
python3 scripts/mcp-e2e.py ./target/debug/echo-team-mcp
```

两个 e2e 各验一件事：

- `module-e2e.py` 验**单进程实例**：模块自己持有连接——保存配置、验证心跳归属、发消息并查库、切换地址。
- `mcp-e2e.py` 验**独立 MCP 的热重载**：先写一个连不上的地址，进程起来后改文件，不重启进程，确认它自己换到新地址并连上；同时核对状态文件的 `connected` / `pid` / `url`。

所有脚本都用临时配置目录（`ECHOTEAM_CONFIG_DIR` / `XDG_CONFIG_HOME`），不会碰真实的 `~/.config/echoteam`。模块 e2e 可用 `ET_TEST_TOKEN_FILE` 指定 demo 令牌文件。

## 协议依赖

`echoteam-domain` 里的 `QueryHistory` / `QueryMembers` 两个帧是为这个仓库加的（定义在 EchoTeamServer 的 `docs/protocol.md` 第 3 节）。旧版服务端没有它们，`team_read_messages` 与 `team_list_members` 会超时。

`request_id` 由 Agent 生成：帧协议没有 RPC 语义，同一条连接上可能同时有多个未完成查询，不带它对不上号。

改协议联调时，把根 `Cargo.toml` 底部的 `[patch]` 段打开指向本机工作区。
