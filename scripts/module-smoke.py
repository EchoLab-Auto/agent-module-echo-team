#!/usr/bin/env python3
"""模块协议冒烟测试：直接按宿主的方式跟 `agent-module-echo-team` 说话。

验四件事：

1. 握手在**没有人配过令牌**时也能过（模块必须能挂上，否则用户没有入口去填）；
2. `Register` 里同时有工具、提示词文本块、面板命令域、面板 UI 声明；
3. 工具调用在未配置时给出的是"还没填令牌"这种人话，不是崩溃或超时；
4. `echo-team.settings` 的 get / set / status 三个动作可用，且**从不回传明文令牌**。

帧格式：4 字节小端 u32 长度前缀 + JSON。宿主那一侧就是这么发的
（见框架 `echo-module-api`）。
"""

import json
import os
import struct
import subprocess
import sys
import tempfile
import time

BIN = sys.argv[1] if len(sys.argv) > 1 else "./target/debug/agent-module-echo-team"
MODULE_ID = "echo-agent.echo-team"
SETTINGS_METHOD = "echo-team.settings"

# 用临时目录当配置根：绝不碰用户真实的 ~/.config/echoteam/agent.json
sandbox = tempfile.mkdtemp(prefix="echo-team-smoke-")
env = dict(os.environ)
env["ECHOTEAM_CONFIG_DIR"] = sandbox
env["XDG_CONFIG_HOME"] = sandbox
env.pop("ECHOTEAM_URL", None)
env.pop("ECHOTEAM_AGENT_TOKEN", None)
env["RUST_LOG"] = "warn"

proc = subprocess.Popen(
    [BIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env
)

failures = []


def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name + (f" — {detail}" if detail and not ok else ""))
    if not ok:
        failures.append(name)


def send(frame):
    body = json.dumps(frame).encode()
    proc.stdin.write(struct.pack("<I", len(body)) + body)
    proc.stdin.flush()


def recv(timeout=10.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        head = proc.stdout.read(4)
        if len(head) < 4:
            return None
        size = struct.unpack("<I", head)[0]
        body = proc.stdout.read(size)
        return json.loads(body)
    return None


# ── 1. 握手 ──
send(
    {
        "type": "hello",
        "payload": {
            "protocol": "echo-module",
            "version": 1,
            "module_id": MODULE_ID,
            "config": {},
        },
    }
)

welcome, register, ready = recv(), recv(), recv()
check("收到 welcome", welcome is not None and welcome.get("type") == "welcome", str(welcome))
check(
    "welcome.module_id 对得上",
    (welcome or {}).get("payload", {}).get("module_id") == MODULE_ID,
    str(welcome),
)
check("收到 register", register is not None and register.get("type") == "register", str(register))
check("收到 ready", ready is not None and ready.get("type") == "ready", str(ready))

contributions = (register or {}).get("payload", {}).get("contributions", [])
kinds = {}
for item in contributions:
    kinds.setdefault(item.get("kind"), []).append(item)

tools = [c for c in kinds.get("custom", []) if c.get("custom_kind") == "echo-agent.tool"]
panel = [c for c in kinds.get("custom", []) if c.get("custom_kind") == "panel_ui"]
texts = kinds.get("text", [])
commands = kinds.get("command", [])

check("没有重复声明全局工具", not tools, str(tools))
instances = [c["payload"] for c in kinds.get("custom", []) if c.get("custom_kind") == "echo-agent.instance"]
check("单个 echoteam 实例", len(instances) == 1 and instances[0]["name"] == "echoteam", str(instances))
if instances:
    names = sorted(t["name"] for t in instances[0]["tools"])
    check("实例只声明五个工具", names == ["team_list_channels", "team_list_members", "team_read_messages", "team_send_message", "team_whoami"], str(names))
check("包含 hook 提示词", any(t["key"] == f"{MODULE_ID}:prompt:hook_transport" for t in texts), str(texts))
check("文本块键带模块前缀", all(t["key"].startswith(f"{MODULE_ID}:prompt:") for t in texts), str(texts))
check("面板命令域已声明", any(c.get("name") == SETTINGS_METHOD for c in commands), str(commands))
check("面板 UI 声明已上报", len(panel) == 1, str(panel))
if panel:
    payload = panel[0].get("payload", {})
    check(
        "bundle 路径是约定形状",
        payload.get("bundle") == f"panel-extensions/{MODULE_ID}/index.js",
        str(payload),
    )
    check("带 sdk_version", payload.get("sdk_version") == "1", str(payload))

manifest = (register or {}).get("payload", {}).get("manifest") or {}
check("自述身份里的 id 一致", manifest.get("id") == MODULE_ID, str(manifest))

# ── 2. 工具调用（未配置） ──
def invoke(call_id, contribution, payload=None):
    send(
        {
            "type": "invoke",
            "payload": {
                "call_id": call_id,
                "contribution": contribution,
                "ctx": {},
                "payload": payload or {},
            },
        }
    )
    frame = recv()
    return (frame or {}).get("payload", {})


result = invoke("c1", "team_whoami")
outcome = result.get("outcome", {})
check("工具调用有回执", result.get("call_id") == "c1", str(result))
check(
    "不能绕过实例直接调用工具",
    outcome.get("status") == "error" and outcome.get("code") == "unknown_contribution",
    str(outcome),
)

outcome = invoke("c2", "echoteam:custom", {"method": "team_wait_events", "payload": {"timeout_secs": 1}})["outcome"]
check("禁止实例抢读 hook 事件", outcome.get("code") == "unknown_tool", str(outcome))
outcome = invoke("c3", "echoteam:custom", {"method": "team_whoami"})["outcome"]
check("未配置时实例工具返回业务错误", outcome.get("code") == "tool_failed", str(outcome))

# 提示词文本块：正文来自 echo-team-mcp 的同一份常量
outcome = invoke("p1", f"{MODULE_ID}:prompt:reply_etiquette")["outcome"]
check("提示词块返回 ok", outcome.get("status") == "ok", str(outcome))
check("提示词正文非空", len(str(outcome.get("text", ""))) > 50, str(outcome)[:120])

# ── 3. 设置命令域 ──
def settings(action, **extra):
    payload = {"action": action, **extra}
    result = invoke(f"s-{action}-{int(time.time()*1000)}", SETTINGS_METHOD, payload)
    return result.get("outcome", {})


outcome = settings("get")
check("get 返回 ok", outcome.get("status") == "ok", str(outcome))
snapshot = outcome.get("result") or {}
check("快照里有 url", "url" in snapshot, str(snapshot))
check("快照标记未配令牌", snapshot.get("has_token") is False, str(snapshot))
check(
    "快照里的路径落在沙箱里",
    str(snapshot.get("path", "")).startswith(sandbox),
    str(snapshot.get("path")),
)
check(
    "快照里有状态文件路径",
    str(snapshot.get("status_path", "")).startswith(sandbox),
    str(snapshot.get("status_path")),
)

# 写一份设置：地址指向一个关着的端口，令牌给个假的
outcome = settings("set", url="ws://127.0.0.1:9/ws/agent", token="atk_smoke_secret_value")
check("set 返回 ok", outcome.get("status") == "ok", str(outcome))
saved = outcome.get("result") or {}
check("set 里 saved=true", saved.get("saved") is True, str(saved))
check(
    "set 明确报告连不上（而不是假装成功）",
    saved.get("connected") is False,
    str(saved),
)
check(
    "set 区分保存成功和连接失败",
    saved.get("saved") is True and "已保存" in saved.get("message", "") and "echo-team-mcp" not in saved["message"],
    str(saved),
)

# 磁盘上应该真的有这份文件，且权限 0600
path = os.path.join(sandbox, "echoteam", "agent.json")
check("设置文件已落盘", os.path.exists(path), path)
if os.path.exists(path):
    mode = oct(os.stat(path).st_mode & 0o777)
    check("设置文件权限 0600", mode == "0o600", mode)
    raw = open(path, encoding="utf-8").read()
    check("文件里存了令牌（模块要能读回来）", "atk_smoke_secret_value" in raw, raw[:80])

# 再读一次：令牌只能以遮罩形式出现在回执里
outcome = settings("get")
snapshot = outcome.get("result") or {}
check("has_token 变 true", snapshot.get("has_token") is True, str(snapshot))
check(
    "回执里没有明文令牌",
    "atk_smoke_secret_value" not in json.dumps(snapshot, ensure_ascii=False),
    str(snapshot),
)
check(
    "遮罩保留首尾便于辨认",
    str(snapshot.get("token_hint", "")).startswith("atk_sm"),
    str(snapshot.get("token_hint")),
)

# 未知动作要报错，而不是静默当成 get
outcome = settings("nonsense")
check("未知动作报 bad_action", outcome.get("code") == "bad_action", str(outcome))

# ── 4. 进程还活着 ──
check("进程未退出", proc.poll() is None, f"exit={proc.poll()}")

# 收尾：Drain 让模块自己退
send({"type": "drain", "payload": {"deadline_ms": 2000}})
try:
    proc.wait(timeout=5)
except subprocess.TimeoutExpired:
    proc.kill()

err = proc.stderr.read().decode(errors="replace")
if err.strip():
    print("--- stderr（末尾）---")
    print("\n".join(err.strip().splitlines()[-8:]))

print()
if failures:
    print(f"{len(failures)} 项失败: {failures}")
    sys.exit(1)
print("全部通过")
