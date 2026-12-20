"""BRP 薄客户端（3.12/3.13）：把宿主 bevy_remote 的 HTTP JSON-RPC 协议封装成逐命令
形状，AI 免记协议即可完成"查询 → 改 Transform → 相机环绕推拉 → 虚拟鼠标操控"闭环。

用法:
  python tools/brp.py tree                                        # 场景层级树（ash_renderer/scene_tree）
  python tools/brp.py inspect --entity 4v1                        # 实体详情（world.inspect）
  python tools/brp.py query --with Mesh3d --option all            # 实体查询（world.query）
  python tools/brp.py set-transform 4v1 --translation 0 0.3 0 [--rotation-deg Y P R] [--scale X Y Z]
  python tools/brp.py camera [--yaw-deg 30] [--pitch-deg 15] [--radius 2] [--target X Y Z] [--zoom 0.9]
  python tools/brp.py mouse-move --x 640 --y 360                  # 虚拟鼠标移动（points 域逻辑像素，左上原点）
  python tools/brp.py mouse-button --button left --action press   # 虚拟按下/抬起（press|release）
  python tools/brp.py mouse-button --action release --all         # 释放全部按住键（卡"按住"保险）
  python tools/brp.py mouse-wheel --lines 3                       # 虚拟滚轮（--lines|--pixels 二选一，正值向上滚=推近）
  python tools/brp.py mouse-status                                # 鼠标状态读回（位置/按住键/窗口/本帧滚轮）
  python tools/brp.py discover                                    # 全部可用方法（rpc.discover）
  python tools/brp.py raw --method world.query --params-json '{...}'

组件名支持短名（如 Mesh3d、Transform），内部向宿主 world.list_components 查
全量路径后按"最后一个 :: 段"匹配展开；含 :: 的输入视为全路径原样透传。
虚拟鼠标注入发生在应用层消息缓冲（Messages<WindowEvent>，与 bevy_winit 同层），
不碰用户真实光标/焦点，不受无人模式纪律约束；操作序列先 mouse-move 再 press
（按压需要指针落点），写值统一下一帧生效。
4.1 对象增量族（spawn/replace/stats = ash_renderer 自定义；despawn/remove =
官方 world.despawn_entity / world.remove_components 薄封装——反射通道按组件名
操作，不需要构造组件值）：变更写值均下一帧生效，账本经 Changed/Removed 通道
自动对账，increment_stats 读到的 processed_rows 就是"动了谁"的答案。
4.2 资产增量族（mutate = ash_renderer/mutate_asset，操作本体 asset_ops 可复用层）：
改资产内容走 Assets::get_mut 原位变更，AssetEvent::Modified 经读侧失效联动 →
同柄重传（swap-on-commit）→ 画面次帧生效；stats 的 asset_events/asset_dirty_rows
是事件读数的对账口。
4.3 异步就绪族（load-mesh/load-image = ash_renderer 自定义，操作本体 object_ops
加载封装）：受理即返回**加载中柄**（AssetId 已定型），pending/到货/失败/取消
看 stats 的 readiness 段；路径失败经失败读侧收账（出重试队列，宿主存活），
到货帧画面生效。加载是异步链，命令不等到货。
宿主须先起（cargo run -p ash_renderer）；--host/--port 可覆盖，默认 127.0.0.1:15702。
无鉴权仅本地：与宿主同机使用，不得对网开放（BRP 侦察笔记 §6 边界）。
连接被拒时提示宿主未起，退出码 2；BRP 层错误（含 ENTITY_NOT_FOUND 等）原样
打印后退出码 1。
"""

import argparse
import json
import sys
import urllib.error
import urllib.request

DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 15702  # bevy_remote/src/http.rs DEFAULT_PORT


def rpc(host, port, method, params=None, timeout=10):
    """发一次 JSON-RPC 2.0 请求，返回完整响应（result/error 都在里面）。"""
    body = {"jsonrpc": "2.0", "method": method, "id": 1}
    if params is not None:
        body["params"] = params
    req = urllib.request.Request(
        f"http://{host}:{port}",
        data=json.dumps(body).encode("utf-8"),
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.loads(resp.read().decode("utf-8"))


def resolve_component(host, port, name):
    """短名 → 全限定路径：向宿主要 world.list_components 全量后按尾段匹配；
    含 :: 的输入按全路径原样透传。匹配不到原样返回（让服务端报错收账）。"""
    if "::" in name:
        return name
    try:
        resp = rpc(host, port, "world.list_components")
    except (urllib.error.URLError, OSError):
        return name  # 宿主不可达：交给调用方报连接错误
    names = resp.get("result") or []
    hits = [n for n in names if n.rsplit("::", 1)[-1] == name]
    return hits[0] if len(hits) == 1 else name


def out(resp):
    """收账输出：一行业务状态 + 美化 JSON。错误响应以退出码 1 收账。"""
    print(json.dumps(resp, ensure_ascii=False, indent=2))
    if "error" in resp:
        sys.exit(1)


def cmd_tree(args):
    resp = rpc(args.host, args.port, "ash_renderer/scene_tree")
    if "result" not in resp:
        out(resp)
        return

    def draw(node, depth):
        print("  " * depth + f"{node['label']}  [{node['entity']}]")
        for child in node.get("children", []):
            draw(child, depth + 1)

    result = resp["result"]
    print(f"brp: 相关 {result['relevant']} / 全部 {result['total']}")
    for root in result["roots"]:
        draw(root, 0)


def cmd_inspect(args):
    out(rpc(args.host, args.port, "world.inspect", {"entity": args.entity}))


def cmd_query(args):
    def expand(names):
        return [resolve_component(args.host, args.port, n) for n in names]

    params = {
        "data": {
            "components": expand(args.data),
            "option": expand(args.option) if args.option else [],
        },
        "filter": {
            "with": expand(args.with_),
            "without": expand(args.without),
        },
    }
    out(rpc(args.host, args.port, "world.query", params))


def cmd_set_transform(args):
    params = {"entity": args.entity}
    if args.translation:
        params["translation"] = args.translation
    if args.rotation_deg:
        params["rotation_euler_deg"] = args.rotation_deg
    if args.scale:
        params["scale"] = args.scale
    out(rpc(args.host, args.port, "ash_renderer/set_transform", params))


def cmd_camera(args):
    params = {}
    if args.target:
        params["target"] = args.target
    for key in ("yaw_deg", "pitch_deg", "radius", "zoom"):
        value = getattr(args, key)
        if value is not None:
            params[key] = value
    out(rpc(args.host, args.port, "ash_renderer/set_camera", params))


def cmd_mouse_move(args):
    out(rpc(args.host, args.port, "ash_renderer/mouse_move", {"x": args.x, "y": args.y}))


def cmd_mouse_button(args):
    params = {"action": args.action}
    if args.all:
        params["all"] = True
    elif args.button:
        params["button"] = args.button
    out(rpc(args.host, args.port, "ash_renderer/mouse_button", params))


def cmd_mouse_wheel(args):
    params = {}
    if args.lines is not None:
        params["lines"] = args.lines
    if args.pixels is not None:
        params["pixels"] = args.pixels
    out(rpc(args.host, args.port, "ash_renderer/mouse_wheel", params))


def cmd_mouse_status(args):
    out(rpc(args.host, args.port, "ash_renderer/mouse_status"))


def cmd_virtual_cursor_get(args):
    out(rpc(args.host, args.port, "ash_renderer/virtual_cursor_get"))


def cmd_virtual_cursor_set(args):
    params = {}
    if args.enabled is not None:
        params["enabled"] = args.enabled == "true"
    if args.timeout is not None:
        params["idle_timeout_secs"] = args.timeout
    if args.scale is not None:
        params["scale"] = args.scale
    out(rpc(args.host, args.port, "ash_renderer/virtual_cursor_set", params))


def cmd_spawn(args):
    params = {"source": args.source}
    if args.offset:
        params["offset"] = args.offset
    if args.name_suffix:
        params["name_suffix"] = args.name_suffix
    out(rpc(args.host, args.port, "ash_renderer/spawn_primitive", params))


def cmd_spawn_shape(args):
    params = {"shape": args.shape}
    if args.color:
        params["color"] = args.color
    if getattr(args, "metallic", None) is not None:
        params["metallic"] = args.metallic
    if getattr(args, "roughness", None) is not None:
        params["perceptual_roughness"] = args.roughness
    if args.translation:
        params["translation"] = args.translation
    if args.rotation:
        params["rotation_euler_deg"] = args.rotation
    if args.scale:
        params["scale"] = args.scale
    if args.name:
        params["name"] = args.name
    if getattr(args, "unique", False):
        params["unique"] = True
    out(rpc(args.host, args.port, "ash_renderer/spawn_shape", params))


def cmd_generate_chunks(args):
    params = {
        "chunk_grid": args.chunk_grid,
        "instances_per_chunk": args.instances_per_chunk,
        "spacing": args.spacing,
        "seed": args.seed,
    }
    if args.source:
        params["source"] = args.source
    if args.jitter:
        params["jitter"] = args.jitter
    out(rpc(args.host, args.port, "ash_renderer/generate_chunks", params))


def cmd_ring_census(args):
    params = {"slot": args.slot} if args.slot is not None else None
    out(rpc(args.host, args.port, "ash_renderer/ring_census", params))


def cmd_chunk_census(args):
    out(rpc(args.host, args.port, "ash_renderer/chunk_census"))


def cmd_chunk_despawn(args):
    out(rpc(args.host, args.port, "ash_renderer/chunk_despawn", {"id": args.id}))


def cmd_generate(args):
    params = {
        "count": args.count,
        "columns": args.columns,
        "spacing": args.spacing,
        "seed": args.seed,
    }
    if args.source:
        params["source"] = args.source
    if args.jitter:
        params["jitter"] = args.jitter
    out(rpc(args.host, args.port, "ash_renderer/generate_scene", params))


def cmd_despawn(args):
    out(rpc(args.host, args.port, "world.despawn_entity", {"entity": args.entity}))


def cmd_replace(args):
    params = {"entity": args.entity}
    if args.mesh_from:
        params["mesh_from"] = args.mesh_from
    if args.material_from:
        params["material_from"] = args.material_from
    out(rpc(args.host, args.port, "ash_renderer/replace_handles", params))


def cmd_remove(args):
    params = {
        "entity": args.entity,
        "components": [resolve_component(args.host, args.port, n) for n in args.components],
    }
    out(rpc(args.host, args.port, "world.remove_components", params))


def cmd_mutate(args):
    params = {"entity": args.entity}
    if args.base_color:
        params["base_color"] = [float(x) for x in args.base_color]
    if args.metallic is not None:
        params["metallic"] = float(args.metallic)
    if args.roughness is not None:
        params["perceptual_roughness"] = float(args.roughness)
    if args.slot_base_color_from:
        params["slot_base_color_from"] = args.slot_base_color_from
    if args.mesh_vertex_scale is not None:
        params["mesh_vertex_scale"] = float(args.mesh_vertex_scale)
    if args.image_tint:
        params["image_tint"] = [float(x) for x in args.image_tint]
    out(rpc(args.host, args.port, "ash_renderer/mutate_asset", params))


def cmd_layout_contract(_args):
    out(rpc(args.host, args.port, "ash_renderer/layout_contract"))


def cmd_stats(args):
    out(rpc(args.host, args.port, "ash_renderer/increment_stats"))


def cmd_cull_stats(args):
    out(rpc(args.host, args.port, "ash_renderer/cull_stats"))


def cmd_smaa_set(args):
    out(rpc(args.host, args.port, "ash_renderer/smaa_set", {"enabled": args.enabled.lower() == "true"}))


def cmd_bloom_set(args):
    params = {}
    if args.enabled:
        params["enabled"] = args.enabled.lower() == "true"
    if args.strength is not None:
        params["strength"] = args.strength
    if args.tonemap:
        params["tonemap"] = args.tonemap.lower() == "true"
    if args.curve:
        params["curve"] = args.curve
    if args.gain is not None:
        params["gain"] = args.gain
    out(rpc(args.host, args.port, "ash_renderer/bloom_set", params))


def cmd_shadow_set(args):
    out(rpc(args.host, args.port, "ash_renderer/shadow_set", {"enabled": args.enabled.lower() == "true"}))


def cmd_shadow_stats(args):
    out(rpc(args.host, args.port, "ash_renderer/shadow_stats", {}))


def cmd_light_spawn(args):
    params = {"pos": args.pos, "color": args.color, "radius": args.radius,
              "intensity": args.intensity}
    if args.shadow:
        params["shadow"] = True
    out(rpc(args.host, args.port, "ash_renderer/light_spawn", params))


def cmd_light_update(args):
    params = {"slot": args.slot}
    if args.pos is not None:
        params["pos"] = args.pos
    if args.color is not None:
        params["color"] = args.color
    if args.radius is not None:
        params["radius"] = args.radius
    if args.intensity is not None:
        params["intensity"] = args.intensity
    if args.shadow is not None:
        params["shadow"] = args.shadow == "true"
    out(rpc(args.host, args.port, "ash_renderer/light_update", params))


def cmd_light_remove(args):
    out(rpc(args.host, args.port, "ash_renderer/light_remove", {"slot": args.slot}))


def cmd_light_stats(args):
    out(rpc(args.host, args.port, "ash_renderer/light_stats"))


def cmd_cull_set(args):
    out(rpc(args.host, args.port, "ash_renderer/cull_set_enabled",
            {"enabled": args.enabled == "true"}))


def cmd_occlusion_set(args):
    out(rpc(args.host, args.port, "ash_renderer/occlusion_set_enabled",
            {"enabled": args.enabled == "true"}))


def cmd_hiz_census(args):
    params = {}
    if args.level is not None:
        params["level"] = args.level
    if args.slot is not None:
        params["slot"] = args.slot
    out(rpc(args.host, args.port, "ash_renderer/hiz_census", params))


def cmd_gi_stats(args):
    out(rpc(args.host, args.port, "ash_renderer/gi_stats"))


def cmd_gi_set(args):
    params = {}
    for key, value in (
        ("enabled", None if args.enabled is None else args.enabled.lower() == "true"),
        ("view", args.view),
        ("form", args.form),
        ("normal_source", args.normal_source),
        ("seed", None if args.seed is None else args.seed.lower() == "true"),
        ("defrag_waves", args.defrag_waves),
        ("size", args.size),
        ("res", args.res),
        ("cascades", args.cascades),
        ("capacity", args.capacity),
    ):
        if value is not None:
            params[key] = value
    out(rpc(args.host, args.port, "ash_renderer/gi_set", params))


def cmd_gi_dump(args):
    params = {"path": args.path}
    if args.slot is not None:
        params["slot"] = args.slot
    out(rpc(args.host, args.port, "ash_renderer/gi_dump", params))


def cmd_gi_census(args):
    params = {}
    if args.patches is not None:
        params["patches"] = args.patches
    out(rpc(args.host, args.port, "ash_renderer/gi_census", params))


def cmd_occlusion_probe(args):
    params = {}
    if args.entity:
        params["entity"] = args.entity
    if args.slot is not None:
        params["slot"] = args.slot
    out(rpc(args.host, args.port, "ash_renderer/occlusion_probe", params))


def cmd_spawn_lod(args):
    params = {"shape": args.shape}
    if args.color:
        params["color"] = [float(x) for x in args.color]
    if args.translation:
        params["translation"] = [float(x) for x in args.translation]
    if args.scale:
        params["scale"] = [float(x) for x in args.scale]
    if args.name:
        params["name"] = args.name
    if getattr(args, "unique", False):
        params["unique"] = True
    out(rpc(args.host, args.port, "ash_renderer/spawn_lod", params))


def cmd_lod_census(args):
    out(rpc(args.host, args.port, "ash_renderer/lod_census"))


def cmd_lod_set(args):
    out(rpc(args.host, args.port, "ash_renderer/lod_set_enabled",
            {"enabled": args.enabled == "true"}))


def cmd_lod_params(args):
    params = {}
    if args.threshold_px is not None:
        params["threshold_px"] = float(args.threshold_px)
    if args.hysteresis is not None:
        params["hysteresis"] = float(args.hysteresis)
    if not params:
        sys.exit("brp: lod-params 需要 --threshold-px 与/或 --hysteresis 至少一项")
    out(rpc(args.host, args.port, "ash_renderer/lod_set_params", params))


def cmd_residency_stats(args):
    out(rpc(args.host, args.port, "ash_renderer/residency_stats"))


def cmd_residency_set(args):
    params = {}
    if args.enabled is not None:
        params["enabled"] = args.enabled == "true"
    if args.budget is not None:
        params["budget_mesh_bytes"] = int(args.budget)
    if args.radius is not None:
        params["request_radius"] = float(args.radius)
    if args.cooldown is not None:
        params["eject_cooldown_frames"] = int(args.cooldown)
    if args.image_budget is not None:
        params["budget_image_bytes"] = int(args.image_budget)
    if args.fine is not None:
        params["fine_grained"] = args.fine == "true"
    if not params:
        sys.exit("brp: residency-set 需要 --enabled/--budget/--radius/--cooldown/--image-budget/--fine 至少一项")
    out(rpc(args.host, args.port, "ash_renderer/residency_set", params))


def cmd_draw_stats(args):
    out(rpc(args.host, args.port, "ash_renderer/draw_stats"))


def cmd_frame_sync(args):
    params = {}
    if args.enabled is not None:
        params["enabled"] = args.enabled == "true"
    out(rpc(args.host, args.port, "ash_renderer/frame_sync", params or None))


def cmd_render_mode(args):
    out(rpc(args.host, args.port, "ash_renderer/set_render_mode", {"mode": args.mode}))


def cmd_workload(args):
    if args.on and args.off:
        sys.exit("brp: --on 与 --off 互斥")
    params = {}
    if args.on:
        params["enabled"] = True
    elif args.off:
        params["enabled"] = False
    if args.rows is not None:
        params["rows"] = args.rows
    if not params:
        sys.exit("brp: 需要至少一项：--on / --off / --rows")
    out(rpc(args.host, args.port, "ash_renderer/workload", params))


def cmd_perf_stats(args):
    out(rpc(args.host, args.port, "ash_renderer/perf_stats"))


def cmd_perf_samples(args):
    params = {"last": args.last} if args.last else None
    out(rpc(args.host, args.port, "ash_renderer/perf_samples", params))



def cmd_load_mesh(args):
    params = {"path": args.path}
    if args.entity and args.source:
        print("brp: entity 与 source 恰好给一个")
        sys.exit(1)
    if args.entity:
        params["entity"] = args.entity
    elif args.source:
        params["source"] = args.source
    else:
        print("brp: 需要 entity（换到既有实体）或 source（克隆挂新实体）之一")
        sys.exit(1)
    if args.offset:
        params["offset"] = args.offset
    if args.name_suffix:
        params["name_suffix"] = args.name_suffix
    out(rpc(args.host, args.port, "ash_renderer/load_mesh", params))


def cmd_load_image(args):
    out(rpc(args.host, args.port, "ash_renderer/load_image",
            {"path": args.path, "entity": args.entity}))


def cmd_load_world(args):
    params = {"path": args.path}
    if args.mode:
        params["mode"] = args.mode
    out(rpc(args.host, args.port, "ash_renderer/load_world", params))


def cmd_unload_world(args):
    out(rpc(args.host, args.port, "ash_renderer/unload_world"))


def cmd_reload(args):
    out(rpc(args.host, args.port, "ash_renderer/reload_asset", {"path": args.path}))


def cmd_discover(args):
    resp = rpc(args.host, args.port, "rpc.discover")
    if "result" in resp:
        methods = resp["result"].get("methods", [])
        # 方法是 {name, params} 对象表；params 非空时带出形参清单（AI 免查协议）
        names = sorted(m.get("name", "?") for m in methods)
        params_of = {m.get("name", "?"): m.get("params", []) for m in methods}
        print(f"brp: {len(names)} 个可用方法")
        for n in names:
            spec = params_of.get(n) or []
            tail = f"  参数: {', '.join(p.get('name', '?') for p in spec)}" if spec else ""
            print(f"  {n}{tail}")
        if any(n.startswith("ash_renderer/") for n in names):
            print("brp: 自定义方法族 ash_renderer/* 已注册")
    else:
        out(resp)


def cmd_shader_status(args):
    out(rpc(args.host, args.port, "ash_renderer/shader_reload_status"))


def cmd_shader_reload(args):
    params = {"targets": args.target} if args.target else None
    out(rpc(args.host, args.port, "ash_renderer/shader_reload", params))


def cmd_streaming_stats(args):
    out(rpc(args.host, args.port, "ash_renderer/streaming_stats"))


def cmd_streaming_set(args):
    params = {}
    if args.budget_enabled is not None:
        params["budget_enabled"] = args.budget_enabled == "true"
    if args.max_frame_ms is not None:
        params["max_frame_ms"] = args.max_frame_ms
    if args.max_bytes_per_frame is not None:
        params["max_bytes_per_frame"] = args.max_bytes_per_frame
    if args.max_meshes_per_frame is not None:
        params["max_meshes_per_frame"] = args.max_meshes_per_frame
    if args.max_images_per_frame is not None:
        params["max_images_per_frame"] = args.max_images_per_frame
    if args.mip_streaming is not None:
        params["mip_streaming_enabled"] = args.mip_streaming == "true"
    if args.tail_max_dim is not None:
        params["tail_max_dim"] = args.tail_max_dim
    if args.default_mode is not None:
        params["default_mode"] = args.default_mode
    if args.reset:
        params["reset"] = True
    out(rpc(args.host, args.port, "ash_renderer/streaming_set", params))


def cmd_light_gizmo_get(args):
    out(rpc(args.host, args.port, "ash_renderer/light_gizmo_get"))


def cmd_light_gizmo_set(args):
    params = {}
    if args.enabled is not None:
        params["enabled"] = args.enabled == "true"
    if args.directional is not None:
        params["show_directional"] = args.directional == "true"
    if args.point is not None:
        params["show_point"] = args.point == "true"
    if args.spot is not None:
        params["show_spot"] = args.spot == "true"
    if args.emissive is not None:
        params["show_emissive"] = args.emissive == "true"
    if args.range is not None:
        params["show_range"] = args.range == "true"
    if args.badges is not None:
        params["show_badges"] = args.badges == "true"
    if args.occluded_alpha is not None:
        params["occluded_alpha"] = args.occluded_alpha
    if args.emissive_ratio is not None:
        params["emissive_power_threshold_ratio"] = args.emissive_ratio
    if args.emissive_min_power is not None:
        params["emissive_min_power"] = args.emissive_min_power
    if args.reset:
        params["reset"] = True
    out(rpc(args.host, args.port, "ash_renderer/light_gizmo_set", params))


def cmd_pick_at(args):
    params = {"apply": not args.dry_run, "force_cpu": args.force_cpu}
    if args.x is not None or args.y is not None:
        params["x"] = args.x
        params["y"] = args.y
    if args.u is not None or args.v is not None:
        params["u"] = args.u
        params["v"] = args.v
    out(rpc(args.host, args.port, "ash_renderer/pick_at", params))


def cmd_selection_get(args):
    out(rpc(args.host, args.port, "ash_renderer/selection_get"))


def cmd_selection_set(args):
    params = {}
    if args.entity is not None:
        params["entity"] = int(args.entity) if args.entity.isdigit() else args.entity
    if args.light_slot is not None:
        params["light_slot"] = args.light_slot
    if args.clear:
        params["clear"] = True
    if args.focus:
        params["focus"] = True
    if args.max_click_drag_px is not None:
        params["max_click_drag_px"] = args.max_click_drag_px
    if args.auto_switch_entity_tree is not None:
        params["auto_switch_entity_tree"] = args.auto_switch_entity_tree == "true"
    out(rpc(args.host, args.port, "ash_renderer/selection_set", params))


def cmd_outline_get(args):
    out(rpc(args.host, args.port, "ash_renderer/outline_get"))


def cmd_outline_set(args):
    params = {}
    if args.enabled is not None:
        params["enabled"] = args.enabled == "true"
    if args.width_px is not None:
        params["width_px"] = args.width_px
    if args.color is not None:
        params["color_srgb"] = args.color
    if args.occluded_alpha is not None:
        params["occluded_alpha"] = args.occluded_alpha
    if args.reset:
        params["reset"] = True
    out(rpc(args.host, args.port, "ash_renderer/outline_set", params))


def cmd_raw(args):
    params = json.loads(args.params_json) if args.params_json else None
    out(rpc(args.host, args.port, args.method, params))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--host", default=DEFAULT_HOST, help=f"BRP 服务端地址（默认 {DEFAULT_HOST}）")
    parser.add_argument("--port", type=int, default=DEFAULT_PORT, help=f"BRP 服务端端口（默认 {DEFAULT_PORT}）")
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("tree", help="场景层级树（ash_renderer/scene_tree）").set_defaults(func=cmd_tree)

    p = sub.add_parser("inspect", help="实体详情（world.inspect）")
    p.add_argument("--entity", required=True, help="实体号，如 4v1")
    p.set_defaults(func=cmd_inspect)

    p = sub.add_parser("query", help="实体查询（world.query）")
    p.add_argument("--data", nargs="*", default=[], help="要取值的组件（短名或全路径）")
    p.add_argument("--option", nargs="*", default=[], help="可选取值的组件；all = 全部可读组件")
    p.add_argument("--with", dest="with_", nargs="*", default=[], help="必须携带的组件")
    p.add_argument("--without", nargs="*", default=[], help="必须缺少的组件")
    p.set_defaults(func=cmd_query)

    p = sub.add_parser("set-transform", help="改实体 Transform（ash_renderer/set_transform）")
    p.add_argument("entity", help="目标实体号，如 4v1")
    p.add_argument("--translation", nargs=3, type=float, metavar=("X", "Y", "Z"))
    p.add_argument("--rotation-deg", nargs=3, type=float, metavar=("YAW", "PITCH", "ROLL"))
    p.add_argument("--scale", nargs=3, type=float, metavar=("X", "Y", "Z"))
    p.set_defaults(func=cmd_set_transform)

    p = sub.add_parser("camera", help="相机给值（ash_renderer/set_camera）")
    p.add_argument("--yaw-deg", type=float, help="方位角（度，绝对值）")
    p.add_argument("--pitch-deg", type=float, help="仰角（度，绝对值，±89 限位）")
    p.add_argument("--radius", type=float, help="距离（绝对值，0.5~10 限位）")
    p.add_argument("--target", nargs=3, type=float, metavar=("X", "Y", "Z"), help="环绕中心")
    p.add_argument("--zoom", type=float, help="缩放系数（radius *= zoom，0.9 = 推近 10%%）")
    p.set_defaults(func=cmd_camera)

    p = sub.add_parser("mouse-move", help="虚拟鼠标移动（ash_renderer/mouse_move）")
    p.add_argument("--x", type=float, required=True, help="points 域逻辑像素，左上原点")
    p.add_argument("--y", type=float, required=True, help="points 域逻辑像素，左上原点")
    p.set_defaults(func=cmd_mouse_move)

    p = sub.add_parser("mouse-button", help="虚拟鼠标按下/抬起（ash_renderer/mouse_button）")
    p.add_argument("--button", choices=["left", "right", "middle", "back", "forward"])
    p.add_argument("--action", choices=["press", "release"], required=True)
    p.add_argument("--all", action="store_true", help="释放全部按住键（仅 release；与 --button 互斥）")
    p.set_defaults(func=cmd_mouse_button)

    p = sub.add_parser("mouse-wheel", help="虚拟滚轮（ash_renderer/mouse_wheel）")
    p.add_argument("--lines", type=float, help="滚动格数（正值向上滚 = 相机推近）")
    p.add_argument("--pixels", type=float, help="滚动像素（egui 面板像素域滚动）")
    p.set_defaults(func=cmd_mouse_wheel)

    sub.add_parser("mouse-status", help="鼠标状态读回（ash_renderer/mouse_status）").set_defaults(func=cmd_mouse_status)

    sub.add_parser("virtual-cursor-get", help="虚拟鼠标 2D 光标配置与可视状态查询（ash_renderer/virtual_cursor_get）").set_defaults(func=cmd_virtual_cursor_get)

    p = sub.add_parser("virtual-cursor-set", help="调整虚拟鼠标 2D 光标开关/超时/缩放（ash_renderer/virtual_cursor_set）")
    p.add_argument("--enabled", choices=["true", "false"], help="是否显示虚拟鼠标 2D 光标")
    p.add_argument("--timeout", type=float, help="静止自动隐藏秒数（0..=60，0 = 常驻）")
    p.add_argument("--scale", type=float, help="显示缩放倍数（0.5..=2.5）")
    p.set_defaults(func=cmd_virtual_cursor_set)

    p = sub.add_parser("spawn", help="克隆 primitive（ash_renderer/spawn_primitive，共享资产柄）")
    p.add_argument("--source", required=True, help="源 primitive 实体号（树内 [mesh][mat] 行）")
    p.add_argument("--offset", nargs=3, type=float, metavar=("X", "Y", "Z"), help="相对源实体的平移偏移")
    p.add_argument("--name-suffix", help="Name 后缀（默认 （副本））")
    p.set_defaults(func=cmd_spawn)

    p = sub.add_parser("spawn-shape", help="造测试体：五形状+颜色+PBR 参数→材质（ash_renderer/spawn_shape，6.1.1/8.2；mesh 按形状/材质按参数缓存，同参共享零新上传）")
    p.add_argument("shape", choices=["sphere", "cylinder", "capsule", "cone", "cuboid"], help="形状（cuboid 非均匀缩放 = 墙体遮挡样本）")
    p.add_argument("--color", nargs=3, type=float, metavar=("R", "G", "B"), help="sRGB 颜色 [0,1]（默认 0.8 0.8 0.8）")
    p.add_argument("--metallic", type=float, help="金属度 [0,1]（8.2 PBR，默认 0）")
    p.add_argument("--roughness", type=float, help="感知粗糙度 [0,1]（8.2 PBR，默认 0.5）")
    p.add_argument("--translation", nargs=3, type=float, metavar=("X", "Y", "Z"), help="世界坐标位置（默认原点）")
    p.add_argument("--rotation", nargs=3, type=float, metavar=("YAW", "PITCH", "ROLL"), help="欧拉角 YXZ 度数（默认 0）")
    p.add_argument("--scale", nargs=3, type=float, metavar=("X", "Y", "Z"), help="非均匀缩放（默认 1 1 1）")
    p.add_argument("--name", help="树内 Name（默认 测试体-<shape>）")
    p.set_defaults(func=cmd_spawn_shape)
    p.add_argument("--unique", action="store_true", help="绕过缓存直造新资产（6.3 流送压测：每实体独立 mesh 身份）")

    p = sub.add_parser("spawn-lod", help="造 LOD 阶梯测试体（ash_renderer/spawn_lod，6.2：sphere ico 细分 4/3/2/1 四档，档位资产随首盘点一并上传）")
    p.add_argument("shape", choices=["sphere"], help="形状（6.2 阶梯面仅 sphere）")
    p.add_argument("--color", nargs=3, type=float, metavar=("R", "G", "B"), help="sRGB 颜色 [0,1]（默认 0.8 0.8 0.8）")
    p.add_argument("--translation", nargs=3, type=float, metavar=("X", "Y", "Z"), help="世界坐标位置（默认原点）")
    p.add_argument("--scale", nargs=3, type=float, metavar=("X", "Y", "Z"), help="缩放（默认 1 1 1）")
    p.add_argument("--name", help="树内 Name")
    p.set_defaults(func=cmd_spawn_lod)
    p.add_argument("--unique", action="store_true", help="绕过缓存直造新资产（6.3 流送压测）")

    sub.add_parser("lod-census", help="LOD 档位对照（ash_renderer/lod_census，只读：GPU 两帧前档位 vs CPU 参照逐实例 + 档位分布）").set_defaults(func=cmd_lod_census)

    p = sub.add_parser("lod-set", help="LOD 开关（ash_renderer/lod_set_enabled：false = host 填最细档，命令回 5.3 基准）")
    p.add_argument("enabled", choices=["true", "false"])
    p.set_defaults(func=cmd_lod_set)

    p = sub.add_parser("lod-params", help="LOD 判据参数（ash_renderer/lod_set_params：阈值/迟滞随 96B push 每帧进 compute）")
    p.add_argument("--threshold-px", type=float, help="档位阈值（像素，>0）")
    p.add_argument("--hysteresis", type=float, help="迟滞系数 [0,1)")
    p.set_defaults(func=cmd_lod_params)

    sub.add_parser("residency-stats", help="驻留读数（ash_renderer/residency_stats，6.3：预算/实占/请求/淘汰累计+逐资产清单）").set_defaults(func=cmd_residency_stats)

    p = sub.add_parser("residency-set", help="驻留管理器设置（ash_renderer/residency_set，6.3：开关/预算/请求半径/冷却窗；enabled false 或 budget 0 = 全常驻 A-B 基线）")
    p.add_argument("--enabled", choices=["true", "false"])
    p.add_argument("--budget", type=int, help="mesh 驻留预算字节（0=不设限）")
    p.add_argument("--radius", type=float, help="请求半径（世界单位，>0）")
    p.add_argument("--cooldown", type=int, help="淘汰冷却帧数")
    p.add_argument("--image-budget", type=int, help="贴图驻留预算字节（0=不设限，6.4）")
    p.add_argument("--fine", choices=["true", "false"], help="细粒度开关（6.4：true=LOD 档逐档驻留/淘汰）")
    p.set_defaults(func=cmd_residency_set)

    p = sub.add_parser("generate", help="程序化铺实例（ash_renderer/generate_scene，5.4 常驻大场景生成器：批量克隆共享资产，种子固定可复现）")
    p.add_argument("--count", type=int, required=True, help="实例总数")
    p.add_argument("--columns", type=int, required=True, help="横向列数（行数=count 向上取整除列数；方阵给 ceil(sqrt(count))）")
    p.add_argument("--spacing", type=float, required=True, help="实例网格间距（世界单位）")
    p.add_argument("--seed", type=int, required=True, help="随机种子（抖动散列基，同参数重跑同位）")
    p.add_argument("--jitter", type=float, help="位置抖动幅度（世界单位，缺省 0=整齐网格）")
    p.add_argument("--source", help="源 primitive 实体号（缺省=场景第一个 primitive）")
    p.set_defaults(func=cmd_generate)

    p = sub.add_parser("generate-chunks", help="chunk 化批量生成（ash_renderer/generate_chunks，5.4.2：每轴 chunk_grid 块，每块一根实体+子树实例）")
    p.add_argument("--chunk-grid", type=int, required=True, help="每轴块数（总块数=chunk_grid^2）")
    p.add_argument("--instances-per-chunk", type=int, required=True, help="每块实例数（块内列数=ceil(sqrt(该值))）")
    p.add_argument("--spacing", type=float, required=True, help="实例网格间距（世界单位，块边长=块内列数×spacing）")
    p.add_argument("--seed", type=int, required=True, help="随机种子（同参数重跑同位）")
    p.add_argument("--jitter", type=float, help="位置抖动幅度（世界单位，缺省 0=整齐网格）")
    p.add_argument("--source", help="源 primitive 实体号（缺省=场景第一个 primitive）")
    p.set_defaults(func=cmd_generate_chunks)

    sub.add_parser("chunk-census", help="chunk 盘点（ash_renderer/chunk_census，只读：在场块 id/原点/边长/成员数）").set_defaults(func=cmd_chunk_census)
    p = sub.add_parser("ring-census", help="环内容对账（ash_renderer/ring_census，8.2.6 定责仪器：模型环/材质环双帧槽逐槽字节 vs 宿主期望 + 在场环；--slot 限单槽）")
    p.add_argument("--slot", type=int, help="限定实例槽（缺省盘点全部已驻留行）")
    p.set_defaults(func=cmd_ring_census)

    p = sub.add_parser("chunk-despawn", help="整块删除（ash_renderer/chunk_despawn，按 id 找根递归 despawn；removed_rows 次帧对账）")
    p.add_argument("--id", type=int, required=True, help="目标 chunk id（chunk-census 可查）")
    p.set_defaults(func=cmd_chunk_despawn)

    p = sub.add_parser("despawn", help="删实体及其子树（官方 world.despawn_entity，递归）")
    p.add_argument("entity", help="目标实体号（树节点或 primitive）")
    p.set_defaults(func=cmd_despawn)

    p = sub.add_parser("replace", help="换柄：从源实体拷 mesh/material 柄（ash_renderer/replace_handles）")
    p.add_argument("entity", help="目标实体号")
    p.add_argument("--mesh-from", help="mesh 柄的来源实体号")
    p.add_argument("--material-from", help="material 柄的来源实体号")
    p.set_defaults(func=cmd_replace)

    p = sub.add_parser("remove", help="摘组件（官方 world.remove_components，按组件名）")
    p.add_argument("entity", help="目标实体号")
    p.add_argument("--components", nargs="+", required=True, help="要摘的组件（短名或全路径，如 Mesh3d）")
    p.set_defaults(func=cmd_remove)

    p = sub.add_parser("mutate", help="改资产内容：同 AssetId 原位变更，触发 Modified（ash_renderer/mutate_asset）")
    p.add_argument("entity", help="定位实体（取它身上的 Mesh3d/MeshMaterial3d 柄）")
    p.add_argument("--base-color", nargs=4, metavar=("R", "G", "B", "A"), help="材质 base_color（线性域 RGBA）")
    p.add_argument("--metallic", type=float, help="材质 metallic（[0,1]，8.2 PBR 面）")
    p.add_argument("--roughness", type=float, help="材质 perceptual_roughness（[0,1]，8.2 PBR 面）")
    p.add_argument("--slot-base-color-from", help="换材质贴图槽：拷源实体的 base_color_texture 柄")
    p.add_argument("--mesh-vertex-scale", type=float, help="mesh 顶点绕原点均匀缩放系数")
    p.add_argument("--image-tint", nargs=3, metavar=("R", "G", "B"), help="base_color_texture 像素按通道乘的色调")
    p.set_defaults(func=cmd_mutate)

    sub.add_parser("stats", help="增量计量读数（ash_renderer/increment_stats）").set_defaults(func=cmd_stats)
    sub.add_parser("layout-contract", help="布局契约报表（ash_renderer/layout_contract，只读）").set_defaults(func=cmd_layout_contract)

    sub.add_parser("cull-stats", help="剔除读数对照：GPU 标记 vs CPU 参照逐实体 + 不一致清单（ash_renderer/cull_stats；读数陈旧 ≤2 帧，对照前等 ≥3 帧）").set_defaults(func=cmd_cull_stats)

    p = sub.add_parser("smaa-set", help="SMAA 开关（ash_renderer/smaa_set：关 = neighborhood 直通回 8.4 基线）")
    p.add_argument("enabled", choices=["true", "false"])
    p.set_defaults(func=cmd_smaa_set)

    p = sub.add_parser("bloom-set", help="Bloom 开关/强度/tonemap 开关/曲线/亮度增益（ash_renderer/bloom_set）")
    p.add_argument("--enabled", choices=["true", "false"], help="Bloom 开关（默认 true）")
    p.add_argument("--strength", type=float, help="线性叠加系数（默认 0.04）")
    p.add_argument("--tonemap", choices=["true", "false"], help="tonemap 开关（默认 true）")
    p.add_argument("--curve", choices=["narkowicz", "filament"], help="色调映射曲线（8.6 三态 A/B，默认 filament）")
    p.add_argument("--gain", type=float, help="亮度增益位（ap1 *= gain；LEGACY 形态=1.667）")
    p.set_defaults(func=cmd_bloom_set)

    p = sub.add_parser("shadow-set", help="阴影开关（ash_renderer/shadow_set：false = 全链旁路，画面回 8.2 基线）")
    p.add_argument("enabled", choices=["true", "false"])
    p.set_defaults(func=cmd_shadow_set)

    sub.add_parser("shadow-stats", help="阴影对照读数（ash_renderer/shadow_stats：逐 cascade GPU 标记 vs CPU 参照，判定线 3 读数口）").set_defaults(func=cmd_shadow_stats)

    p = sub.add_parser("light-spawn", help="spawn 点光进常驻表（ash_renderer/light_spawn，8.2.2；返回槽号=稳定身份，下帧生效）")
    p.add_argument("--pos", type=float, nargs=3, required=True, metavar=("X", "Y", "Z"), help="世界位置")
    p.add_argument("--color", type=float, nargs=3, required=True, metavar=("R", "G", "B"), help="线性 RGB")
    p.add_argument("--radius", type=float, default=10.0, help="作用半径（米，缺省 10）")
    p.add_argument("--intensity", type=float, default=10.0, help="强度（candela 域，缺省 10）")
    p.add_argument("--shadow", action="store_true", help="置 shadow 标志位（8.3 预留，本段只记账）")
    p.set_defaults(func=cmd_light_spawn)

    p = sub.add_parser("light-update", help="原位改灯参数（ash_renderer/light_update，槽号不变——cluster 列表引用稳定）")
    p.add_argument("slot", type=int, help="目标槽号")
    p.add_argument("--pos", type=float, nargs=3, metavar=("X", "Y", "Z"), help="世界位置（缺省不动）")
    p.add_argument("--color", type=float, nargs=3, metavar=("R", "G", "B"), help="线性 RGB（缺省不动）")
    p.add_argument("--radius", type=float, help="作用半径（缺省不动）")
    p.add_argument("--intensity", type=float, help="强度（缺省不动）")
    p.add_argument("--shadow", choices=["true", "false"], help="shadow 标志位（缺省不动）")
    p.set_defaults(func=cmd_light_update)

    p = sub.add_parser("light-remove", help="回收灯（ash_renderer/light_remove；槽清零入 free list，cluster 列表下帧不再命中）")
    p.add_argument("slot", type=int, help="目标槽号")
    p.set_defaults(func=cmd_light_remove)

    sub.add_parser("light-stats", help="常驻灯表读数（ash_renderer/light_stats：在场槽/记录镜像/脏行账——census 前置核对）").set_defaults(func=cmd_light_stats)

    p = sub.add_parser("cull-set", help="剔除开关（ash_renderer/cull_set_enabled；true=compute dispatch，false=host 全可见填充——数据层 A/B）")
    p.add_argument("--enabled", required=True, choices=["true", "false"], help="开关目标态")
    p.set_defaults(func=cmd_cull_set)

    p = sub.add_parser("occlusion-set", help="Hi-Z 遮挡开关（ash_renderer/occlusion_set_enabled，6.1；true=遮挡测试 dispatch，false=host 填全可见——数据层 A/B）")
    p.add_argument("--enabled", required=True, choices=["true", "false"], help="开关目标态")
    p.set_defaults(func=cmd_occlusion_set)

    p = sub.add_parser("hiz-census", help="Hi-Z 金字塔读回统计（ash_renderer/hiz_census，6.1 判定线 3 读数口：逐级 min/max/mean/背景占比）")
    p.add_argument("--level", type=int, help="只读这一级（缺省全级）")
    p.add_argument("--slot", type=int, help="帧槽（缺省 0）")
    p.set_defaults(func=cmd_hiz_census)

    p = sub.add_parser("occlusion-probe", help="遮挡判定 CPU 参照（ash_renderer/occlusion_probe，6.1：投屏/mip层/4tap/occluder 逐实体中间量，只进验证）")
    p.add_argument("--entity", help="只探这一实体（缺省全部可绘行）")
    p.add_argument("--slot", type=int, help="金字塔帧槽（缺省 0）")
    p.set_defaults(func=cmd_occlusion_probe)

    p = sub.add_parser("gi-stats", help="表面缓存读数（ash_renderer/gi_stats，9.5：池水位/分配失败/回收计数/显存/gi_ms）")
    p.set_defaults(func=cmd_gi_stats)

    p = sub.add_parser("gi-set", help="表面缓存开关/视图/规格（ash_renderer/gi_set，9.5：规格四件只能在关态改）")
    p.add_argument("--enabled", choices=["true", "false"])
    p.add_argument("--view", type=int, help="视图号 0 关 / 1 覆盖 / 2 级联 / 3 桶 / 4 rank / 5 心跳 / 6 池水位 / 7 位置偏离 / 8 cell 归属")
    p.add_argument("--form", type=int, help="形态 0 覆盖图 / 1 覆盖图+方片 / 2 只方片")
    p.add_argument("--normal-source", type=int, help="法线来源 0 平面 / 1 着色")
    p.add_argument("--seed", choices=["true", "false"], help="播种开关（false = 只回收，A/B）")
    p.add_argument("--defrag-waves", type=int, help="每帧整理波数（0..=16，每波 512 条）")
    p.add_argument("--size", type=float, help="最粗级立方外沿（米）")
    p.add_argument("--res", type=int, help="每级每轴体素数")
    p.add_argument("--cascades", type=int, help="级联数（1..=8）")
    p.add_argument("--capacity", type=int, help="patch 池容量（2 的幂）")
    p.set_defaults(func=cmd_gi_set)

    p = sub.add_parser("gi-dump", help="patch 调试视图 PPM 取证（ash_renderer/gi_dump；先 gi-set --enabled true --view N）")
    p.add_argument("--path", required=True, help="输出 .ppm 路径")
    p.add_argument("--slot", type=int, help="帧槽（缺省 0）")
    p.set_defaults(func=cmd_gi_dump)

    p = sub.add_parser("gi-census", help="cell↔patch 对账（ash_renderer/gi_census，9.5：双向一致/位置在体素内/法线在桶内）")
    p.add_argument("--patches", type=int, help="抽检前 N 条 ring 槽（缺省 8，上限 64）")
    p.set_defaults(func=cmd_gi_census)

    sub.add_parser("draw-stats", help="indirect 闭环读数：绘制调用数/命令条数/零实例条数/在场走访行（ash_renderer/draw_stats；读数陈旧一帧）").set_defaults(func=cmd_draw_stats)
    p = sub.add_parser("workload", help="变更形态注入开关（5.5 压测：每帧旋转迭代序前 rows 个 primitive；rows 0 = 关）（ash_renderer/workload）")
    p.add_argument("--on", action="store_true", help="开启注入")
    p.add_argument("--off", action="store_true", help="关闭注入")
    p.add_argument("--rows", type=int, help="每帧改写行数（缺省不动现值）")
    p.set_defaults(func=cmd_workload)

    sub.add_parser("perf-stats", help="帧时间分位数/CPU 分段均值/显存读数（ash_renderer/perf_stats；环形窗口 2048 帧现算）").set_defaults(func=cmd_perf_stats)

    p = sub.add_parser("perf-samples", help="原始帧样本导出（离线汇总用；ash_renderer/perf_samples）")
    p.add_argument("--last", type=int, help="取最近 N 条（缺省 256，上限 2048）")
    p.set_defaults(func=cmd_perf_samples)

    p = sub.add_parser("frame-sync", help="帧率同步开关读写（ash_renderer/frame_sync，7.6：缺省只读返回 {enabled, refresh_millihertz}；--enabled 写开关。语义=帧循环节奏对齐显示器刷新率，非 present mode 切换）")
    p.add_argument("--enabled", choices=["true", "false"], help="开关目标态（缺省只读）")
    p.set_defaults(func=cmd_frame_sync)

    p = sub.add_parser("render-mode", help="着色模式切换（ash_renderer/set_render_mode，8.2.3 增补 8.2.5 扩列：filament(lambert 兼容别名)/unlit/normal/position + G-buffer 调试仪器 metallic/roughness/ao/reflectance/depth——matparam 单通道灰度直出与深度线性化，mutate 写后读验收口）")
    p.add_argument("mode", choices=["filament", "lambert", "unlit", "normal", "position", "metallic", "roughness", "ao", "reflectance", "depth"], help="目标模式")
    p.set_defaults(func=cmd_render_mode)

    p = sub.add_parser("load-mesh", help="异步加载新 mesh：entity=换到既有实体 / source=克隆挂新实体（ash_renderer/load_mesh）")
    p.add_argument("--path", required=True, help='资产路径（如 "models/FlightHelmet/FlightHelmet.gltf#Mesh0/Primitive1"）')
    p.add_argument("--entity", help="既有实体号：换绑其 Mesh3d 柄为加载中柄")
    p.add_argument("--source", help="源 primitive 实体号：克隆结构后换柄（新对象待到货出现）")
    p.add_argument("--offset", nargs=3, type=float, metavar=("X", "Y", "Z"), help="spawn 模式相对源实体的平移偏移")
    p.add_argument("--name-suffix", help="spawn 模式 Name 后缀（默认 （异步））")
    p.set_defaults(func=cmd_load_mesh)

    p = sub.add_parser("load-image", help="异步加载新贴图换目标材质 base_color 槽（ash_renderer/load_image，共享材质全引用者同变）")
    p.add_argument("--path", required=True, help="贴图文件路径（相对资产根）")
    p.add_argument("--entity", required=True, help="定位实体（取其材质槽写入）")
    p.set_defaults(func=cmd_load_image)

    p = sub.add_parser("load-world", help="整场景动态进场（支持流式分批与原整包双轨；.gltf/.glb 均可）")
    p.add_argument("--path", required=True, help='场景资产路径（相对资产根，如 "scenes/indoor/zero_day/zero_day_measure_one.glb"）')
    p.add_argument("--mode", choices=["stream", "legacy"], help="加载模式覆写（stream=流式分批 / legacy=原整包）")
    p.set_defaults(func=cmd_load_world)

    sub.add_parser("unload-world", help="卸载当前全部受管场景根实体并复位流式与渲染缓存（ash_renderer/unload_world）").set_defaults(func=cmd_unload_world)

    p = sub.add_parser("reload", help="手动触发资产重载（ash_renderer/reload_asset，4.4 热重载链的确定性驱动；文件监听是自动通道）")
    p.add_argument("--path", required=True, help="资产路径（相对资产根，含 glTF 子资产标签）")
    p.set_defaults(func=cmd_reload)

    sub.add_parser("shader-status", help="着色器热重载状态查询（ash_renderer/shader_reload_status：监听模式/目录/已覆盖着色器/最近一次结果与错误摘要）").set_defaults(func=cmd_shader_status)

    p = sub.add_parser("shader-reload", help="手动触发着色器热重载（ash_renderer/shader_reload；省略 --target 为全量重载，可指定入口 stem 或 common 片段名）")
    p.add_argument("--target", action="append", help="目标着色器入口 stem 或公共片段名（可重复传入多个）")
    p.set_defaults(func=cmd_shader_reload)

    sub.add_parser("streaming-stats", help="流式进场与 Mipmap 流送实时读数（ash_renderer/streaming_stats）").set_defaults(func=cmd_streaming_stats)

    p = sub.add_parser("streaming-set", help="运行期热调流式上传预算与 Mipmap 流送参数（ash_renderer/streaming_set）")
    p.add_argument("--budget-enabled", choices=["true", "false"], help="开关每帧上传预算")
    p.add_argument("--max-frame-ms", type=float, help="每帧上传准备 CPU 毫秒预算")
    p.add_argument("--max-bytes-per-frame", type=int, help="每帧上传 staging 字节上限")
    p.add_argument("--max-meshes-per-frame", type=int, help="每帧网格上限")
    p.add_argument("--max-images-per-frame", type=int, help="每帧贴图上限")
    p.add_argument("--mip-streaming", choices=["true", "false"], help="开关渐进式 Mipmap 流送")
    p.add_argument("--tail-max-dim", type=int, help="低清尾部保底最大边长（32..512）")
    p.add_argument("--default-mode", choices=["stream", "legacy"], help="默认场景加载器模式")
    p.add_argument("--reset", action="store_true", help="重置为默认预算与流送配置")
    p.set_defaults(func=cmd_streaming_set)

    sub.add_parser("light-gizmo-get", help="光源 3D Gizmo 配置与每帧统计（ash_renderer/light_gizmo_get）").set_defaults(func=cmd_light_gizmo_get)

    p = sub.add_parser("light-gizmo-set", help="开关与调节光源 3D Gizmo（ash_renderer/light_gizmo_set）")
    p.add_argument("--enabled", choices=["true", "false"], help="总开关")
    p.add_argument("--directional", choices=["true", "false"], help="显示方向光")
    p.add_argument("--point", choices=["true", "false"], help="显示点光源")
    p.add_argument("--spot", choices=["true", "false"], help="显示聚光灯")
    p.add_argument("--emissive", choices=["true", "false"], help="显示自发光面光源")
    p.add_argument("--range", choices=["true", "false"], help="显示衰减球环与光锥")
    p.add_argument("--badges", choices=["true", "false"], help="显示 2D 屏幕徽标")
    p.add_argument("--occluded-alpha", type=float, help="被挡线条透视强度（0..1）")
    p.add_argument("--emissive-ratio", type=float, help="自发光相对功率过滤比例（0..1）")
    p.add_argument("--emissive-min-power", type=float, help="自发光绝对功率下限")
    p.add_argument("--reset", action="store_true", help="恢复默认设置")
    p.set_defaults(func=cmd_light_gizmo_set)

    p = sub.add_parser("pick-at", help="按屏幕坐标精确拾取场景物体/光源（ash_renderer/pick_at）")
    p.add_argument("--x", type=float, help="逻辑像素 X（左上原点）")
    p.add_argument("--y", type=float, help="逻辑像素 Y（左上原点）")
    p.add_argument("--u", type=float, help="归一化视口 U（0..1）")
    p.add_argument("--v", type=float, help="归一化视口 V（0..1）")
    p.add_argument("--dry-run", action="store_true", help="只测不改当前选中")
    p.add_argument("--force-cpu", action="store_true", help="强制走 CPU 两阶段兜底路径")
    p.set_defaults(func=cmd_pick_at)

    sub.add_parser("selection-get", help="查询当前选中实体/光源与点选设置（ash_renderer/selection_get）").set_defaults(func=cmd_selection_get)

    p = sub.add_parser("selection-set", help="设置/清空当前选中对象或点选联动开关（ash_renderer/selection_set）")
    p.add_argument("--entity", help="目标实体位表示（Entity::to_bits）")
    p.add_argument("--light-slot", type=int, help="目标常驻局部灯槽号")
    p.add_argument("--clear", action="store_true", help="清空当前选中")
    p.add_argument("--focus", action="store_true", help="聚焦主相机到当前选中目标（与快捷键 F 同源）")
    p.add_argument("--max-click-drag-px", type=float, help="左键点击允许最大位移（逻辑像素）")
    p.add_argument("--auto-switch-entity-tree", choices=["true", "false"], help="点选时是否自动切到实体树页")
    p.set_defaults(func=cmd_selection_set)

    sub.add_parser("outline-get", help="查询选中物体描边配置与每帧统计（ash_renderer/outline_get）").set_defaults(func=cmd_outline_get)

    p = sub.add_parser("outline-set", help="开关与调节选中物体描边（ash_renderer/outline_set）")
    p.add_argument("--enabled", choices=["true", "false"], help="描边总开关")
    p.add_argument("--width-px", type=float, help="描边线宽（1..6 px）")
    p.add_argument("--color", type=float, nargs=3, metavar=("R", "G", "B"), help="描边 sRGB 颜色 [0,1]")
    p.add_argument("--occluded-alpha", type=float, help="被遮挡部分透明度 [0,1]")
    p.add_argument("--reset", action="store_true", help="恢复默认设置")
    p.set_defaults(func=cmd_outline_set)

    sub.add_parser("discover", help="列出全部可用 BRP 方法").set_defaults(func=cmd_discover)

    p = sub.add_parser("raw", help="透传任意 JSON-RPC（协议兜底）")
    p.add_argument("--method", required=True)
    p.add_argument("--params-json", help='params 的 JSON，如 \'{"entity": "4v1"}\'')
    p.set_defaults(func=cmd_raw)

    args = parser.parse_args()
    try:
        args.func(args)
    except (urllib.error.URLError, OSError) as e:
        print(f"brp: 连不上 BRP 服务端 http://{args.host}:{args.port}（宿主起了吗？cargo run -p ash_renderer）：{e}")
        sys.exit(2)


if __name__ == "__main__":
    main()
