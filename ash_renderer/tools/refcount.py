"""统计 scene/remote/overlay 内每个类型名的引用次数与持有文件数，评估共享类型的扩散面
（拆分前判断哪些类型真的跨文件共用）。

用法（从仓库根运行）：
    python ash_renderer/tools/refcount.py

只读分析，打印到标准输出。
"""
import re, os, sys

roots = [r"ash_renderer/src/scene", r"ash_renderer/src/remote", r"ash_renderer/src/overlay"]
files = []
for root in roots:
    for dp, dn, fns in os.walk(root):
        for fn in fns:
            if fn.endswith(".rs"):
                files.append(os.path.join(dp, fn).replace("\\", "/"))

contents = {f: open(f, encoding="utf-8").read() for f in files}
allsrc = "\n".join(contents.values())

names = set()
for src in contents.values():
    for m in re.finditer(r"\b(?:struct|enum|trait)\s+([A-Z]\w*)", src):
        names.add(m.group(1))

for n in sorted(names):
    cnt = len(re.findall(r"\b" + n + r"\b", allsrc))
    holders = [f for f, s in contents.items() if re.search(r"\b" + n + r"\b", s)]
    print(f"{n}\t{cnt}\t{len(holders)}\t{os.path.basename(holders[0]) if holders else ''}")
