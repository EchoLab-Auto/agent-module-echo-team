---
prodoc: true
id: mcp-server
title: "MCP server（echo-team-mcp）"
x: 348
y: 216
link: []
---

# MCP server：`echo-team-mcp`

> **定位**：本文写 `crates/echo-team-mcp` **这个 crate 本身**——它对外提供什么（工具、提示词）、怎么连 Team、怎么在运行中换配置。它在整条链里的位置见 [架构](./architecture.md)；两个文件的口径见 [设置与状态文件](./settings-store.md)。

## 身份与职责

| 项 | 值 |
|---|---|
| crate | `crates/echo-team-mcp` |
| 产物 | `echo-team-mcp` 二进制 + 同名 lib |
| 协议角色 | MCP **server**（stdio），给第三方 MCP 宿主 |
| 对下 | 长连 Team 的 `/ws/agent` |
| MCP `serverInfo.name` | `echo-team-mcp` |
| 谁拉起它 | 第三方 MCP 宿主（Claude Desktop / Cursor 等）；Core 不再拉起它 |

Core 路线只拉起 `agent-module-echo-team`。这个 crate 的库仍被模块复用（工具 schema、
提示词、`Client`、热重载与状态发布），二进制本身只在第三方宿主那条路线上跑。

| 模块 | 责任 |
|---|---|
| `client.rs` | 连 Team、重连、查询配对、配置热改 |
| `tools.rs` | 七个工具的定义（MCP `Tool`）；`instance_decls` 派生实例用的六个 |
| `prompts.rs` | 四个提示词模板（MCP `Prompt`，也是 Core 文本块的正文源） |
| `upload.rs` | 发图片 / 文件：`POST /api/attachments` 上传本机文件（Agent 令牌） |
| `server.rs` | 把上面几样装成 `ServerHandler`；`TeamServer::invoke_tool` 与实例入口共用 |
| `config.rs` | 设置文件 + 环境变量 |
| `status.rs` | 状态文件读写 |
| `runtime.rs` | 配置热重载与状态发布两个后台任务 |

## 工具与提示词

对外提供七个工具与四个提示词，都由本 crate 定义。Core 实例从 `instance_decls` 取
其中六个（去掉 `team_wait_events`）。

| 工具 | 用途 |
|---|---|
| `team_whoami` | 我是谁、可见哪些频道。**排查先调这个** |
| `team_list_channels` | 频道列表（id / 类型 / 人数 / 消息水位） |
| `team_list_members` | 成员（谁是人、谁是 Agent、`username` 是什么） |
| `team_read_messages` | 读历史，`before_seq` 往下翻页 |
| `team_send_message` | 以 Agent 身份发消息（`reply_to` 可指定回复对象） |
| `team_send_file` | 以 Agent 身份发图片 / 文件：先 `POST /api/attachments` 上传，再带 `Block::Attachment` 发消息（可带 `text` / `reply_to`） |
| `team_wait_events` | 等事件：被 @、单聊、旁听消息、取消、审批结果。仅独立 MCP 有 |

三条实现上的取舍：

- **工具表静态、不碰网络**。宿主握手总超时 5 秒，如果 `tools/list` 要等连上 Team 才能回答，服务端没起的那 5 秒里整个模块会被判超时，连带所有工具消失——包括本来可用于诊断的 `whoami`。所以这里只声明"能做什么"，"现在能不能做"由调用时的连接状态回答。
- **`team_read_messages` 与 `team_list_members` 会把 id 换成人名**。多一次往返换可读性：模型看到一串 `agt_…` 判断不出"这是我自己说的还是别人说的"。
- **发消息不假装有回执**。服务端对 `send_message` 成功时不回帧，只在失败时回 `error`。工具返回的"已交给连接"不等于"已落库"，这句话照实写进输出。

### 四个提示词

| 名字 | 内容 |
|---|---|
| `reply_etiquette` | 在 Team 里发言的规矩（怎么回、什么时候用 `reply_to`、不确定就说不确定） |
| `channel_context` | 读历史的取舍（默认 30 条、靠 `next_before_seq` 决定要不要继续翻） |
| `mentioning` | 怎么正确 @ 人（`@username`，不是显示名或 id） |
| `hook_transport` | 收到 `<echoteam_message_hook>` 时怎么回（payload 字段、用 `team_send_message` 回复、`reply_to` 取 `metadata.message_id`） |

模板**一律无参数**。MCP 的提示词可以带 `arguments`，但 Core 的文本块是静态文本，装配时没有"这次调用的参数"这个概念——带参数的模板塞进去只能填死缺省值，反而更误导。需要上下文的事（翻历史、找成员）交给工具去做。

正文由 `prompts::TEMPLATES` 这一个常量持有，`body()` 给不经过 MCP 的调用方（Core 模块的文本块）用。

## 连接与重连

连接放在后台监督任务里，进程不会因为 Team 没起就退出——退出会被宿主当成崩溃并按 backoff 重启，那会让"服务端还没起"变成一串崩溃日志。

四条不变量：

| 不变量 | 理由 |
|---|---|
| 未连接时出站队列是 `None` | 启动就建好队列的话，工具调用会把帧塞进去，等连上时这些帧早已过期（尤其是 `send_message`：用户以为刚发的，其实是十秒前的） |
| 注册帧直接写 socket，不经队列 | 队列里的帧必须排在注册之后，而那时候队列还没建 |
| 查询响应靠 `request_id` 配对 | 帧协议没有 RPC 语义，同一条连接上可能同时有多个未完成查询 |
| 登记等待者先于发帧 | 否则响应够快时会先到、发现没人等、然后被丢掉 |

心跳必须**立刻**回。等下次工具调用再回等于没回——服务端会认为这条连接已经死了。

Core 路线里同一个 `Client` 由模块持有，在 `on_ready` 里 `spawn()` 起监督循环。

## 热改与状态发布

改完设置不用重启任何东西：

```text
agent.json 的 mtime 变了
    → runtime::watch_config 读新配置
    → Client::reconfigure 判断"连接字段变了没有"
    → 变了就 bump 配置版本
    → 当前会话主动断开 → 监督循环用新地址重连
```

`reconfigure` 只在**连接字段**（地址、令牌、查询超时）变化时才重连；只改等待时长这类非连接设置，写回内存就够了，不必折腾连接。

退避期间也要能被叫醒：否则"关连接"要等到最长 30 秒之后。所以退避用的是 `select!` 而不是裸 `sleep`。

状态同步是同一组后台任务里的另一半：`runtime::publish_status` 每 2 秒把当前状态写进 `status.json`（`pid` / `url` / `connected` / `agent` / `detail` / 时间戳）。独立 MCP 路线里由本进程写；Core 路线里同一组函数由模块调用。细节见 [设置与状态文件](./settings-store.md)。

独立 MCP 进程正常收尾时删掉这个文件——不留一条"已连接"骗下一任读取者。

## 边界

- **一个进程 = 一个 Agent 身份**。第三方宿主多身份靠多个 `servers` 条目，各有各的令牌（可用 `ECHOTEAM_PROFILE` 让多条的配置文件也分档）。
- **不与 Core 模块同身份同时跑**。同一个 agent 只保留最后一条连接，两边会互相顶掉。
- **不转发 MCP 的通知**。规范里的 `notifications/*` 这条实现没做，Team 的事件只能靠 `team_wait_events` 拉。
- **读不到加密频道**。服务端没有频道密钥，查询直接返回 `encrypted_channel`。
- **不写设置文件**。它是 `agent.json` 的读者，写入口在 Core 模块那边。
