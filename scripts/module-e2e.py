#!/usr/bin/env python3
"""单进程模块端到端：需要 127.0.0.1:8799 上的隔离 demo 服务。"""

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

MODULE_ID = "echo-agent.echo-team"
SETTINGS_METHOD = "echo-team.settings"
TOKEN = open(os.environ.get("ET_TEST_TOKEN_FILE", "/tmp/et-e2e/data/agent-token.txt"), encoding="utf-8").read().strip()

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
env["ECHOTEAM_CONFIG_DIR"] = sandbox
env.pop("ECHOTEAM_URL", None)
env.pop("ECHOTEAM_AGENT_TOKEN", None)
env["ECHOTEAM_LOG"] = "warn"
env["RUST_LOG"] = "warn"

# 只有实例持有连接
module = subprocess.Popen(
    [MODULE_BIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env
)

def instance_tool(name, **arguments):
    outcome = module_invoke("echoteam:custom", {"method": name, "payload": arguments})
    return outcome.get("status") != "ok", outcome.get("result") or outcome.get("message", "")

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

# 未配置
view = settings("get")
check("get 有 url", "url" in view, str(view))
check("初始没有令牌", view.get("has_token") is False, str(view))
check("初始未连接", view.get("connected") is False, str(view))

# ── ② 实例此时也连不上 ──
is_error, text = instance_tool("team_whoami")
check("实例初始连不上", is_error, text[:120])

# 保存配置后自动重连
saved = settings("set", url=WS, token=TOKEN)
check("set 保存成功", saved.get("saved") is True, str(saved))
check("set 报告已连上", saved.get("connected") is True, str(saved))
print("--- set 回执 ---")
print(saved.get("message"))

check("设置文件已落盘", os.path.exists(settings_path), settings_path)
mode = oct(os.stat(settings_path).st_mode & 0o777) if os.path.exists(settings_path) else "?"
check("设置文件权限 0600", mode == "0o600", mode)

# 验证实例身份
is_error, whoami = instance_tool("team_whoami")
check("实例连上了", not is_error, whoami[:200])
check("身份是 demo agent echo", "@echo" in whoami, whoami[:200])
print("--- whoami ---")
print(whoami.strip())

# 模块自身写心跳
time.sleep(2.5)
check("状态文件已生成", os.path.exists(status_path), status_path)
if os.path.exists(status_path):
    status = json.load(open(status_path, encoding="utf-8"))
    check("状态里 connected=true", status.get("connected") is True, str(status))
    check("状态里的 pid 是 模块进程", status.get("pid") == module.pid, str(status))

view = settings("get")
check("模块读到已连接", view.get("connected") is True, str(view))
check("模块显示了身份摘要", "@echo" in str(view.get("agent", "")), str(view))
check("模块不回传明文令牌",
      TOKEN not in json.dumps(view, ensure_ascii=False), str(view))

status_view = settings("status")
check("status 动作也报已连接", status_view.get("connected") is True, str(status_view))

# 实例工具收发
is_error, channels = instance_tool("team_list_channels")
check("team_list_channels 成功", not is_error, channels[:200])
channel_id = None
for line in channels.splitlines():
    if "（chn" in line:
        channel_id = line.split("（")[1].split("）")[0]
        break
check("拿到频道 id", channel_id is not None, channels[:300])

marker = f"[module e2e] {time.time_ns()}"
is_error, sent = instance_tool("team_send_message", channel_id=channel_id, text=marker)
check("team_send_message 成功", not is_error, sent[:200])

admin = http("/api/auth/login", "POST", {"username": "admin", "password": "admin123"})
admin_token = admin["token"]
for _ in range(30):
    msgs = http(f"/api/channels/{channel_id}/messages?limit=20", token=admin_token)
    items = msgs["messages"] if isinstance(msgs, dict) else msgs
    if marker in json.dumps(items):
        break
    time.sleep(0.1)
check(
    "本轮消息真的落库（HTTP 侧可见）",
    marker in json.dumps(items),
    str(items)[:300],
)

# ── ⑦ 提示词：模块把 MCP crate 里的模板交给 Core ──
outcome = module_invoke(f"{MODULE_ID}:prompt:reply_etiquette")
check("提示词块返回 ok", outcome.get("status") == "ok", str(outcome))
check("提示词正文非空", len(str(outcome.get("text", ""))) > 50, str(outcome)[:120])

# 改为不可用地址，验证状态刷新
saved = settings("set", url="ws://127.0.0.1:9/ws/agent")
check("改为坏地址也算保存成功", saved.get("saved") is True, str(saved))
check("改成坏地址后不再报已连接", saved.get("connected") is False, str(saved))
view = settings("get")
check("get 里也变成未连接", view.get("connected") is False, str(view))
is_error, text = instance_tool("team_whoami")
check("实例也断了", is_error, text[:150])

# 改回正确地址
saved = settings("set", url=WS)
check("改回正确地址后重新连上", saved.get("connected") is True, str(saved))

check("模块还在运行", module.poll() is None, str(module.poll()))

# 收尾
module_send({"type": "drain", "payload": {"deadline_ms": 2000}})
try:
    module.wait(timeout=5)
except subprocess.TimeoutExpired:
    module.kill()
    module.wait()
if module.returncode:
    print(module.stderr.read().decode(errors="replace")[-1000:])

print()
if failures:
    print(f"{len(failures)} 项失败: {failures}")
    sys.exit(1)
print("全部通过")
