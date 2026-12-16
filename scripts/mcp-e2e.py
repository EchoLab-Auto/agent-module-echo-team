#!/usr/bin/env python3
"""端到端：`echo-team-mcp` × 真实 Team。

验的是这个 crate 在新的分工里的三件事：

1. **它自己读设置文件**（不是环境变量）——面板卡片写的就是那份；
2. **改完设置不用重启进程**：写文件 → 一秒多之后自己换到新地址；
3. **它把连接状态写成 status.json**，面板卡片靠这个显示「连上了没有」。

前提：另有一个 Team 在 127.0.0.1:8799（临时数据目录 + demo agent）。
"""

import json
import os
import subprocess
import sys
import tempfile
import time
import urllib.request

BASE = "http://127.0.0.1:8799"
WS = "ws://127.0.0.1:8799/ws/agent"
# 一个几乎肯定连不上的地址，用来测"改设置前"的状态
DEAD_WS = "ws://127.0.0.1:9/ws/agent"
BIN = sys.argv[1] if len(sys.argv) > 1 else "./target/debug/echo-team-mcp"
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


# ── 准备：临时配置根 + 一开始写一个连不上的地址 ──
sandbox = tempfile.mkdtemp(prefix="echo-team-mcp-e2e-")
settings_dir = os.path.join(sandbox, "echoteam")
os.makedirs(settings_dir, exist_ok=True)
settings_path = os.path.join(settings_dir, "agent.json")
status_path = os.path.join(settings_dir, "status.json")


def write_settings(url, token):
    with open(settings_path, "w", encoding="utf-8") as handle:
        json.dump(
            {
                "url": url,
                "token": token,
                "query_timeout_secs": 20,
                "wait_secs": 5,
                "max_wait_secs": 120,
            },
            handle,
        )


write_settings(DEAD_WS, TOKEN)

env = dict(os.environ)
env["XDG_CONFIG_HOME"] = sandbox
# 关键：**不给环境变量**。要证明它真的读了文件。
env.pop("ECHOTEAM_URL", None)
env.pop("ECHOTEAM_AGENT_TOKEN", None)
env["ECHOTEAM_LOG"] = "info"

proc = subprocess.Popen(
    [BIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    text=True, bufsize=1, env=env,
)
next_id = 0


def send(method, params=None, notify=False):
    global next_id
    msg = {"jsonrpc": "2.0", "method": method}
    if params is not None:
        msg["params"] = params
    if not notify:
        next_id += 1
        msg["id"] = next_id
    proc.stdin.write(json.dumps(msg) + "\n")
    proc.stdin.flush()


def recv():
    line = proc.stdout.readline()
    return json.loads(line) if line else None


def call(name, **arguments):
    send("tools/call", {"name": name, "arguments": arguments})
    resp = recv() or {}
    result = resp.get("result", {})
    text = "".join(c.get("text", "") for c in result.get("content", []))
    return result.get("isError") is True, text


send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "e2e", "version": "0"}})
recv()
send("notifications/initialized", {}, notify=True)

# ── ① 工具表不依赖配置（连不上也列得出六个） ──
send("tools/list", {})
resp = recv() or {}
tools = resp.get("result", {}).get("tools", [])
check(f"六个工具（实际 {len(tools)}）", len(tools) == 6, str([t["name"] for t in tools]))

# ── ② 连不上时给的是"人话" ──
is_error, text = call("team_whoami")
check("连不上时是工具错误", is_error, text[:120])
check("错误里说明了状态", "连接" in text or "连不上" in text, text[:200])

# ── ③ 状态文件：连不上也要写（面板要能看出"在跑但没通"） ──
time.sleep(2.5)
check("状态文件已生成", os.path.exists(status_path), status_path)
if os.path.exists(status_path):
    status = json.load(open(status_path, encoding="utf-8"))
    check("状态里 connected=false", status.get("connected") is False, str(status))
    check("状态里的 pid 是当前进程", status.get("pid") == proc.pid, str(status))
    check("状态里带着当时用的地址", status.get("url") == DEAD_WS, str(status))

# ── ④ 热重载：改文件，不重启进程 ──
write_settings(WS, TOKEN)
connected = False
whoami = ""
for _ in range(30):  # 最多等 15 秒（轮询 1s + 重连 + 注册）
    time.sleep(0.5)
    is_error, text = call("team_whoami")
    if not is_error:
        connected = True
        whoami = text
        break
check("改设置文件后自己连上了（没重启进程）", connected, whoami[:200])
check("身份是 demo agent echo", "@echo" in whoami, whoami[:200])
print("--- whoami ---")
print(whoami.strip())

# ── ⑤ 状态文件跟着变成"已连接" ──
time.sleep(2.5)
status = json.load(open(status_path, encoding="utf-8"))
check("状态里 connected=true", status.get("connected") is True, str(status))
check("状态里带着新地址", status.get("url") == WS, str(status))
check("状态里有身份摘要", "@echo" in str(status.get("agent", "")), str(status))

# ── ⑥ 六个工具都能干活 ──
is_error, channels = call("team_list_channels")
check("team_list_channels 成功", not is_error, channels[:200])
channel_id = None
for line in channels.splitlines():
    if "（chn" in line:
        channel_id = line.split("（")[1].split("）")[0]
        break
check("拿到频道 id", channel_id is not None, channels[:300])

is_error, members = call("team_list_members", channel_id=channel_id)
check("team_list_members 成功", not is_error, members[:200])
check("成员里有 admin", "@admin" in members, members[:300])

is_error, sent = call("team_send_message", channel_id=channel_id,
                      text="[mcp e2e] 热重载之后发的")
check("team_send_message 成功", not is_error, sent[:200])

admin = http("/api/auth/login", "POST", {"username": "admin", "password": "admin123"})
admin_token = admin["token"]
msgs = http(f"/api/channels/{channel_id}/messages?limit=20", token=admin_token)
items = msgs["messages"] if isinstance(msgs, dict) else msgs
check(
    "消息真的落库（HTTP 侧可见）",
    any("[mcp e2e]" in json.dumps(m, ensure_ascii=False) for m in items),
    str(items)[:300],
)

is_error, history = call("team_read_messages", channel_id=channel_id, limit=10)
check("team_read_messages 成功", not is_error, history[:200])
check("历史里能看到刚发的", "[mcp e2e]" in history, history[:300])
check("发送者渲染成 @echo", "@echo" in history, history[:300])

# ── ⑦ 提示词（第三方宿主那一侧的能力） ──
send("prompts/list", {})
resp = recv() or {}
prompts = resp.get("result", {}).get("prompts", [])
check("包含 hook 提示词", any(p["name"] == "hook_transport" for p in prompts), str([p["name"] for p in prompts]))
send("prompts/get", {"name": "reply_etiquette"})
resp = recv() or {}
messages = resp.get("result", {}).get("messages", [])
body = "".join(m.get("content", {}).get("text", "") for m in messages)
check("提示词正文非空", len(body) > 50, body[:120])

# ── ⑧ 事件：管理员 @echo ──
http(f"/api/channels/{channel_id}/messages", "POST",
     {"text": "@echo 你好，这是 MCP 端到端测试，请回一句"}, token=admin_token)
is_error, event = call("team_wait_events", timeout_secs=10)
check("team_wait_events 成功", not is_error, event[:200])
check("收到了任务", "收到任务" in event, event[:400])

check("进程未退出", proc.poll() is None, f"exit={proc.poll()}")

proc.stdin.close()
try:
    proc.wait(timeout=5)
except subprocess.TimeoutExpired:
    proc.kill()
err = proc.stderr.read()
if err.strip():
    print("--- stderr（末尾）---")
    print("\n".join(err.strip().splitlines()[-8:]))

print()
if failures:
    print(f"{len(failures)} 项失败: {failures}")
    sys.exit(1)
print("全部通过")
