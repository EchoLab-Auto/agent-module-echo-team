//! EchoTeam 连接设置的状态（模块 ↔ 面板）。
//!
//! # 数据通路
//!
//! ```text
//! 卡片 --InvokeModuleOp(method: "echo-team.settings", payload:{action})--> Core --> 模块
//!      <--ModuleInvokeResult{ ok, data }------------------------------------┘
//! ```
//!
//! 与 checklist 一样，这条通道由壳提供、壳不解释内容：`method` 名与 `payload`
//! 形状都是本模块的词汇。
//!
//! # 为什么令牌只回遮罩
//!
//! 模块侧从不把明文令牌回传给面板——那会把凭证写进浏览器的 DevTools 历史与
//! 页面内存。面板要能表达"已经配过了"就够，所以回的是 `ak_xxx…abcd` 这种
//! 半遮罩 + 一个 `has_token` 布尔。

import { ref } from 'vue';
import { sendCommand } from '@echo-agent/panel';

export const MODULE_ID = 'echo-agent.echo-team';
/** 面板命令名（与模块侧 `serve::SETTINGS_METHOD` 同值）。 */
export const SETTINGS_METHOD = 'echo-team.settings';

/**
 * 一次设置读取的结果。
 *
 * `connected` / `agent` / `detail` 来自 `echo-team-mcp` 写的心跳文件
 * （`status.json`）。模块自己不连 Team——服务端同一个 agent 只保留最后一条
 * 连接，面板再连一条会把它踢掉。
 */
export interface SettingsView {
  url: string;
  token_hint: string;
  has_token: boolean;
  query_timeout_secs: number;
  wait_secs: number;
  max_wait_secs: number;
  /** 真的注册成功了没有（不是"进程里有个对象"）。 */
  connected: boolean;
  /** 身份摘要（`Echo（@echo）`），连上时才有。 */
  agent: string | null;
  /** 给人看的一句话：断开原因 / 没检测到 MCP 在跑。 */
  detail: string;
  /** 设置文件路径（排查时最常要的一条）。 */
  path: string;
  /** 状态文件路径（`echo-team-mcp` 往这里写心跳）。 */
  status_path: string;
}

/** 一次动作的结果。 */
export interface ActionResult {
  saved?: boolean;
  connected?: boolean;
  message?: string;
}

/** 最近一次读到的设置。 */
export const settings = ref<SettingsView | null>(null);
/** 最近一次动作的结果（保存 / 刷新）。 */
export const lastAction = ref<ActionResult | null>(null);
/** 是否正在等回执（按钮转圈用）。 */
export const busy = ref(false);

let sequence = 0;

/** 发一条命令；`action` 决定模块侧分支。 */
function send(action: string, extra: Record<string, unknown> = {}): void {
  sequence += 1;
  sendCommand({
    InvokeModuleOp: {
      module: MODULE_ID,
      method: SETTINGS_METHOD,
      payload: { action, request_id: `echo-team-${sequence}`, ...extra },
    },
  });
}

/** 读设置（卡片展开 / 切换人格时调）。 */
export function loadSettings(): void {
  send('get');
}

/** 保存并连接。 */
export function saveSettings(input: {
  url?: string;
  token?: string;
  clear_token?: boolean;
}): void {
  busy.value = true;
  lastAction.value = null;
  send('set', input);
}

/** 用现有会话问一次身份（证明链路是通的）。 */
export function refreshStatus(): void {
  busy.value = true;
  lastAction.value = null;
  send('status');
}

/**
 * 消化一条 `ModuleInvokeResult`。
 *
 * 返回 `true` = 本模块消费了它（不进壳的通用 reducer）。
 */
export function consumeInvokeResult(frame: {
  module?: string;
  method?: string;
  ok?: boolean;
  data?: unknown;
  error?: string;
}): boolean {
  if (frame.module !== MODULE_ID || frame.method !== SETTINGS_METHOD) return false;

  busy.value = false;
  if (!frame.ok) {
    lastAction.value = { message: frame.error ?? '调用失败（未给出原因）' };
    return true;
  }

  const data = (frame.data ?? {}) as Record<string, unknown>;
  // 两种回执形状：快照（带 url/token_hint）与动作结果（带 message）。
  if (typeof data.url === 'string') {
    settings.value = data as unknown as SettingsView;
    return true;
  }
  lastAction.value = data as ActionResult;
  return true;
}
