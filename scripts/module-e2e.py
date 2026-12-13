#!/usr/bin/env python3
"""端到端：**两个进程的协作**。

这是新分工的核心验证——模块不碰 Team，`echo-team-mcp` 不碰面板，两者只通过
两个文件交换状态：

```text
agent-module-echo-team ──写──> agent.json ──读（每秒）──> echo-team-mcp
agent-module-echo-team <──读── status.json <──写（每 2s）── echo-team-mcp
```

本脚本起两个进程，然后：

1. 面板命令域 `set` 写入真实地址与令牌；
2. 确认 `echo-team-mcp` **自己发现**了改动并连上（模块没通知它，它靠 mtime）；
3. 确认模块能读到「已连接」（靠 status.json 心跳）；
4. 确认工具真的能干活（走 MCP 那一侧）。

前提：另有一个 Team 在 127.0.0.1:8799（临时数据目录 + demo agent）。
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
MODULE_BIN = sys.argv[1] if len(sys.argv) > 1 else "./target/debug/agent-module-echo-team"
MCP_BIN = sys.argv[2] if len(sys.argv) > 2 else "./target/debug/echo-team-mcp"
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


sandbox = tempfile.mkdtemp(prefix="echo-team-module-e2e-")
settings_path = os.path.join(sandbox, "echoteam", "agent.json")
status_path = os.path.join(sandbox, "echoteam", "status.json")

env = dict(os.environ)
env["XDG_CONFIG_HOME"] = sandbox
env.pop("ECHOTEAM_URL", None)
env.pop("ECHOTEAM_AGENT_TOKEN", None)
env["ECHOTEAM_LOG"] = "warn"
env["RUST_LOG"] = "warn"

# ── 起两个进程：MCP 先起（它一开始没有配置，连不上是预期的） ──
mcp = subprocess.Popen(
    [MCP_BIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    text=True, bufsize=1, env=env,
)
module = subprocess.Popen(
    [MODULE_BIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env
)

# ── MCP 侧的极简客户端 ──
_next_id = 0


def mcp_send(method, params=None, notify=False):
    global _next_id
    msg = {"jsonrpc": "2.0", "method": method}
    if params is not None:
        msg["params"] = params
    if not notify:
        _next_id += 1
        msg["id"] = _next_id
    mcp.stdin.write(json.dumps(msg) + "\n")
    mcp.stdin.flush()


def mcp_recv():
    line = mcp.stdout.readline()
    return json.loads(line) if line else None


def mcp_tool(name, **arguments):
    mcp_send("tools/call", {"name": name, "arguments": arguments})
    resp = mcp_recv() or {}
    result = resp.get("result", {})
    text = "".join(c.get("text", "") for c in result.get("content", []))
    return result.get("isError") is True, text


mcp_send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                        "clientInfo": {"name": "e2e", "version": "0"}})
mcp_recv()
mcp_send("notifications/initialized", {}, notify=True)

# ── 模块侧（4 字节长度前缀帧） ──
def module_send(frame):
    body = json.dumps(frame).encode()
    module.stdin.write(struct.pack("<I", len(body)) + body)
    module.stdin.flush()


def module_recv(timeout=20.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        head = module.stdout.read(4)
        if len(head) < 4:
            return None
        size = struct.unpack("<I", head)[0]
        return json.loads(module.stdout.read(size))
    return None


def module_invoke(contribution, payload=None, call_id=None):
    call_id = call_id or f"c-{int(time.time() * 1e6)}"
    module_send({
        "type": "invoke",
        "payload": {"call_id": call_id, "contribution": contribution, "ctx": {},
                    "payload": payload or {}},
    })
    frame = module_recv() or {}
    return (frame.get("payload") or {}).get("outcome") or {}


def settings(action, **extra):
    outcome = module_invoke(SETTINGS_METHOD, {"action": action, **extra})
    if outcome.get("status") == "error":
        return {"error": outcome.get("message")}
    return outcome.get("result") or {}


# 模块握手
module_send({"type": "hello", "payload": {"protocol": "echo-module", "version": 1,
                                          "module_id": MODULE_ID, "config": {}}})
welcome, register, ready = module_recv(), module_recv(), module_recv()
check("模块握手完成", all(f is not None for f in (welcome, register, ready)),
      f"{welcome},{ready}")

# ── ① 初始：没配置，模块如实报"没检测到 echo-team-mcp 在跑"？不——它在跑，只是没通 ──
view = settings("get")
check("get 有 url", "url" in view, str(view))
check("初始没有令牌", view.get("has_token") is False, str(view))
check("初始未连接", view.get("connected") is False, str(view))

# ── ② MCP 侧此时也连不上 ──
is_error, text = mcp_tool("team_whoami")
check("MCP 侧初始连不上", is_error, text[:120])

# ── ③ 模块写入真实配置（这一步之后 MCP 应该自己发现） ──
saved = settings("set", url=WS, token=TOKEN)
check("set 保存成功", saved.get("saved") is True, str(saved))
check("set 报告已连上", saved.get("connected") is True, str(saved))
print("--- set 回执 ---")
print(saved.get("message"))

check("设置文件已落盘", os.path.exists(settings_path), settings_path)
mode = oct(os.stat(settings_path).st_mode & 0o777) if os.path.exists(settings_path) else "?"
check("设置文件权限 0600", mode == "0o600", mode)

# ── ④ MCP 侧自己连上了（模块没通知它，靠 mtime 轮询） ──
is_error, whoami = mcp_tool("team_whoami")
check("MCP 侧连上了", not is_error, whoami[:200])
check("身份是 demo agent echo", "@echo" in whoami, whoami[:200])
print("--- whoami ---")
print(whoami.strip())

# ── ⑤ 状态文件：MCP 写，模块读 ──
time.sleep(2.5)
check("状态文件已生成", os.path.exists(status_path), status_path)
if os.path.exists(status_path):
    status = json.load(open(status_path, encoding="utf-8"))
    check("状态里 connected=true", status.get("connected") is True, str(status))
    check("状态里的 pid 是 MCP 进程", status.get("pid") == mcp.pid, str(status))

view = settings("get")
check("模块读到已连接", view.get("connected") is True, str(view))
check("模块显示了身份摘要", "@echo" in str(view.get("agent", "")), str(view))
check("模块不回传明文令牌",
      TOKEN not in json.dumps(view, ensure_ascii=False), str(view))

status_view = settings("status")
check("status 动作也报已连接", status_view.get("connected") is True, str(status_view))

# ── ⑥ 工具真的能干活（走 MCP 那一侧，模块不参与） ──
is_error, channels = mcp_tool("team_list_channels")
check("team_list_channels 成功", not is_error, channels[:200])
channel_id = None
for line in channels.splitlines():
    if "（chn" in line:
        channel_id = line.split("（")[1].split("）")[0]
        break
check("拿到频道 id", channel_id is not None, channels[:300])

is_error, sent = mcp_tool("team_send_message", channel_id=channel_id,
                          text="[module e2e] 由模块写配置、MCP 发的消息")
check("team_send_message 成功", not is_error, sent[:200])

admin = http("/api/auth/login", "POST", {"username": "admin", "password": "admin123"})
admin_token = admin["token"]
msgs = http(f"/api/channels/{channel_id}/messages?limit=20", token=admin_token)
items = msgs["messages"] if isinstance(msgs, dict) else msgs
check(
    "消息真的落库（HTTP 侧可见）",
    any("[module e2e]" in json.dumps(m, ensure_ascii=False) for m in items),
    str(items)[:300],
)

# ── ⑦ 提示词：模块把 MCP crate 里的模板交给 Core ──
outcome = module_invoke(f"{MODULE_ID}:prompt:reply_etiquette")
check("提示词块返回 ok", outcome.get("status") == "ok", str(outcome))
check("提示词正文非空", len(str(outcome.get("text", ""))) > 50, str(outcome)[:120])

# ── ⑧ 改地址：模块写文件，MCP 跟过去（再改回错误的，看它是否如实报断开） ──
saved = settings("set", url="ws://127.0.0.1:9/ws/agent")
check("改为坏地址也算保存成功", saved.get("saved") is True, str(saved))
check("改成坏地址后不再报已连接", saved.get("connected") is False, str(saved))
view = settings("get")
check("get 里也变成未连接", view.get("connected") is False, str(view))
is_error, text = mcp_tool("team_whoami")
check("MCP 侧也断了", is_error, text[:150])

# 改回正确地址
saved = settings("set", url=WS)
check("改回正确地址后重新连上", saved.get("connected") is True, str(saved))

check("两个进程都还活着", module.poll() is None and mcp.poll() is None,
      f"module={module.poll()} mcp={mcp.poll()}")

# 收尾
module_send({"type": "drain", "payload": {"deadline_ms": 2000}})
mcp.stdin.close()
for proc in (module, mcp):
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()

for name, proc in (("module", module), ("mcp", mcp)):
    err = proc.stderr.read()
    if err.strip():
        print(f"--- {name} stderr（末尾）---")
        print("\n".join(err.strip().splitlines()[-5:]))

print()
if failures:
    print(f"{len(failures)} 项失败: {failures}")
    sys.exit(1)
print("全部通过")
