"""扫描 scene/remote/overlay，列出含 ≥2 个顶层共享类型（pub / pub(crate) / pub(in …) 的
struct / trait / enum）的 .rs 文件——《代码生成规范》§2.2「一类型一文件」的候选自查。

用法（从仓库根运行）：
    python ash_renderer/tools/scan_types.py

只读分析，打印到标准输出。
"""
import os, re, sys

roots = [
    r"ash_renderer/src/scene",
    r"ash_renderer/src/remote",
    r"ash_renderer/src/overlay",
]
pat = re.compile(r"^(pub(?:\(crate\)|\(in [^)]*\))?)[^=;]*\b(struct|trait|enum)\s+([A-Za-z_]\w*)")
attrpat = re.compile(r"^\s*#\[")
res = []
for root in roots:
    for dirpath, dirnames, filenames in os.walk(root):
        # skip subdirs that already are mod.rs directories? keep listing anyway
        for fn in filenames:
            if not fn.endswith(".rs"):
                continue
            p = os.path.join(dirpath, fn)
            types = []
            with open(p, encoding="utf-8") as f:
                lines = f.read().splitlines()
            for i, line in enumerate(lines):
                m = pat.match(line)
                if m:
                    types.append((m.group(3), m.group(2), m.group(1), i + 1))
            if len(types) >= 2:
                res.append((p, types))
for p, types in sorted(res):
    print(p, len(types))
    for t in types:
        print("   ", t)
