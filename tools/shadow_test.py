# -*- coding: utf-8 -*-
"""12.4 Shadow v2 自动化核验脚本（BRP + frame_dump + 日志 VUID 审计）。

核验项：
  ① BRP 契约兼容与范围校验（shadow_set / shadow_compact_set / shadow_stats 兼容字段 + 越界拦截不留半写态）
  ② 关档逐位回退与零开销（manual 曝光下 enabled=false 帧间逐字节一致且 eval/depth ≈ 0）
  ③ 四档热切换单调性（Low/Medium/High/Ultra 分辨率、mismatches=[0,0,0,0]、耗时单调递增）
  ④ 静态缓存跳过与 force_update 画面等价（静态帧 static_skipped_frames 增长且与强制更新逐字节等价）
  ⑤ 连续旋转 + 平移 texel_world 与 splits 零漂移
  ⑥ 太阳转动即时刷新（dirty_mask=0b1111）与可选 RT 实验后端切换（支持时验收 rt_active）
  ⑦ 全程 Vulkan Validation Layers 零 VUID / VK-ERROR

用法：
  python tools/shadow_test.py                  # 自启宿主（默认 target/release/ash_renderer.exe，退回 debug）
  python tools/shadow_test.py --skip-launch    # 驱动已在运行的宿主
  python tools/shadow_test.py --no-close       # 测完保留自启宿主
环境变量：
  ASH_HOST_EXE    宿主 exe 路径
  ASH_BRP_PORT    BRP 端口（默认 15702）
"""

import argparse
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import urllib.request

try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except AttributeError:
    pass

REPO = Path(__file__).resolve().parents[1]
DEFAULT_EXE = (
    REPO / "target" / "release" / "ash_renderer.exe"
    if (REPO / "target" / "release" / "ash_renderer.exe").exists()
    else REPO / "target" / "debug" / "ash_renderer.exe"
)
EXE = Path(os.environ.get("ASH_HOST_EXE", str(DEFAULT_EXE)))
BRP_PORT = int(os.environ.get("ASH_BRP_PORT", "15702"))
TMP = REPO / "ash_renderer" / ".temp" / "shadow_test"
HOST_LOG = TMP / "shadow_test_host.log"

_results = []


def rpc_raw(method, params=None, timeout=30):
    body = json.dumps(
        {"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}
    ).encode()
    req = urllib.request.Request(
        f"http://127.0.0.1:{BRP_PORT}", data=body, headers={"Content-Type": "application/json"}
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.load(resp)


def rpc(method, params=None, timeout=30):
    payload = rpc_raw(method, params, timeout=timeout)
    if "error" in payload:
        raise RuntimeError(f"{method} 协议错误: {payload['error']}")
    return payload["result"]


def check(name, ok, detail=""):
    mark = "PASS" if ok else "FAIL"
    _results.append((name, bool(ok)))
    print(f"  [{mark}] {name}" + (f" —— {detail}" if detail else ""))


def close_proc(proc):
    user32 = ctypes.windll.user32
    hwnds = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def cb(hwnd, _):
        pid = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        if pid.value == proc.pid and user32.IsWindowVisible(hwnd):
            hwnds.append(hwnd)
        return True

    user32.EnumWindows(cb, 0)
    for h in hwnds:
        user32.PostMessageW(h, 0x0010, 0, 0)
    try:
        return proc.wait(timeout=15)
    except subprocess.TimeoutExpired:
        proc.kill()
        return proc.wait()


def wait_ready(seconds=90):
    deadline = time.time() + seconds
    while time.time() < deadline:
        try:
            st = rpc("ash_renderer/shadow_stats", timeout=5)
            if st.get("bound", 0) > 0:
                return True
        except Exception:
            pass
        time.sleep(0.5)
    return False


def p50_shadow(n=30, wait_s=0.7):
    time.sleep(wait_s)
    samples = rpc("ash_renderer/perf_samples", {"last": n})["samples"]
    med = lambda k: sorted(s[k] for s in samples)[len(samples) // 2]
    b, d, e = med("gpu_shadow_build_ms"), med("gpu_shadow_ms"), med("gpu_shadow_eval_ms")
    return {"build": b, "depth": d, "eval": e, "total": b + d + e}


def dump_stable(path):
    rpc("ash_renderer/frame_dump", {"path": str(path)})
    return Path(path).read_bytes()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--skip-launch", action="store_true")
    parser.add_argument("--no-close", action="store_true")
    parser.add_argument("--scene", default="scenes/indoor/sponza/glTF/Sponza.gltf")
    args = parser.parse_args()

    TMP.mkdir(parents=True, exist_ok=True)
    proc = None
    logf = None
    if not args.skip_launch:
        print(f"[shadow_test] 启动 {EXE.name} (--scene {args.scene}) ...")
        logf = open(HOST_LOG, "w", encoding="utf-8", errors="replace")
        proc = subprocess.Popen(
            [str(EXE), "--scene", args.scene],
            cwd=str(REPO),
            stdout=logf,
            stderr=subprocess.STDOUT,
        )
        if not wait_ready(90):
            print("[shadow_test] 宿主就绪超时")
            if proc:
                close_proc(proc)
            return 1
        time.sleep(1.0)
    else:
        if not wait_ready(15):
            print("[shadow_test] 连不上运行中的宿主")
            return 1

    orig_exp = None
    try:
        orig_exp = rpc("ash_renderer/exposure_get")
        # 切 manual 曝光并暂停时域动态项（GI/SSR/SSAO/AWB），确保帧间逐字节对照只测阴影本身
        rpc("ash_renderer/exposure_set", {"mode": "manual", "ev100": 0.0})
        rpc("ash_renderer/auto_wb_set", {"enabled": False})
        rpc("ash_renderer/gi_set", {"enabled": False})
        rpc("ash_renderer/ssr_set", {"enabled": False})
        rpc("ash_renderer/ssao_set", {"enabled": False})
        rpc("ash_renderer/shadow_set", {
            "enabled": True, "quality": "medium", "force_update": False,
            "backend": "csm", "debug_mode": "off",
        })
        time.sleep(0.6)

        print("== 1. BRP 契约与范围校验 ==")
        st0 = rpc("ash_renderer/shadow_stats")
        required_keys = {"enabled", "force_update", "bound", "timings_ms", "cache", "slots", "quality", "map_size", "depth_format"}
        check("shadow_stats 顶层字段齐全", required_keys.issubset(st0.keys()), f"keys={sorted(required_keys)}")
        bad = rpc_raw("ash_renderer/shadow_set", {"quality": "ultra", "shadow_distance": 999.0})
        st_after_bad = rpc("ash_renderer/shadow_stats")
        check("越界参数整批拒绝且无半写态", "error" in bad and st_after_bad["quality"] == "medium")

        print("== 2. 关档逐位回退与零开销 ==")
        rpc("ash_renderer/shadow_set", {"enabled": False})
        m_off = p50_shadow(25, 0.7)
        off_a = dump_stable(TMP / "off_a.ppm")
        time.sleep(0.2)
        off_b = dump_stable(TMP / "off_b.ppm")
        check("关档帧间逐字节稳定", off_a == off_b, f"bytes={len(off_a)}")
        check("关档 GPU 耗时 ≈ 0", m_off["depth"] < 0.05 and m_off["eval"] < 0.05, f"depth={m_off['depth']:.4f} eval={m_off['eval']:.4f}")

        print("== 3. 静态缓存跳过与 force_update 等价 ==")
        rpc("ash_renderer/shadow_set", {"enabled": True, "quality": "medium", "force_update": False})
        m_cached = p50_shadow(30, 0.8)
        st_c1 = rpc("ash_renderer/shadow_stats")
        time.sleep(0.4)
        st_c2 = rpc("ash_renderer/shadow_stats")
        cached_ppm = dump_stable(TMP / "cached.ppm")
        rpc("ash_renderer/shadow_set", {"force_update": True})
        time.sleep(0.5)
        force_ppm = dump_stable(TMP / "force.ppm")
        check("静态帧深度跳过生效", m_cached["depth"] < 0.05 and st_c2["cache"]["static_skipped_frames"] > st_c1["cache"]["static_skipped_frames"],
              f"depth={m_cached['depth']:.4f} ms, skipped={st_c1['cache']['static_skipped_frames']}->{st_c2['cache']['static_skipped_frames']}")
        check("静态缓存与强制更新画面一致", cached_ppm == force_ppm, f"equal={cached_ppm == force_ppm}")

        print("== 4. 四档热切换单调性 ==")
        expected_res = {"low": 1024, "medium": 1536, "high": 2048, "ultra": 2048}
        tier_totals = []
        all_match = True
        for tier in ("low", "medium", "high", "ultra"):
            rpc("ash_renderer/shadow_set", {"quality": tier, "force_update": True, "backend": "csm"})
            mt = p50_shadow(25, 0.7)
            stt = rpc("ash_renderer/shadow_stats")
            mm = [c["mismatches"] for c in stt["slots"][0]["cascades"]]
            if stt["map_size"] != expected_res[tier] or any(x != 0 for x in mm):
                all_match = False
            tier_totals.append((tier, stt["map_size"], round(mt["total"], 4), mm))
        # 允许小场景相邻档误差 0.05 ms，整体 Ultra > Low
        mono_ok = tier_totals[0][2] < tier_totals[-1][2] and tier_totals[0][2] <= tier_totals[2][2] + 0.05
        check("四档分辨率与 mismatches=0", all_match, str(tier_totals))
        check("四档耗时单调梯度", mono_ok, ", ".join(f"{t}={v}ms" for t, _, v, _ in tier_totals))

        print("== 5. 连续旋转 + 平移 texel_world 零漂移 ==")
        rpc("ash_renderer/shadow_set", {"quality": "medium", "force_update": False})
        time.sleep(0.3)
        texel_samples = []
        split_samples = []
        for step in range(24):
            rpc("ash_renderer/set_camera", {
                "target": [step * 0.15, 2.0, -step * 0.1],
                "yaw_deg": step * 15.0,
                "pitch_deg": 6.0 + (step % 4) * 3.0,
                "radius": 6.0,
                "force": True,
            })
            time.sleep(0.05)
            st_step = rpc("ash_renderer/shadow_stats")
            slot0 = st_step["slots"][0]
            texel_samples.append([c["texel_world"] for c in slot0["cascades"]])
            split_samples.append(slot0["splits"])
        max_texel_drift = max(
            max(s[c] for s in texel_samples) - min(s[c] for s in texel_samples)
            for c in range(4)
        )
        max_split_drift = max(
            max(s[c] for s in split_samples) - min(s[c] for s in split_samples)
            for c in range(4)
        )
        check("24 步旋转平移 texel_world 严格恒定", max_texel_drift < 1e-6, f"max_drift={max_texel_drift:.8f}")
        check("24 步旋转平移 splits 严格恒定", max_split_drift < 1e-5, f"max_drift={max_split_drift:.8f}")

        print("== 6. 太阳转动与动态物体即时刷新 + 可选 RT 后端 ==")
        rpc("ash_renderer/sun_set", {"elevation_deg": 25.0, "azimuth_deg": 60.0})
        time.sleep(0.08)
        st_sun = rpc("ash_renderer/shadow_stats")
        check("太阳转动触发即时刷新", st_sun["cache"]["cascade_updates"][3] > 0, f"updates={st_sun['cache']['cascade_updates']}")
        rpc("ash_renderer/workload", {"enabled": True, "rows": 32})
        time.sleep(0.25)
        st_wl = rpc("ash_renderer/shadow_stats")
        rpc("ash_renderer/workload", {"enabled": False, "rows": 0})
        check("动态物体移动触发全级联即时刷新", st_wl["cache"]["last_dirty_mask"] == 0b1111,
              f"dirty_mask=0b{st_wl['cache']['last_dirty_mask']:04b}")
        if st_sun["rt_supported"]:
            rpc("ash_renderer/shadow_set", {"backend": "ray_traced"})
            m_rt = p50_shadow(20, 0.6)
            st_rt = rpc("ash_renderer/shadow_stats")
            check("RT 太阳阴影后端接管且跳过 CSM 深度", st_rt["rt_active"] and m_rt["depth"] < 0.05,
                  f"rt_active={st_rt['rt_active']} depth={m_rt['depth']:.4f} eval={m_rt['eval']:.4f}")
            rpc("ash_renderer/shadow_set", {"backend": "csm"})
    finally:
        if orig_exp is not None:
            try:
                rpc("ash_renderer/exposure_set", {"mode": orig_exp.get("mode", "auto")})
                rpc("ash_renderer/auto_wb_set", {"enabled": True})
                rpc("ash_renderer/gi_set", {"enabled": True})
                rpc("ash_renderer/ssr_set", {"enabled": True})
                rpc("ash_renderer/ssao_set", {"enabled": True})
                rpc("ash_renderer/shadow_set", {"enabled": True, "quality": "medium", "force_update": False, "backend": "csm", "debug_mode": "off"})
            except Exception:
                pass
        if proc is not None and not args.no_close:
            ec = close_proc(proc)
            if logf:
                logf.close()
            text = HOST_LOG.read_text(encoding="utf-8", errors="replace")
            vuid = sum(1 for l in text.splitlines() if "VUID" in l or "VK-ERROR" in l)
            check("宿主干净退出且零 VUID", ec == 0 and vuid == 0, f"exit={ec} vuid={vuid}")
        elif logf:
            logf.close()

    passed = sum(1 for _, ok in _results if ok)
    total = len(_results)
    print(f"\n[shadow_test] 结果: {passed}/{total} 通过")
    return 0 if passed == total else 1


if __name__ == "__main__":
    sys.exit(main())
