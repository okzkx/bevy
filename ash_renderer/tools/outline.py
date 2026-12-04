"""打印单个 Rust 文件的带缩进大纲（按花括号深度，忽略字符串与 // 注释）。

用法（从仓库根运行）：
    python ash_renderer/tools/outline.py <path/to/file.rs>

只读分析，不写文件。
"""
import re, sys

fn = sys.argv[1]
src = open(fn, encoding="utf-8").read().splitlines()
depth = 0
for i, line in enumerate(src):
    start_depth = depth
    print(f"{i+1:5d}|{' '*(depth)} {line}")
    # crude brace counting ignoring strings
    code = re.sub(r'"(\\.|[^"\\])*"', '""', line)
    code = re.sub(r"//.*$", "", code)
    depth += code.count("{") - code.count("}")
