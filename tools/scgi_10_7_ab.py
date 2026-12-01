"""10.7 A/B：分别启动基线/修复版 exe，在默认机位采 SCGI 多跳开关读数与截图。
用法：python tools/scgi_10_7_ab.py <tag> <exe路径>；产物写 .temp/10.7_verify/<tag>/。"""
import json, subprocess, sys, time, urllib.request

sys.dont_write_bytecode = True  # tools/* 是 Cargo workspace glob，别生成 __pycache__
from pathlib import Path

import numpy as np
from PIL import Image

PORT = 15702


def call(method, params=None, timeout=60):
    body = {"jsonrpc": "2.0", "id": 1, "method": "ash_renderer/" + method}
    if params is not None:
        body["params"] = params
    req = urllib.request.Request(f"http://127.0.0.1:{PORT}", json.dumps(body).encode(),
                                 {"Content-Type": "application/json"})
    r = json.loads(urllib.request.urlopen(req, timeout=timeout).read())
    if "error" in r:
        raise RuntimeError(f"{method}: {r['error']}")
    return r["result"]


def luma_stats(path):
    a = np.asarray(Image.open(path).convert("RGB")).astype(float) / 255
    l = (a @ [0.2126, 0.7152, 0.0722])[80:]
    return {"mean": l.mean(), "p10": np.percentile(l, 10), "p50": np.percentile(l, 50),
            "p90": np.percentile(l, 90)}


def main():
    tag, exe = sys.argv[1], sys.argv[2]
    out = Path(".temp/10.7_verify").resolve() / tag
    out.mkdir(parents=True, exist_ok=True)
    log = open(out / "run.log", "w", encoding="utf-8")
    proc = subprocess.Popen([exe], stdout=log, stderr=subprocess.STDOUT)
    try:
        for _ in range(180):
            try:
                call("perf_stats")
                break
            except Exception:
                time.sleep(1)
        time.sleep(20)
        call("exposure_set", {"mode": "manual"})
        res = {}
        for name, gi in [("mb_on", {"scgi": True, "multi_bounce": True}),
                         ("mb_off", {"scgi": True, "multi_bounce": False}),
                         ("ibl", {"scgi": False, "multi_bounce": True})]:
            call("gi_set", gi)
            time.sleep(12)
            entry = {"scgi": call("scgi_stats"), "gi": call("gi_stats").get("estimation")}
            if name == "mb_on":
                # 心跳存活：连续采样 ~300 帧窗口的 bounce 命中率
                rates = []
                for _ in range(10):
                    e = call("gi_stats")["estimation"]
                    h, m = e.get("bounce_hits", 0), e.get("bounce_misses", 0)
                    rates.append(h / max(h + m, 1))
                    time.sleep(0.5)
                entry["bounce_rates"] = rates
            p = out / f"{name}.png"
            call("frame_dump", {"path": str(p)})
            time.sleep(1.5)
            entry["luma"] = luma_stats(p)
            res[name] = entry
        call("gi_set", {"scgi": True, "multi_bounce": True})
        for view in (10, 14):
            call("gi_set", {"view": view})
            time.sleep(3)
            call("frame_dump", {"path": str(out / f"view{view}.png")})
            time.sleep(1.5)
        call("gi_set", {"view": 0})
        (out / "results.json").write_text(json.dumps(res, indent=1), encoding="utf-8")
        on, off = res["mb_on"]["scgi"]["l0_covered_mean"], res["mb_off"]["scgi"]["l0_covered_mean"]
        print(tag, "l0 on", [round(x, 1) for x in on], "off", [round(x, 1) for x in off],
              "gain %.1f%%" % (100 * (sum(on) / sum(off) - 1)))
        for k, v in res.items():
            e = v["gi"] or {}
            print(" ", k, {x: round(y, 4) for x, y in v["luma"].items()},
                  "bh", e.get("bounce_hits"), "bm", e.get("bounce_misses"))
        print("  rates", [round(r, 3) for r in res["mb_on"]["bounce_rates"]])
    finally:
        proc.kill()
        log.close()


if __name__ == "__main__":
    main()
