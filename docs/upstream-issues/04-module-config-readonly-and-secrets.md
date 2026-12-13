# [Core] 模块配置只读、无回写、凭证无处安放：每个模块都在自己发明文件约定

**受影响的仓**：`EchoAgentCore`（ReadAgentCore 侧装配）+ `echo-fabric-arch`（配置投递）
**发现版本**：Core `0.3.8` / 框架 `0.19.3`
**标签建议**：`enhancement` `config` `security`

## 现象

模块拿到的配置是这样的：

```rust
// echo-module-api/src/protocol.rs:45
pub struct Hello {
    pub protocol: String,
    pub version: u32,
    pub module_id: String,
    /// 模块配置（行 config 原样透传）。
    #[serde(default)]
    pub config: Value,
}
```

**一次性、只读、握手时给一次。** 之后：

- 没有"改配置"的协议帧；
- Core 侧没有配置回写路径（`modules_runtime.rs` 搜 `write_config` / `update_config`：零命中）；
- 想生效只能改 `modules.toml` + **重启 Core**。

## 三件被捆在一起的事

现在的 `[module.config]` 同时承担三个角色，但它们的要求完全不同：

| 角色 | 特点 | 现在放哪 |
|---|---|---|
| 部署决策（跑不跑、跑哪个命令） | 运维手写、变更频率以周计 | ✅ `modules.toml`，合适 |
| 业务配置（服务端地址、默认频道、超时） | 用户想随时改 | ❌ 也是 `modules.toml`，改完要重启 |
| 凭证（token、密钥） | 频繁更新、必须保密 | ❌ 同文件，且**明文进模块清单接口与日志排查面** |

第三行是安全问题，框架自己的文档已经警告过：

> ⚠ 只有 address 走这条路。**token 不从这里读**：模块配置会进模块清单接口与日志排查面，凭证放这里等于主动泄漏（token 仍只认 core.toml / 环境变量）。
> —— `config/modules.example.toml`

我自己踩过：写文档时必须专门加一段"令牌不要写进 modules.toml"，并给出替代方案（环境变量或 0600 文件）。**每个需要凭证的模块都要在文档里重复一遍这句话**，而这本该是框架保证的。

## 后果：文件约定各自为政

因为框架没有提供"模块自己的持久存储"，每个模块发明一套：

| 模块 | 约定 |
|---|---|
| `agent-module-checklist` | `[module.config] data_dir = "~/.config/echo-agent-core/checklists"` |
| `agent-module-mcp` | `data_dir`（缺省 `$ECHO_MCP_DATA_DIR`，再缺省工作目录下 `mcp/`） |
| `agent-module-echo-team` | `~/.config/echoteam/agent-token`（自己定的路径，自己实现 0600） |

三个模块三种路径、三种权限做法、三种环境变量回退链。用户要 backups 时得知道每一处。

## 真实阻塞：Panel 配置卡片做不出来

`agent-module-echo-team` 想加一张 Panel 侧边栏卡片编辑「服务端地址 + 令牌」。

UI 层不是问题（Panel 的 `railCards` 扩展点现成）。**卡在下面这条链上**：

```
Panel 卡片 → 模块的命令域（Invoke）→ 模块收到新配置 → 存哪？
                                              ↓
                                    只能自己写文件
                                              ↓
                                    下次 Hello 是旧值，被覆盖
```

即使模块自己写了文件，配置真值仍在 `modules.toml`——**两处真值，必然打架**。

而且改完要重启 Core 才生效，因为 `Hello.config` 只在握手时给一次。一个"改完还得重启"的配置卡片，价值大打折扣。

## 建议：配置与凭证分家

### A. 配置：宿主分配数据目录 + 回写通道

**① 宿主给模块一个私有数据目录**

```
~/.local/share/echo-agent-core/modules/<module-id>/     （或 $XDG_DATA_HOME）
```

通过环境变量或 `Hello` 字段下发。模块不再自己拼路径。

**② 加一个宿主服务 `config`**

模块经已有的 `HostCall` 通道调用（框架里已有 `sanitizer` 服务，机制现成）：

```
HostCall { service: "config", method: "get", payload: {} }
HostCall { service: "config", method: "set", payload: { ... } }
```

`set` 写进模块数据目录下的 `config.json`，宿主持锁、原子写。

**③ 配置来源优先级明确下来**

```
模块数据目录 config.json   >   modules.toml [module.config]   >   模块内置缺省
```

这样：运维可以在 `modules.toml` 里定初值，用户在 Panel 里改的是"用户覆盖层"，两者不打架。**清空用户覆盖 = 回到运维定的值**，语义清晰。

**④ 可选：让模块声明配置 schema**

```rust
Contribution::Custom { kind: "module_config_schema", ... }
```

Panel 就能通用渲染表单，不必每个模块自己写一个 Vue 组件。这与 `panel_ui` 的现状（见 issue #5）是同一类问题。

### B. 凭证：独立服务，永不进配置

```
HostCall { service: "secrets", method: "get", payload: { key: "agent_token" } }
HostCall { service: "secrets", method: "set", payload: { key: "agent_token", value: "..." } }
```

- 宿主侧落地：优先系统 keyring（`secret-service` / macOS Keychain / Windows Credential Manager），不可用时回退到独立 0600 文件（**与 `modules.toml` 分开**）。
- **永不进配置、永不进模块清单接口、永不进日志**（现有 `agent-module-sanitize` 可以兜底，但不该依赖它兜底）。
- 读取权限按模块隔离：模块 A 读不到模块 B 的凭证。

## 成本与顺序

最贵的是 B（引入 keyring 依赖、三平台差异），A 便宜得多。

建议顺序：

1. **A①②**（数据目录 + config 服务）—— 一个模块数据目录 + 一个 HostCall 服务，机制全现成。
2. **A③**（优先级）—— 纯 Core 侧逻辑。
3. **B**（secrets）—— 可以先用"独立 0600 文件"实现，keyring 作为后续增强。

做完 1、2，`agent-module-echo-team` 的配置卡片就能真正可用（改完热生效），不必等 B。

## 验收

1. 模块能通过 `HostCall config.get` 拿到自己的配置，含 Panel 改过的值；
2. Panel 改完，模块收到通知（或模块主动重读），**不重启 Core**；
3. 同一模块的凭证不出现在 `modules.toml`、模块清单接口、日志任何一处；
4. 两个模块的配置目录互不可见。

## 关联

- issue #5（`panel_ui` 走 Custom 逃生口）：配置 schema 如果也走 Custom，同一个问题会重演
- issue #1（socket 传输）：与本 issue 独立，但两者都是"外部模块缺基础设施"的同一类
