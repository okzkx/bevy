//! BRP 远程直控通道：宿主 World 经 HTTP JSON-RPC 暴露在 127.0.0.1（开发实例用
//! bevy_remote 默认端口 15702，拷出 target 的正式版用 [`PUBLISHED_PORT`]，环境
//! 变量 `ASH_BRP_PORT` 可改，见 [`brp_port`]），AI/脚本不开 UI 即可查询与改场景。
//! 读侧优先用官方 inspection 方法族（`world.query`/`world.inspect` 等，随
//! [`RemotePlugin`] 默认注册，`rpc.discover` 可列全量）；本模块注册自定义方法，
//! 写侧复用 `ash_scene` 机制层与渲染控制面封装。
//!
//! | 子模块 | 职责 |
//! |---|---|
//! | [`edit::scene`] | 场景直控：层级树读、Transform/相机/太阳方向写 |
//! | [`edit::scene_tree_query`] | 层级树增量缓存、按父懒展开、搜索筛选与祖先链查询 |
//! | [`edit::entity_details`] | 实体与局部灯槽属性快照查询（`entity_details`） |
//! | [`edit::texture_thumbnail`] | 按需 64×64 PNG 贴图缩略图生成（`texture_thumbnail`） |
//! | [`edit::selection`] | 场景精确点选与选中态读写（`pick_at`/`selection_get`/`selection_set`） |
//! | [`edit::mouse`] | 虚拟鼠标输入注入与 2D 虚拟光标设置 |
//! | [`edit::objects`] | 对象生命周期：spawn 克隆/换柄 + increment_stats 账本读数 |
//! | [`edit::shapes`] | 测试实体：spawn_shape 五形状 + 颜色/PBR 参数、spawn_lod 阶梯体 |
//! | [`edit::generate`] | 大场景生成：generate_scene 批量铺实例、chunk 生成/盘点/整块删除 |
//! | [`edit::assets`] | 资产内容变更与运行期动态加载/卸载：mutate/load_mesh/load_image/load_world/unload_world/reload |
//! | [`features::cull`] | 视锥/遮挡剔除：cull_stats 对照、开关、诊断租约、Hi-Z 读回与遮挡判定参照 |
//! | [`features::lod`] | LOD：lod_census 档位对照、开关与判据参数 |
//! | [`features::cluster`] | cluster 光照与透明层：灯表增删改读、cluster/透明排序对照 |
//! | [`features::light_gizmo`] | 光源 3D Gizmo、选中物体描边与视口坐标盘读写 |
//! | [`features::shadow`] | 阴影：开关 + 紧凑模式 + 逐 cascade 标记对照 |
//! | [`features::render_settings`] | 画面设置：Bloom/tonemap、SMAA、曝光与着色调试模式 |
//! | [`features::render_settings_snapshot`] | 全量渲染设置无副作用只读快照（`render_settings_get`） |
//! | [`features::grading`] | 校色与白平衡：基础调色、TOD 关键帧、AutoWB 与预设清单 |
//! | [`features::color_scope`] | 颜色校验：三域直方图开关/单帧采样（`color_scope_set`）与 bins 快照读数（`color_scope_get`） |
//! | [`features::sky`] | 程序化天空：参数读写（`sky_set`/`sky_stats`）与常量天空自检开关（`sky_uniform`） |
//! | [`features::ibl`] | 环境光照：开关/强度/漫反射编码（`ibl_set`）、SH-L2/自检/GlobalProbe 读数（`ibl_stats`）与 cubemap/DFG/桶全量读回（`ibl_census`） |
//! | [`features::ray_tracing`] | 求交器：开关/调试图子视图（`ray_tracing_set`）、能力分位与 BLAS/TLAS/射线计数（`ray_tracing_stats`）、调试图 PPM 取证（`ray_tracing_dump`）、实例数组/地址表字节对照（`ray_tracing_census`） |
//! | [`features::gi`] | 表面缓存：开关/视图/规格/估计参数（`gi_set`）、池水位与计数与 `gi_ms`（`gi_stats`）、视图 PPM 取证（`gi_dump`）、cell↔patch 对账（`gi_census`）、单 patch 辐照度对账（`gi_estimate_probe`） |
//! | [`features::ssao`] | 屏幕空间环境光遮蔽：开关与参数（`ssao_set`），帧计时与 AO 均值/暗部占比（`ssao_stats`），AO 图原样导出（`ssao_dump`，取证用） |
//! | [`features::ssr`] | 屏幕空间反射：开关与步进参数（`ssr_set`），帧计时与反射图命中率/权重均值（`ssr_stats`） |
//! | [`features::draw_stats`] | indirect 闭环读数与组装对照开关 |
//! | [`features::residency`] | 驻留管理器读数与设置 |
//! | [`features::streaming`] | 流式进场与 Mipmap 流送状态读数与预算设置 |
//! | [`features::gap`] | GPU 缺口请求读数与模式 |
//! | [`census::editor_snapshot`] | 外置编辑器按需聚合快照与轻量版本心跳（`editor_snapshot`） |
//! | [`census::pipeline_trace`] | 渲染管线阶段状态与特性通道轨迹查询（`pipeline_trace`） |
//! | [`census::ring_census`](mod@census::ring_census) | 环与常驻表 GPU 内容 vs 宿主期望字节对账 |
//! | [`census::frame_dump`] | LDR 帧取证读回（`frame_dump`：写 PPM） |
//! | [`census::perf`] | 性能读数、原始样本导出与 workload 变更形态开关 |
//! | [`census::monitor`] | 持续监控读数、时间序列历史查询与帧率同步开关 |
//! | [`census::layout_contract`](mod@census::layout_contract) | 描述符集布局与管线配方清单 |
//! | [`census::shader_reload`](mod@census::shader_reload) | 着色器热重载状态查询与手动触发 |
//!
//! 分组目录：`edit`（场景编辑写通道，操作本体在 scene 机制层）/ `features`
//! （渲染功能读数与开关）/ `census`（全帧对账与监控）/ `common`（公共标准件）。
//!
//! 公共件收在 [`common`]：`params`（参数解析、端口错误映射与协议错误）、
//! `cpu_reference`（CPU 参照用相机矩阵）。GPU 读回与类型化解码全部收归 `render` 各控制面。
//!
//! 机制与边界（详见 `.agents/docs/笔记/宿主与场景/bevy_remote BRP协议.md`）：
//! handler 本身是 Bevy system，跑在 `RemoteLast`（Last 之后）按帧节拍执行——写值
//! 下一帧生效，参数即请求 `params` 的 JSON、返回值即响应。协议层错误一律回
//! `BrpError`，不 panic。安全边界：只绑 loopback、无鉴权，仅限本机调试。

mod census;
mod common;
mod edit;
mod features;

use bevy::prelude::*;
use bevy_remote::{
    http::{RemoteHttpPlugin, DEFAULT_PORT},
    RemotePlugin,
};

use self::{
    census::{
        editor_snapshot::editor_snapshot,
        frame_dump::frame_dump,
        layout_contract::layout_contract,
        monitor::{frame_sync_cmd, monitor_history, monitor_stats},
        perf::{perf_samples, perf_stats, workload},
        pipeline_trace::pipeline_trace,
        ring_census::ring_census,
        shader_reload::{shader_reload, shader_reload_status},
    },
    edit::{
        assets::{
            load_image_cmd, load_mesh_cmd, load_world_cmd, mutate_asset_cmd, reload_asset_cmd,
            unload_world_cmd,
        },
        entity_details::entity_details,
        generate::{chunk_census, chunk_despawn, generate_chunks_cmd, generate_scene},
        mouse::{
            mouse_button, mouse_move, mouse_status, mouse_wheel, virtual_cursor_get,
            virtual_cursor_set,
        },
        objects::{increment_stats, replace_handles, spawn_primitive},
        scene::{
            camera_get, camera_motion_set, scene_tree, set_camera, set_transform, sun_get, sun_set,
        },
        selection::{pick_at, selection_get, selection_set},
        shapes::{spawn_lod, spawn_shape},
        texture_thumbnail::texture_thumbnail,
    },
    features::{
        cluster::{
            cluster_census, light_remove, light_spawn, light_stats, light_update,
            transparent_sort_check,
        },
        color_scope::{color_scope_get, color_scope_set},
        cull::{
            cull_set_enabled, cull_stats, diag_gate_set, hiz_census, occlusion_probe,
            occlusion_set_enabled,
        },
        draw_stats::{draw_stats, drawlist_verify_set},
        gap::{gap_census, gap_set, gap_stats},
        gi::{gi_census, gi_dump, gi_estimate_probe, gi_set, gi_stats, scgi_low_probe, scgi_stats},
        grading::{
            auto_wb_get, auto_wb_set, color_grading_get, color_grading_set, grading_presets_list,
            tod_grade_get, tod_grade_set,
        },
        ibl::{ibl_census, ibl_set, ibl_stats},
        light_gizmo::{
            axis_gizmo_get, axis_gizmo_set, light_gizmo_get, light_gizmo_set, outline_get,
            outline_set,
        },
        lod::{lod_census, lod_set_enabled, lod_set_params},
        ray_tracing::{ray_tracing_census, ray_tracing_dump, ray_tracing_set, ray_tracing_stats},
        render_settings::{bloom_set, exposure_get, exposure_set, set_render_mode, smaa_set},
        render_settings_snapshot::render_settings_get,
        residency::{residency_set, residency_stats},
        shadow::{shadow_compact_set, shadow_set, shadow_stats},
        sky::{sky_set, sky_stats, sky_uniform},
        ssao::{ssao_dump, ssao_set, ssao_stats},
        ssr::{ssr_set, ssr_stats},
        streaming::{streaming_set, streaming_stats},
    },
};

/// BRP 远程通道插件：装协议 + HTTP 传输 + 全部自定义方法。宿主 main 照插件清单
/// 惯例只 `add_plugins`，方法注册收在本插件内（协议面注册单点）。
pub struct AshRemotePlugin;

/// 场景编辑与输入注入方法族（33 个）。
fn register_edit_methods(plugin: RemotePlugin) -> RemotePlugin {
    plugin
        .with_method_main("ash_renderer/scene_tree", scene_tree)
        .with_method_main("ash_renderer/entity_details", entity_details)
        .with_method_main("ash_renderer/texture_thumbnail", texture_thumbnail)
        .with_method_main("ash_renderer/set_transform", set_transform)
        .with_method_main("ash_renderer/set_camera", set_camera)
        .with_method_main("ash_renderer/camera_get", camera_get)
        .with_method_main("ash_renderer/camera_motion_set", camera_motion_set)
        .with_method_main("ash_renderer/sun_get", sun_get)
        .with_method_main("ash_renderer/sun_set", sun_set)
        .with_method_main("ash_renderer/pick_at", pick_at)
        .with_method_main("ash_renderer/selection_get", selection_get)
        .with_method_main("ash_renderer/selection_set", selection_set)
        .with_method_main("ash_renderer/spawn_primitive", spawn_primitive)
        .with_method_main("ash_renderer/spawn_shape", spawn_shape)
        .with_method_main("ash_renderer/spawn_lod", spawn_lod)
        .with_method_main("ash_renderer/generate_scene", generate_scene)
        .with_method_main("ash_renderer/generate_chunks", generate_chunks_cmd)
        .with_method_main("ash_renderer/chunk_census", chunk_census)
        .with_method_main("ash_renderer/chunk_despawn", chunk_despawn)
        .with_method_main("ash_renderer/replace_handles", replace_handles)
        .with_method_main("ash_renderer/mutate_asset", mutate_asset_cmd)
        .with_method_main("ash_renderer/load_mesh", load_mesh_cmd)
        .with_method_main("ash_renderer/load_image", load_image_cmd)
        .with_method_main("ash_renderer/load_world", load_world_cmd)
        .with_method_main("ash_renderer/unload_world", unload_world_cmd)
        .with_method_main("ash_renderer/reload_asset", reload_asset_cmd)
        .with_method_main("ash_renderer/increment_stats", increment_stats)
        .with_method_main("ash_renderer/mouse_move", mouse_move)
        .with_method_main("ash_renderer/mouse_button", mouse_button)
        .with_method_main("ash_renderer/mouse_wheel", mouse_wheel)
        .with_method_main("ash_renderer/mouse_status", mouse_status)
        .with_method_main("ash_renderer/virtual_cursor_get", virtual_cursor_get)
        .with_method_main("ash_renderer/virtual_cursor_set", virtual_cursor_set)
}

/// 可见性、驻留、流送、灯光与阴影方法族（33 个）。
fn register_visibility_and_lighting_methods(plugin: RemotePlugin) -> RemotePlugin {
    plugin
        .with_method_main("ash_renderer/cull_stats", cull_stats)
        .with_method_main("ash_renderer/hiz_census", hiz_census)
        .with_method_main("ash_renderer/occlusion_probe", occlusion_probe)
        .with_method_main("ash_renderer/occlusion_set_enabled", occlusion_set_enabled)
        .with_method_main("ash_renderer/cull_set_enabled", cull_set_enabled)
        .with_method_main("ash_renderer/diag_gate_set", diag_gate_set)
        .with_method_main("ash_renderer/lod_census", lod_census)
        .with_method_main("ash_renderer/lod_set_enabled", lod_set_enabled)
        .with_method_main("ash_renderer/lod_set_params", lod_set_params)
        .with_method_main("ash_renderer/draw_stats", draw_stats)
        .with_method_main("ash_renderer/drawlist_verify_set", drawlist_verify_set)
        .with_method_main("ash_renderer/residency_stats", residency_stats)
        .with_method_main("ash_renderer/residency_set", residency_set)
        .with_method_main("ash_renderer/streaming_stats", streaming_stats)
        .with_method_main("ash_renderer/streaming_set", streaming_set)
        .with_method_main("ash_renderer/gap_stats", gap_stats)
        .with_method_main("ash_renderer/gap_census", gap_census)
        .with_method_main("ash_renderer/gap_set", gap_set)
        .with_method_main("ash_renderer/light_spawn", light_spawn)
        .with_method_main("ash_renderer/light_update", light_update)
        .with_method_main("ash_renderer/light_remove", light_remove)
        .with_method_main("ash_renderer/light_stats", light_stats)
        .with_method_main("ash_renderer/light_gizmo_get", light_gizmo_get)
        .with_method_main("ash_renderer/light_gizmo_set", light_gizmo_set)
        .with_method_main("ash_renderer/outline_get", outline_get)
        .with_method_main("ash_renderer/outline_set", outline_set)
        .with_method_main("ash_renderer/axis_gizmo_get", axis_gizmo_get)
        .with_method_main("ash_renderer/axis_gizmo_set", axis_gizmo_set)
        .with_method_main("ash_renderer/cluster_census", cluster_census)
        .with_method_main(
            "ash_renderer/transparent_sort_check",
            transparent_sort_check,
        )
        .with_method_main("ash_renderer/shadow_set", shadow_set)
        .with_method_main("ash_renderer/shadow_compact_set", shadow_compact_set)
        .with_method_main("ash_renderer/shadow_stats", shadow_stats)
}

/// 天空、IBL、求交器、GI、SSAO 与 SSR 方法族（22 个）。
fn register_environment_and_gi_methods(plugin: RemotePlugin) -> RemotePlugin {
    plugin
        .with_method_main("ash_renderer/sky_set", sky_set)
        .with_method_main("ash_renderer/sky_stats", sky_stats)
        .with_method_main("ash_renderer/sky_uniform", sky_uniform)
        .with_method_main("ash_renderer/ibl_set", ibl_set)
        .with_method_main("ash_renderer/ibl_stats", ibl_stats)
        .with_method_main("ash_renderer/ibl_census", ibl_census)
        .with_method_main("ash_renderer/ray_tracing_set", ray_tracing_set)
        .with_method_main("ash_renderer/ray_tracing_stats", ray_tracing_stats)
        .with_method_main("ash_renderer/ray_tracing_dump", ray_tracing_dump)
        .with_method_main("ash_renderer/ray_tracing_census", ray_tracing_census)
        .with_method_main("ash_renderer/gi_set", gi_set)
        .with_method_main("ash_renderer/gi_stats", gi_stats)
        .with_method_main("ash_renderer/gi_dump", gi_dump)
        .with_method_main("ash_renderer/gi_census", gi_census)
        .with_method_main("ash_renderer/scgi_stats", scgi_stats)
        .with_method_main("ash_renderer/scgi_low_probe", scgi_low_probe)
        .with_method_main("ash_renderer/gi_estimate_probe", gi_estimate_probe)
        .with_method_main("ash_renderer/ssao_set", ssao_set)
        .with_method_main("ash_renderer/ssao_stats", ssao_stats)
        .with_method_main("ash_renderer/ssao_dump", ssao_dump)
        .with_method_main("ash_renderer/ssr_set", ssr_set)
        .with_method_main("ash_renderer/ssr_stats", ssr_stats)
}

/// 后处理、校色、示波器与全帧盘点监控方法族（28 个）。
fn register_post_and_census_methods(plugin: RemotePlugin) -> RemotePlugin {
    plugin
        .with_method_main("ash_renderer/set_render_mode", set_render_mode)
        .with_method_main("ash_renderer/render_settings_get", render_settings_get)
        .with_method_main("ash_renderer/bloom_set", bloom_set)
        .with_method_main("ash_renderer/smaa_set", smaa_set)
        .with_method_main("ash_renderer/exposure_set", exposure_set)
        .with_method_main("ash_renderer/exposure_get", exposure_get)
        .with_method_main("ash_renderer/color_grading_get", color_grading_get)
        .with_method_main("ash_renderer/color_grading_set", color_grading_set)
        .with_method_main("ash_renderer/tod_grade_get", tod_grade_get)
        .with_method_main("ash_renderer/tod_grade_set", tod_grade_set)
        .with_method_main("ash_renderer/auto_wb_get", auto_wb_get)
        .with_method_main("ash_renderer/auto_wb_set", auto_wb_set)
        .with_method_main("ash_renderer/grading_presets_list", grading_presets_list)
        .with_method_main("ash_renderer/color_scope_set", color_scope_set)
        .with_method_main("ash_renderer/color_scope_get", color_scope_get)
        .with_method_main("ash_renderer/perf_stats", perf_stats)
        .with_method_main("ash_renderer/perf_samples", perf_samples)
        .with_method_main("ash_renderer/workload", workload)
        .with_method_main("ash_renderer/monitor_stats", monitor_stats)
        .with_method_main("ash_renderer/monitor_history", monitor_history)
        .with_method_main("ash_renderer/frame_sync", frame_sync_cmd)
        .with_method_main("ash_renderer/ring_census", ring_census)
        .with_method_main("ash_renderer/frame_dump", frame_dump)
        .with_method_main("ash_renderer/layout_contract", layout_contract)
        .with_method_main("ash_renderer/pipeline_trace", pipeline_trace)
        .with_method_main("ash_renderer/editor_snapshot", editor_snapshot)
        .with_method_main("ash_renderer/shader_reload_status", shader_reload_status)
        .with_method_main("ash_renderer/shader_reload", shader_reload)
}

fn build_remote_plugin() -> RemotePlugin {
    let plugin = RemotePlugin::default();
    let plugin = register_edit_methods(plugin);
    let plugin = register_visibility_and_lighting_methods(plugin);
    let plugin = register_environment_and_gi_methods(plugin);
    register_post_and_census_methods(plugin)
}

impl Plugin for AshRemotePlugin {
    fn build(&self, app: &mut App) {
        let port = brp_port();
        app.add_plugins((
            build_remote_plugin(),
            RemoteHttpPlugin::default().with_port(port),
        ));
        info!(
            "[startup] BRP（{}）: http://127.0.0.1:{port}",
            if is_dev_instance() {
                "开发实例"
            } else {
                "正式版"
            },
        );
    }
}

/// 正式版（publish 出去的 exe）的 BRP 默认端口，render subapp 用 +1。和开发
/// 实例的默认端口错开，自动测试按默认端口连接时不会打到正在玩的正式版。
pub const PUBLISHED_PORT: u16 = 15710;

/// BRP 主端口（render subapp 跟随 +1，所以 65535 不可用）。环境变量
/// `ASH_BRP_PORT` 优先（值非法 warn 后忽略）；否则开发实例用默认端口，
/// 正式版用 [`PUBLISHED_PORT`]。
fn brp_port() -> u16 {
    if let Ok(v) = std::env::var("ASH_BRP_PORT") {
        match v.parse::<u16>() {
            Ok(p) if p != 0 && p != u16::MAX => return p,
            _ => warn!("ASH_BRP_PORT='{v}' 不是合法端口，忽略"),
        }
    }
    if is_dev_instance() {
        DEFAULT_PORT
    } else {
        PUBLISHED_PORT
    }
}

/// exe 是否从 cargo 的构建产物目录（`target/` 及其子目录）启动。
/// 同一个 exe 拷到 `publish/` 或别处就判为正式版，自动切到 15710 端口避免与开发实例冲突。
/// 判不出来时按正式版处理——开发测试连不上会立刻暴露，比误连正式版安全。
fn is_dev_instance() -> bool {
    let target_dir = option_env!("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target")
        });
    let (Ok(exe), Ok(target_dir)) = (
        std::env::current_exe().and_then(std::fs::canonicalize),
        std::fs::canonicalize(target_dir),
    ) else {
        return false;
    };
    exe.starts_with(target_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_remote::RemoteMethods;

    #[test]
    fn registers_all_116_custom_brp_methods() {
        let mut app = App::new();
        app.add_plugins(build_remote_plugin());
        let methods = app.world().resource::<RemoteMethods>();
        let custom_names: Vec<String> = methods
            .methods()
            .into_iter()
            .filter(|name| name.starts_with("ash_renderer/"))
            .collect();
        assert_eq!(custom_names.len(), 116, "BRP 自定义方法总数必须为 116 项");
        assert!(
            custom_names.iter().any(|n| n == "ash_renderer/unload_world"),
            "必须注册纯底层 ash_renderer/unload_world 接口"
        );
        for forbidden in [
            "ash_renderer/scene_list",
            "ash_renderer/scene_status",
            "ash_renderer/switch_scene",
            "ash_renderer/apply_scene_preset",
        ] {
            assert!(
                !custom_names.iter().any(|n| n == forbidden),
                "场景管理职责归外置 agy-scenes 插件，严禁在渲染器注册 {forbidden}"
            );
        }
    }
}
