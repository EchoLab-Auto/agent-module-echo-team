#!/usr/bin/env python3
"""端到端：模块协议 → 进程内 MCP → Team。

前提：另有一个 Team 在 127.0.0.1:8799（临时数据目录 + demo agent）。
本脚本负责：起模块子进程 → 握手 → 用面板命令域写入真实令牌 → 复核六个工具
真的能干活 → 管理员 @echo 后确认 `team_wait_events` 拿到任务。

验的是**整条链**：面板那条命令通道 → 模块 → 进程内 MCP → WS → Team。
"""

import json
import os
import struct
import subprocess
import sys
import tempfile
import time
import urllib.request

BASE = "http://127.0.0.1:8799"
WS = "ws://127.0.0.1:8799/ws/agent"
BIN = sys.argv[1] if len(sys.argv) > 1 else "./target/debug/agent-module-echo-team"
MODULE_ID = "echo-agent.echo-team"
SETTINGS_METHOD = "echo-team.settings"
TOKEN = open("/tmp/et-e2e/data/agent-token.txt", encoding="utf-8").read().strip()

failures = []


def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name + (f" — {detail}" if detail and not ok else ""))
    if not ok:
        failures.append(name)


def http(path, method="GET", body=None, token=None):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(
        BASE + path,
        data=data,
        method=method,
        headers={
            "Content-Type": "application/json",
            **({"Authorization": f"Bearer {token}"} if token else {}),
        },
    )
    with urllib.request.urlopen(req, timeout=20) as resp:
        raw = resp.read()
        return json.loads(raw) if raw else None


sandbox = tempfile.mkdtemp(prefix="echo-team-e2e-")
env = dict(os.environ)
env["XDG_CONFIG_HOME"] = sandbox
env.pop("ECHOTEAM_URL", None)
env.pop("ECHOTEAM_AGENT_TOKEN", None)
env["RUST_LOG"] = "warn"
env["ECHOTEAM_WAIT_SECS"] = "5"

proc = subprocess.Popen(
    [BIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env
)


def send(frame):
    body = json.dumps(frame).encode()
    proc.stdin.write(struct.pack("<I", len(body)) + body)
    proc.stdin.flush()


def recv(timeout=30.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        head = proc.stdout.read(4)
        if len(head) < 4:
            return None
        size = struct.unpack("<I", head)[0]
        return json.loads(proc.stdout.read(size))
    return None


def invoke(contribution, payload=None, call_id=None):
    call_id = call_id or f"c-{int(time.time() * 1e6)}"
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
    frame = recv() or {}
    return (frame.get("payload") or {}).get("outcome") or {}


def payload_of(outcome):
    """取回执里的正文。

    协议里成功结果有两个位置：`text`（工具/文本场景的遗留字段，也是宿主读的
    那个）与 `result`（结构化载荷，面板命令用）。工具走前者，命令走后者。
    """
    text = outcome.get("text")
    if isinstance(text, str) and text:
        return text
    result = outcome.get("result")
    if isinstance(result, str):
        return result
    return json.dumps(result, ensure_ascii=False) if result is not None else ""


def tool(name, **arguments):
    """调工具，返回 (是否成功, 文本)。"""
    outcome = invoke(name, arguments)
    if outcome.get("status") == "error":
        return False, str(outcome.get("message", ""))
    return True, payload_of(outcome)


def settings(action, **extra):
    outcome = invoke(SETTINGS_METHOD, {"action": action, **extra})
    return outcome.get("result") or {}


# ── 握手 ──
send(
    {
        "type": "hello",
        "payload": {"protocol": "echo-module", "version": 1, "module_id": MODULE_ID, "config": {}},
    }
)
welcome, register, ready = recv(), recv(), recv()
check("握手完成", all(f is not None for f in (welcome, register, ready)), f"{welcome},{ready}")

# ── 面板命令域：写入真实令牌 ──
saved = settings("set", url=WS, token=TOKEN)
check("保存后 connected=true", saved.get("connected") is True, str(saved))
check("回执里带上了工具/提示词数", saved.get("tool_count") == 6, str(saved))
print("--- set 回执 ---")
print(saved.get("message"))

# ── 工具 1：身份 ──
ok, whoami = tool("team_whoami")
check("team_whoami 成功", ok, whoami[:200])
check("身份是 demo agent echo", "@echo" in whoami, whoami[:200])
print("--- whoami ---")
print(whoami.strip())

# ── 工具 2：频道 ──
ok, channels = tool("team_list_channels")
check("team_list_channels 成功", ok, channels[:200])
channel_id = None
for line in channels.splitlines():
    if "（chn" in line:
        channel_id = line.split("（")[1].split("）")[0]
        break
check("拿到频道 id", channel_id is not None, channels[:300])

# ── 工具 3：成员 ──
ok, members = tool("team_list_members", channel_id=channel_id)
check("team_list_members 成功", ok, members[:200])
check("成员里有 admin", "@admin" in members, members[:300])

# ── 工具 4：发消息 ──
ok, sent = tool("team_send_message", channel_id=channel_id, text="[module e2e] 经由模块协议发出")
check("team_send_message 成功", ok, sent[:200])

admin = http("/api/auth/login", "POST", {"username": "admin", "password": "admin123"})
admin_token = admin["token"]
msgs = http(f"/api/channels/{channel_id}/messages?limit=20", token=admin_token)
items = msgs["messages"] if isinstance(msgs, dict) else msgs
check(
    "消息真的落库（HTTP 侧可见）",
    any("[module e2e]" in json.dumps(m, ensure_ascii=False) for m in items),
    str(items)[:300],
)

# ── 工具 5：读历史 ──
ok, history = tool("team_read_messages", channel_id=channel_id, limit=10)
check("team_read_messages 成功", ok, history[:200])
check("历史里能看到刚发的", "[module e2e]" in history, history[:300])
check("发送者渲染成 @echo", "@echo" in history, history[:300])

# ── 提示词文本块：真的能取值 ──
outcome = invoke(f"{MODULE_ID}:prompt:reply_etiquette")
check("提示词块返回 ok", outcome.get("status") == "ok", str(outcome))
prompt = payload_of(outcome)
check("提示词正文非空", len(str(prompt)) > 50, str(prompt)[:120])

# ── 工具 6：等事件（管理员 @echo） ──
http(
    f"/api/channels/{channel_id}/messages",
    "POST",
    {"text": "@echo 你好，这是模块端到端测试，请回一句"},
    token=admin_token,
)
ok, event = tool("team_wait_events", timeout_secs=10)
check("team_wait_events 成功", ok, event[:200])
check("收到了任务", "收到任务" in event, event[:400])
check("任务里带指令", "端到端" in event or "@echo" in event, event[:400])
print("--- event ---")
print(event.strip()[:600])

# ── 状态动作 ──
status = settings("status")
check("status 报告 connected", status.get("connected") is True, str(status))

check("进程未退出", proc.poll() is None, f"exit={proc.poll()}")

send({"type": "drain", "payload": {"deadline_ms": 2000}})
try:
    proc.wait(timeout=5)
except subprocess.TimeoutExpired:
    proc.kill()

err = proc.stderr.read().decode(errors="replace")
if err.strip():
    print("--- stderr（末尾）---")
    print("\n".join(err.strip().splitlines()[-6:]))

print()
if failures:
    print(f"{len(failures)} 项失败: {failures}")
    sys.exit(1)
print("全部通过")
