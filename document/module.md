---
prodoc: true
id: module
title: "Core 模块（agent-module-echo-team）"
x: 348
y: 384
link: []
---

# Core 模块：`agent-module-echo-team`

> **定位**：本文写 `crates/agent-module-echo-team` 这个 crate 在 Core 路线里长什么样——它向 Core 声明什么、实例 hook 怎么工作、面板命令域怎么工作。上层动机见 [架构](./architecture.md)；卡片那一侧见 [面板卡片](./panel-card.md)。

## 身份与贡献

| 项 | 值 |
|---|---|
| 模块 id | `echo-agent.echo-team` |
| `kind` | `tool` |
| 名称 | `EchoTeam` |
| 形态 | `kind = "stdio"`（进程外，独立二进制） |
| 自述身份 | `manifest_claim`：id + name + `package = 自身` |

贡献清单四类：

| 贡献 | 内容 | 给谁 |
|---|---|---|
| `Text` × 4 | `echo-agent.echo-team:prompt:*` 四个文本块键 | 模型的提示词装配 |
| `Command` × 1 | `echo-team.settings` | 面板（`InvokeModuleOp`） |
| `Custom{kind:"panel_ui"}` × 1 | 扩展 id = 模块 id，bundle 路径 + `sdk_version` | Panel |
| `Custom{kind:"echo-agent.instance"}` × 1 | 实例 `echoteam`（platform 同值）、`display_name = EchoTeam`、`persona = Alice`、6 个工具 | Core 的实例系统 / hook |

实例的 `tools` 与 MCP 同一份 schema：`echo_team_mcp::tools::instance_decls(模块 id)`
从 `tools::all()` 派生 5 个（去掉 `team_wait_events`），只有 `team_send_message` 标
`visible_reply`。`package` 用模块 id：persona 的 `enabled_modules` 白名单里有它，
换成别的名字会被模块门控摘掉工具。`manifest_claim` 报 `kind = "tool"` 与
`package = "echo-agent.echo-team"`：宿主的 persona 门控读 `kind`，包级启停读
`package`。

## 实例与 hook

`on_ready` 里做四件事：存下 `HostClient`、启动 Team 连接监督循环、起
`watch_config` 与 `publish_status`、起入站泵（`spawn_inbound_pump`）。

```text
Team ──AgentOutbound::Task──> 入站泵
    ──task_to_wire（IncomingMessage）──> core_api.submit_input
    ──> Core 每实例串行 worker ──> AgentMessageHook ──> 一轮 turn
```

- 反压（有界队列满）时小步退避重试 3 次；重试耗尽只记日志并丢任务。
- `task_to_wire` 的 `channel` 一律按 group 形态（单聊频道也有自己的 id），`content`
  用服务端给的 `task.instruction`，`metadata` 带 task_id / channel_id / message_id /
  turn_index 等字段，供模型拼 `team_send_message`。
- 实例 op 由 Core 以 `<instance>:<op>` 寻址：`echoteam:start` / `echoteam:stop` 回 ok，
  `echoteam:custom` 是工具调用的统一入口（`method` = 工具名），不在 6 个实例工具里的
  一律 `unknown_tool`。

**为什么实例工具里没有 `team_wait_events`**：实例路径是 hook 驱动的，事件队列由入站泵
独占消费——同一事件只能有一个消费者。再给模型一个等待工具，它会从同一个队列里"抢"
走 Task 当文本读，两条消费路径互为竞态。它只保留在没有 hook 的独立 MCP 那条路上。

## 面板命令域

`echo-team.settings` 三个动作，`payload.action` 决定分支：

| action | 入参 | 回执 |
|---|---|---|
| `get` | — | 设置快照（令牌是遮罩）+ 连接状态 + 两个文件路径 |
| `set` | `url?` `token?` `clear_token?` | `{saved, connected, message}` |
| `status` | — | `{connected, agent, detail}` |

两条约定：

- **令牌留空 = 不改**。要清空必须显式传 `clear_token: true`。这个约定必须两侧一致：卡片那边"令牌输入框留空表示不修改"，模块这边也是这么理解的。
- **未知动作报错**，不静默当成 `get`。静默降级会让面板的拼写错误表现成"点了没反应"。

## 保存与状态回读

`set` 的动作顺序是刻意的：

```text
1. 读当前设置 → 合并入参 → 写文件（原子 + 0600）
2. 等最多 2.5 秒，轮询状态文件
3. 按状态如实回话
```

第 2 步不能省。模块自己也是**轮询**发现设置文件改动的（不是被通知），状态心跳又是
每 2 秒一次，刚写完就读必然还是旧状态。

等待窗口 2.5 秒是算出来的：看设置的循环每秒一次，写状态每 2 秒一次，所以"点保存 →
看到结果"最快也要一秒多。给到 2.5 秒够走完两轮，又不至于让面板转圈转得让人以为卡死。

`set` **永远算保存成功**，连不上是另一件事：设置是真写进去了，用户改天网络好了就通，
不该因为一次连接失败就让他重新输一遍令牌。连不上的原因写进 `message`。

三种结果分别对应三种动作：

| 情况 | 回执 | 用户该做什么 |
|---|---|---|
| 等到了"已连接" | 已保存并连上 | 无 |
| 等到了"未连接" | 设置已保存，但还没连上：<原因> | 看原因（地址错 / Team 没起 / 令牌失效） |
| 状态文件一直不新鲜 | 设置已保存，暂未收到当前地址的连接状态：查 EchoTeam 模块日志 | 确认模块在跑、看模块日志 |

第三种和第二种必须分开：一个是"配置问题"，一个是"没装对 / 模块没在跑"，混成一句话会让人对着一个填好的表单怀疑人生。

## 提示词正文从哪来

`invoke` 收到 `echo-agent.echo-team:prompt:<name>` 时，正文取自 `echo_team_mcp::prompts::body`——同一个常量源。

拿不到会话时给**空字符串**而不是报错：提示词是锦上添花，装配不该因为一个模板缺失就整体失败。

## 边界

- **一条连接**。Team 连接由本进程持有（Core 路线）；`echo-team-mcp` 只在第三方宿主路线里被拉起。
- **状态心跳归本模块**。`runtime::publish_status` 每 2 秒写 `status.json`，面板命令域读它。
- **不缓存**。设置与状态每次都读盘。
- **多身份 = 多条 `[[module]]` 条目**。一个模块进程 = 一个 Agent 身份：具名档由 `ECHOTEAM_PROFILE` 派生模块 id（`echo-agent.echo-team.<p>`）、实例名（`echoteam-<p>`）与配置目录（`echoteam/profiles/<p>/`）；`ECHOTEAM_PERSONA` 决定归属人格。进程、配置、会话（`account` 维度）、工具与提示词四个层面各自隔离。
