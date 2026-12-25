//! EchoTeam 连接设置的状态（模块 ↔ 面板）。
//!
//! # 数据通路
//!
//! ```text
//! 卡片 --InvokeModuleOp(module, method: "echo-team.settings", payload:{action})--> Core --> 该模块条目
//!      <--ModuleInvokeResult{ module, method, ok, data }-------------------------┘
//! ```
//!
//! 与 checklist 一样，这条通道由壳提供、壳不解释内容：`method` 名与 `payload`
//! 形状都是本模块的词汇。
//!
//! # 多 Agent 身份（多模块条目）
//!
//! 一个 EchoTeam 身份 = 一条 `[[module]]` 条目 = 一个模块进程：
//! 默认档的模块 id 是 `echo-agent.echo-team`，具名档是
//! `echo-agent.echo-team.<profile>`（模块自己用 `ECHOTEAM_PROFILE` 推出来的）。
//! 每个模块只回答**自己那一档**的设置（自己的 `agent.json` / `status.json`）。
//! 面板从 `state.modules` 找出全部 EchoTeam 模块，按模块 id 分别调它们自己的
//! `echo-team.settings`，所以这里的状态全部按 **module id** 分桶。
//!
//! # 为什么令牌只回遮罩
//!
//! 模块侧从不把明文令牌回传给面板——那会把凭证写进浏览器的 DevTools 历史与
//! 页面内存。面板要能表达"已经配过了"就够，所以回的是 `ak_xxx…abcd` 这种
//! 半遮罩 + 一个 `has_token` 布尔。

import { ref } from 'vue';
import { sendCommand, state } from '@echo-agent/panel';

/** 默认档的模块 id（`modules.toml` 里那条不带后缀的）。 */
export const MODULE_ID = 'echo-agent.echo-team';
/** 具名档模块 id 的前缀：`echo-agent.echo-team.<profile>`。 */
export const MODULE_ID_PREFIX = `${MODULE_ID}.`;
/** 面板命令名（与模块侧 `serve::SETTINGS_METHOD` 同值；所有档共用）。 */
export const SETTINGS_METHOD = 'echo-team.settings';

/** 这个模块 id 是不是 EchoTeam 的身份条目（默认档或具名档）。 */
export function isEchoTeamModuleId(id: string): boolean {
  return id === MODULE_ID || id.startsWith(MODULE_ID_PREFIX);
}

/** 当前已挂载的 EchoTeam 模块 id 列表（默认档排最前）。 */
export function echoTeamModuleIds(): string[] {
  const modules = (state as unknown as { modules?: Array<{ id: string }> }).modules ?? [];
  const ids = modules.map((m) => m.id).filter(isEchoTeamModuleId);
  return ids.sort((a, b) => {
    if (a === MODULE_ID) return -1;
    if (b === MODULE_ID) return 1;
    return a.localeCompare(b);
  });
}

/**
 * 一次设置读取的结果。
 *
 * `connected` / `agent` / `detail` 来自该档模块写的心跳文件（`status.json`）。
 * 模块自己不连 Team——服务端同一个 agent 只保留最后一条连接，面板再连一条会
 * 把它踢掉。
 */
export interface SettingsView {
  url: string;
  token_hint: string;
  has_token: boolean;
  query_timeout_secs: number;
  wait_secs: number;
  max_wait_secs: number;
  /** 配置档名（空 = 默认档）。 */
  profile?: string;
  /** 本模块条目的模块 id。 */
  module_id?: string;
  /** Core 模块实例名（会话的 account 维度）。 */
  instance?: string;
  /** 实例归属人格。 */
  persona?: string;
  /** 真的注册成功了没有（不是"进程里有个对象"）。 */
  connected: boolean;
  /** 身份摘要（`Echo（@echo）`），连上时才有。 */
  agent: string | null;
  /** 给人看的一句话：断开原因 / 没检测到 MCP 在跑。 */
  detail: string;
  /** 设置文件路径（排查时最常要的一条）。 */
  path: string;
  /** 状态文件路径（`status.json`，本档模块往这里写心跳）。 */
  status_path: string;
}

/** 一次动作的结果。 */
export interface ActionResult {
  saved?: boolean;
  connected?: boolean;
  message?: string;
}

/** 按模块 id 分桶：最近一次读到的设置。 */
export const settingsByModule = ref<Record<string, SettingsView>>({});
/** 按模块 id 分桶：最近一次动作的结果（保存 / 刷新）。 */
export const lastActionByModule = ref<Record<string, ActionResult>>({});
/** 按模块 id 分桶：是否正在等回执（按钮转圈用）。 */
export const busyByModule = ref<Record<string, boolean>>({});

let sequence = 0;

function setBusy(moduleId: string, busy: boolean): void {
  busyByModule.value = { ...busyByModule.value, [moduleId]: busy };
}

function setAction(moduleId: string, action: ActionResult | null): void {
  const next = { ...lastActionByModule.value };
  if (action === null) delete next[moduleId];
  else next[moduleId] = action;
  lastActionByModule.value = next;
}

/** 发一条命令给**指定模块条目**；`action` 决定模块侧分支。 */
function send(moduleId: string, action: string, extra: Record<string, unknown> = {}): void {
  sequence += 1;
  sendCommand({
    InvokeModuleOp: {
      module: moduleId,
      method: SETTINGS_METHOD,
      payload: { action, request_id: `echo-team-${sequence}`, ...extra },
    },
  });
}

/** 读某一档的设置（卡片展开 / 切换档 / 新模块出现时调）。 */
export function loadSettings(moduleId: string): void {
  send(moduleId, 'get');
}

/** 读到当前已挂载的全部 EchoTeam 模块的设置。 */
export function loadAllSettings(): void {
  for (const moduleId of echoTeamModuleIds()) loadSettings(moduleId);
}

/** 保存并连接（针对某个模块条目，即某一档身份）。 */
export function saveSettings(
  moduleId: string,
  input: { url?: string; token?: string; clear_token?: boolean },
): void {
  setBusy(moduleId, true);
  setAction(moduleId, null);
  send(moduleId, 'set', input);
}

/** 用现有会话问一次身份（证明链路是通的）。 */
export function refreshStatus(moduleId: string): void {
  setBusy(moduleId, true);
  setAction(moduleId, null);
  send(moduleId, 'status');
}

/**
 * 消化一条 `ModuleInvokeResult`。
 *
 * 返回 `true` = 本模块消费了它（不进壳的通用 reducer）。任何 EchoTeam 模块
 * 条目的回执都按 `frame.module` 归档到对应桶里。
 */
export function consumeInvokeResult(frame: {
  module?: string;
  method?: string;
  ok?: boolean;
  data?: unknown;
  error?: string;
}): boolean {
  const moduleId = frame.module ?? '';
  if (!isEchoTeamModuleId(moduleId) || frame.method !== SETTINGS_METHOD) return false;

  setBusy(moduleId, false);
  if (!frame.ok) {
    setAction(moduleId, { message: frame.error ?? '调用失败（未给出原因）' });
    return true;
  }

  const data = (frame.data ?? {}) as Record<string, unknown>;
  // 两种回执形状：快照（带 url/token_hint）与动作结果（带 message）。
  if (typeof data.url === 'string') {
    settingsByModule.value = {
      ...settingsByModule.value,
      [moduleId]: data as unknown as SettingsView,
    };
    return true;
  }
  setAction(moduleId, data as ActionResult);
  return true;
}
