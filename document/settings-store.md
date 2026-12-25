---
prodoc: true
id: settings-store
title: "设置与状态文件"
x: 648
y: 48
link: []
---

# 设置与状态文件

> **定位**：本文写 `agent.json`（设置）与 `status.json`（状态）这两个文件——它们为什么是文件而不是接口、优先级怎么排、热重载怎么发现变化、状态怎么判死。上层动机见 [架构](./architecture.md)；这两个文件在两侧的实现见 [MCP server](./mcp-server.md) 与 [Core 模块](./module.md)。

## 两个单向文件

```text
~/.config/echoteam/agent.json      0600   设置
~/.config/echoteam/status.json     0600   连接心跳
```

谁写谁读取决于走哪条路线，但**同一个身份只跑一条路线**：

| 路线 | `agent.json` | `status.json` |
|---|---|---|
| Core（模块实例） | 模块写（`set`） | 模块写（`publish_status`）、模块读 |
| 第三方 MCP 宿主 | `echo-team-mcp` 读 | `echo-team-mcp` 写 |

**每个文件只有一个写者**。这是刻意排的：

| 文件 | 写者 | 读者 | 如果两个都写会怎样 |
|---|---|---|---|
| `agent.json` | 设置写入口（模块的 `set`；或人手改文件） | 模块 / `echo-team-mcp` | 面板改的与进程内改的互相覆盖，且没人能说清生效的是哪次 |
| `status.json` | 持连接的那一侧（Core 是模块，独立 MCP 是 `echo-team-mcp`） | 模块（面板经命令域读） | 状态变成"谁最后写谁对"，而两边看到的连接状态本来就不同源 |

两条路线共用同一个配置目录会互相踩：Core 模块与第三方宿主同时拿着同一个令牌抢一条
连接，谁都被顶掉。多身份 / 两条路线要用不同的 `ECHOTEAM_CONFIG_DIR`。

## 多档目录（多个 EchoTeam 身份并存）

`ECHOTEAM_PROFILE` 非空时，上面两个文件搬到该档自己的子目录：

```text
~/.config/echoteam/agent.json                         默认档（无 ECHOTEAM_PROFILE）
~/.config/echoteam/status.json
~/.config/echoteam/profiles/<profile>/agent.json      具名档
~/.config/echoteam/profiles/<profile>/status.json
```

`<profile>` 经 `normalize_profile` 规整（只留 ASCII 字母数字、`-`、`_`，小写，
≤40 字符）。档与档之间完全隔离：每档一条 `[[module]]` 条目（模块 id
`echo-agent.echo-team.<profile>`）、一个模块进程、一条 WS 连接，对应的
`agent.json` / `status.json` 各写各的——改一档的令牌不会覆盖另一档。默认档的
路径与旧版本一字不差，升级不需要迁移。

## 为什么不放 `modules.toml`

三个理由，按重要性排：

1. **凭证**。`[module.config]` 会进模块清单接口与日志排查面——框架自己的 `modules.example.toml` 就写着这条。令牌放那里等于主动泄漏。
2. **变更频率**。改 `modules.toml` 要重启 Core；换 Team 地址应该是点两下的事。
3. **真值唯一**。两处都写，面板改的和文件里写的迟早打架。

所以 `modules.toml` 只留"跑不跑、跑哪个命令"。

## 热重载：为什么是轮询

改 `modules.toml` 要重启 Core；为了换一个令牌重启整个 Core 明显不成比例。所以持有连接的那一侧（Core 路线的模块、独立 MCP 的 `echo-team-mcp`）都调 `runtime::watch_config` 自己发现配置变了。

发现方式是**每秒 `stat` 一次**（mtime + 字节数），不是 inotify：

- `notify` 是个额外依赖，而 1 秒一次的 `stat` 代价可以忽略；
- 用户点完「保存并连接」到真的连上，多等半秒没人会察觉。

判"变了没有"用 `(mtime, len)` 而不是内容哈希：轮询每秒一次，读整个文件只为算哈希是浪费；而"改地址 / 改令牌"必然改变其中至少一项。极端情况（同一毫秒内改动且长度相同）的代价只是晚一个轮询周期才发现。

变化广播用 `watch` 通道而不是 `Notify`：后者只在恰好有人等的时候生效，两次改动挨得紧会丢掉一次；`watch` 记住版本，后来者照样看得到"变过了"。

`reconfigure` 只在**连接字段**（地址、令牌、查询超时）变化时才重连；只改等待时长这类非连接设置，写回内存就够了，不必折腾连接。退避期间也要能被叫醒：否则"关连接"要等到最长 30 秒之后，所以退避用的是 `select!` 而不是裸 `sleep`。

## 状态判死：10 秒窗口

`status.json` 每 2 秒写一次。读的一方拿 `updated_at_ms` 与当前时间比，超过 **10 秒**没更新就当作"写它的进程已经不在了"。

这条不能省。进程被杀之后不会再写，如果读的一方不做判死，面板就会拿着最后一条"已连接"一直显示绿色——用户看着绿灯去排查为什么消息发不出去。

另外两条口径：

- **地址不匹配视为未知**。用户刚把地址从 A 改成 B，模块还没来得及重连，那份关于 A 的"已连接"是过时信息，不能拿来显示。
- **`connected` 指真的注册成功**（收到 `Registered`），不是"WS 连上了"。中间那段时间（TCP 通了、鉴权还没回）显示"正在连接"才是诚实的。

## 优先级与环境变量

两件事要分开看：**值从哪来**（本节上半）与**文件放哪**（下半）。

```text
环境变量 > 设置文件 > 内置缺省
```

环境变量在最前是为了容器 / CI / 第三方宿主：那里可能没有家目录可写，也常有"把凭证注入环境"的惯例。但**写永远只写文件**——环境变量是只读输入，不能反过来被覆盖。

缺令牌**不是**致命错误。两条路线的工具表都是静态的（独立 MCP 六个、Core 实例五个），
没令牌照样能列出来；调用时回一句「还没配置」。这样用户第一次装、还没来得及配置时，
工具不会凭空消失——它们还能用来**看到**那句提示。

### 文件放在哪：被 `env_clear` 逼出来的那条

宿主给模块子进程的是**最小环境**：`Command::env_clear()` 之后只补 `PATH`
（`echo-module-host` 的 `stdio.rs`）。所以 `HOME` 在模块进程里**是空的**，
`$HOME/.config` 那套会一路退到 `./`，把配置写进 core 的工作目录里——
现场表现是启动日志里 `path=./echoteam/agent.json`。

解析顺序（模块与 `echo-team-mcp` 共用同一套实现）：

```text
ECHOTEAM_CONFIG_DIR                     显式指定，唯一能彻底绕开推断的方式
XDG_CONFIG_HOME                         常规 XDG
HOME/.config                            常规家目录
<ECHO_MODULE_DATA_DIR>/../../config     宿主给的每模块目录，往上两级
./                                      最后手段（会打 warn）
```

第四条是关键：宿主给每个模块设 `ECHO_MODULE_DATA_DIR=.../modules/<id>`，
上两级就是 `.../echo-agent-core`。模块进程与独立 MCP 进程拿到的值虽然不同，
上两级却是同一个目录——所以两者在 `env_clear` 的世界里仍然指向同一份配置文件。

不想依赖这层推断就显式设 `ECHOTEAM_CONFIG_DIR`：Core 侧写 `[module.env]`，
第三方宿主写 `servers[].env`（或进程环境），同一个值。

## 落盘：原子写与权限

两个文件都是"内含凭证 / 内含状态"的小文件，写的时候有两件事必须做对：

| 关注 | 做法 | 不做的后果 |
|---|---|---|
| 半个 JSON | 同目录临时文件 + `rename` | rename 在同一文件系统上是原子的；直接写会被读到半截，解析失败后读方退回缺省值，看起来像"配置丢了" |
| 同机其他用户 | 目录 + 文件 0600 | 令牌泄漏给同机别的账号 |

写临时文件时就要 `chmod 0600`，不能等 rename 之后再改——中间那一瞬间文件是默认权限。
