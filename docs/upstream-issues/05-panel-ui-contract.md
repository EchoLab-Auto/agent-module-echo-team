# [Core] `panel_ui` 走 Custom 逃生口：payload 形状靠私下约定，第二个使用者已经到了

**受影响的仓**：`EchoAgentCore`
**发现版本**：Core `0.3.8`
**标签建议**：`enhancement` `panel` `api`

## 现状

进程外模块（`kind = "stdio"`）拿不到宿主的 `PanelUiRegistrar`，所以只能借框架的逃生口上报 UI：

```rust
// agent-module-checklist/src/serve.rs
contributions.push(Contribution::Custom {
    kind: "panel_ui",
    name: MODULE_ID,
    payload: serde_json::json!({
        "name": "任务清单",
        "bundle": "panel-extensions/echo-agent.checklist/index.js",
        "sdk_version": "1",
    }),
});
```

Core 侧解释它：

```rust
// source/modules/core/src/panel_ui.rs:235
if kind != PANEL_UI_CONTRIBUTION_KIND { continue; }
let parsed = PanelUiContribution { id: name.clone(), name: ..., bundle: ..., sdk_version: ... };
```

## 用 Custom 是对的选择，问题在"到此为止"

**为什么走 Custom 是对的**——Core 的注释解释得很清楚：

> 用 `Custom` 而不是给框架加变体的理由与框架设计一致：面板 UI 是**本宿主**的领域概念，框架不该认识它。加一个变体意味着所有框架使用者都要跟着改。

这个判断我完全同意。框架的 `Contribution` 只有五个与领域无关的变体，"面板 UI"确实不该进去。

**问题在下一句**：既然 payload 由 Core 与模块共同约定，那这个**约定本身**应该有公开契约——而它现在只活在两处代码里：

- 生产者：`agent-module-checklist/src/serve.rs`（一个模块的内部实现）
- 消费者：`core/src/panel_ui.rs`（`pub(crate)`）

模块作者要写一个能挂到 Panel 的 UI，得去读 Core 的源码，或者抄另一个模块的实现。

## 具体缺什么

**① payload 没有公开类型**

`PanelUiContribution` 在 Core 里，`pub(crate)`。外部模块无法 `use` 它，只能靠 json 字面量碰运气——字段名拼错就是"UI 静默不出现"，没有任何报错。

我写 `agent-module-echo-team` 的 UI 时，只能对着 checklist 的代码逐字段抄。

**② `sdk_version` 是字符串字面量**

```rust
pub const PANEL_UI_SDK_VERSION: &str = "1";
```

一个模块一个副本。这意味着：

- 版本升到 `2` 时，所有模块各自改自己的常量；
- 改漏了的模块，Panel 侧的握手会失败——而失败信息只进 `console.error`（`extension-loader.ts` 的设计是"单条失败不拖累其它"），用户看到的是"这个模块的入口没了"。

**③ 没有"这份 UI 长什么样"的表达**

`bundle` 是一个 URL，Panel `import()` 它然后调 `registerPanelExtension`。至于这个扩展提供什么（入口按钮？覆盖层？主区视图？侧边栏卡片？），Core 完全不知道，Panel 要等 bundle 执行完才知道。

后果：**设置页里没法展示"这个模块提供了什么 UI"**，也不能在模块升级导致 UI 契约不兼容时提前拦截。

**④ 与 issue #4 是同一个形状**

配置 schema（"我的配置有哪些字段、什么类型"）如果也走 Custom，会重复同样的故事：payload 靠猜、版本靠各自维护、错误静默。

## 建议

不把 `panel_ui` 塞回框架的 `Contribution`（那个判断是对的），而是**在 Core 里把它做成公开契约**：

**① 公开类型 + 版本常量**

```rust
// 从 pub(crate) 提到 pub，放进一个有名字的模块
// 例如 core::panel_ui_contract 或独立 crate echo-agent-panel-contract
pub const PANEL_UI_CONTRIBUTION_KIND: &str = "panel_ui";
pub const PANEL_UI_SDK_VERSION: &str = "1";

#[derive(Serialize, Deserialize)]
pub struct PanelUiContribution {
    pub id: String,
    pub name: String,
    pub bundle: String,
    pub sdk_version: String,
    /// 新增：这份 UI 提供哪些扩展点，供设置页展示与兼容性预检
    #[serde(default)]
    pub provides: Vec<String>,
}
```

模块直接 `use` 它，字段拼错变成编译错误。

**② 版本协商变成双向明确**

模块声明 `sdk_version`，Panel 加载前比对。现在比的是"本地常量 vs 清单顶层 `sdk_version`"，不一致就整批放弃。

建议：**不兼容时不放弃整批，而是逐条判定**——清单里已经有了逐条校验（"单条失败不拖累其它"），但 SDK 版本不一致那条分支是整批退出。版本不匹配的模块应该进 `panelUiStatus` 的"不兼容"分类，在设置页可见，而不是让用户面对"入口凭空消失"。

**③ 契约文档化**

一份 `docs/panel-ui-contract.md`：payload 字段、bundle 的路径约定（`panel-extensions/<扩展 id>/index.js`）、扩展点清单（`entries` / `overlays` / `mainViews` / `railCards` / `hooks`）、版本演进规则。

现在这些散落在：`extension-api.ts`、`extensions/registry.ts`、checklist 的实现、Core 的 `panel_ui.rs`。**没有任何一处把它们放在一起**。

## 成本

很低。主要是"把已有东西提成 pub + 写文档"，**没有行为改动**。

`provides` 字段和逐条版本判定是增量，可以后做。

## 验收

1. 一个外部模块 `use echo_agent_...::PanelUiContribution` 能编译，字段名拼错编译失败；
2. 故意写错 `sdk_version`，模块的 UI 在设置页显示"版本不兼容（模块 2 / 面板 1）"，而不是静默消失；
3. 契约文档存在，且新模块作者能只看它写出可用的 UI，不必读 Core 源码。

## 关联

- issue #4（配置只读）：配置 schema 若也走 Custom，同一个问题会重演；两者可以合并成"Core 的宿主自定义贡献都应该有公开契约"
