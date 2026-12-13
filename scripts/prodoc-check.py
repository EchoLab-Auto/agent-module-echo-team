#!/usr/bin/env python3
"""ProDoc 文档群自查。

本仓的 `document/` 是一个 ProDoc 文档群（每个 `.md` 是画布上一个框）。Core 的
`prodoc_check` 工具只认它配置里的文档根，所以这里留一份等价的离线检查：改完
文档、提交之前跑一次。

判据对齐 `prodoc_check`：断链 / 连线自身 / 重复 id / 循环连线 / 孤立文档 / 空正文
/ 超长文档 / 缺参数区 / 只声明单轴坐标。外加本仓自己的两条：**棵树结构**（无多父）
与**坐标符合树的排布规则**（左→右，父取首尾子的中点）。

用法：

    python3 scripts/prodoc-check.py            # 默认检查 ./document
    python3 scripts/prodoc-check.py path/to/dir
"""

import glob
import io
import os
import re
import sys

# 与 document/documentation-guide.md 里的排布规则同一组数
COLUMN_WIDTH = 300
ROW_HEIGHT = 168
ORIGIN = 48


def parse(path):
    raw = io.open(path, encoding="utf-8").read()
    if not raw.startswith("---\n"):
        return None
    head, body = raw[4:].split("\n---\n", 1)

    def grab(key):
        match = re.search(rf"^{key}:\s*(.+)$", head, re.M)
        return match.group(1).strip() if match else None

    x, y = grab("x"), grab("y")
    links = [
        item.split("|")[0].split(">")[0].strip()
        for item in re.findall(r'"([^"]*)"', grab("link") or "")
    ]
    return {
        "prodoc": grab("prodoc"),
        "id": grab("id"),
        "title": grab("title"),
        "x": int(x) if x and x.isdigit() else None,
        "y": int(y) if y and y.isdigit() else None,
        "links": links,
        "body": body,
        "h2": re.findall(r"^## (.+)$", body, re.M),
    }


def main(root):
    docs, problems = {}, []

    for path in sorted(glob.glob(f"{root}/**/*.md", recursive=True)):
        name = os.path.basename(path)[:-3]
        doc = parse(path)
        if doc is None:
            problems.append(f"{path}: 缺参数区")
            continue
        doc["path"] = path

        if doc["prodoc"] != "true":
            problems.append(f"{path}: 缺 prodoc: true")
        if doc["id"] != name:
            problems.append(f"{path}: id({doc['id']}) ≠ 文件名({name})")
        if not doc["title"]:
            problems.append(f"{path}: 缺 title")
        if (doc["x"] is None) != (doc["y"] is None):
            problems.append(f"{path}: 只声明单轴坐标")
        elif doc["x"] is None:
            problems.append(f"{path}: 缺坐标")
        if len(doc["body"].strip()) < 200:
            problems.append(f"{path}: 正文过短")
        if len(doc["body"].splitlines()) > 400:
            problems.append(f"{path}: 正文过长（{len(doc['body'].splitlines())} 行）")
        if name in doc["links"]:
            problems.append(f"{path}: 连线自身")
        if name in docs:
            problems.append(f"重复 id：{name}")
        docs[name] = doc

    # 树：先建父表，再查多父 / 环 / 孤立
    parent = {}
    for name, doc in docs.items():
        for target in doc["links"]:
            if target not in docs:
                problems.append(f"{name}: 画布连线指向不存在的文档「{target}」")
                continue
            if target in parent:
                problems.append(f"{name}: 多父——{target} 已被 {parent[target]} 指向")
            parent[target] = name

    for start in docs:
        walked, cur = set(), start
        while cur in parent:
            if cur in walked:
                problems.append(f"循环连线：{start} → … → {cur}")
                break
            walked.add(cur)
            cur = parent[cur]

    for name in docs:
        if name != "index" and name not in parent:
            problems.append(f"{name}: 孤立文档（没有任何入边）")

    # 正文相对链接
    for name, doc in docs.items():
        base = os.path.dirname(doc["path"])
        for href in re.findall(r"\]\((\./[^)#]+)\)", doc["body"]):
            if not os.path.exists(os.path.normpath(os.path.join(base, href))):
                problems.append(f"{name}: 正文断链 {href}")

    # 导航密度：一篇文档 2-6 个 H2
    for name, doc in docs.items():
        if not 2 <= len(doc["h2"]) <= 6:
            problems.append(f"{name}: H2 数量 {len(doc['h2'])}（要求 2-6）")

    # 坐标：一棵自左向右的树，父取首尾子的中点
    def children(node):
        return sorted(
            [c for c in docs if parent.get(c) == node], key=lambda c: docs[c]["y"] or 0
        )

    rows, cursor = {}, [0]

    def walk(node):
        kids = children(node)
        if not kids:
            rows[node] = cursor[0]
            cursor[0] += 1
            return
        for kid in kids:
            walk(kid)
        rows[node] = (rows[kids[0]] + rows[kids[-1]]) / 2

    if "index" in docs:
        walk("index")
        for name, row in rows.items():
            depth, cur = 0, name
            while cur in parent:
                depth += 1
                cur = parent[cur]
            want = (ORIGIN + COLUMN_WIDTH * depth, int(ORIGIN + ROW_HEIGHT * row))
            have = (docs[name]["x"], docs[name]["y"])
            if have != want:
                problems.append(f"{name}: 坐标 {have} 应为 {want}")

    print(f"{len(docs)} 篇：{', '.join(sorted(docs))}\n")

    # 拓扑（便于对照画布）
    for name in sorted(rows, key=lambda n: rows[n]):
        kids = children(name)
        print(f"  {name:16} row={rows[name]:<5} → {', '.join(kids) if kids else '（叶子）'}")

    print()
    if problems:
        print("问题：")
        for problem in problems:
            print("  -", problem)
        return 1
    print("ProDoc 自查全部通过")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1] if len(sys.argv) > 1 else "document"))
