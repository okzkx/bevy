//! ash 帧循环系统本体：一次 update = 一帧——处理 resize → 等帧槽空出 → acquire →
//! 组装 DrawList → 帧槽 UBO 与环写入 → compute 段 dispatch 与诊断回读 →
//! overlay 绘制 → 录制并提交 → present。
//!
//! 资源内聚在各模块：本模块只做编排和错误分流（OUT_OF_DATE 是"重试"不是"失败"）。
//! 系统注册与禁渲染补位在 [`crate::driver`]（AshDriverPlugin），初始化与拆除链在
//! [`crate::driver::vulkan_lifecycle`]。参数束在 [`super::frame_input`]，各族准备单元在
//! [`super::prepare`]。
//!
//! 调度：`Last`，与采集同帧闭环——Update 变更 → PostUpdate 传播 + `scene::ledger`
//! 账本对账 → Last 消费账本：DrawList 槽位枚举与环写入（[`crate::driver::drawlist`]）
//! → 录制提交。上传票据在 GPU 侧等待，CPU 不阻塞。
//!
//! 帧槽：`frames.current_index()` 只在系统末尾的 `advance` 处推进，draw_frame 在
//! `wait_for_slot` 后取一次为 `slot`，本帧全部帧槽环/UBO/描述符集按它定位。
//!
//! 错误：错误点一行 `or_warn`/`or_fatal` 后 `?` 冒泡进统一错误通道，本系统只管控制流。
//! swapchain 过时让路走 `?`（Warn 级）本帧作废；最小化让路是正常流程，用 if 早退不进
//! 错误通道。present 真失败保持显式分支：先暂存，`advance` 照常跑保持帧槽账本一致后
//! 再冒泡。
//!
//! 坑：acquire 成功之后的 Vulkan 真失败必须致命退出——同步状态已无法恢复，warn 后
//! 继续会等一个永远无人 signal 的 fence，直接死锁。

use bevy::{ecs::system::NonSendMarker, prelude::*};

use ash_macros::system;

use crate::{
    common::error_syntax::{fatal, ResultTierExt},
    render::{
        gi_gate_config, step_gi_gate, ClusterFrameDraw, GiEnvKey, GiSettingsKey, GiStaticSignals,
        HizFrameDraw, IblBakeDraw, IblBakeInput, IblFrameDraw, PostChainDraw, RenderFeatures,
        RenderMode, SceneResources, SegmentId, TraceState, UiDraw, UploadWait,
    },
    scene::InstanceLedger,
};

use super::frame_input::{FrameInput, PassFrame};
use super::prepare::{
    bloom_draw, color_scope_draw, create_cluster_build_draw, create_frustum_cull_draw,
    create_indirect_draw, create_lod_draw, create_occlusion_draw, create_overlay_draw,
    exposure_draw, prepare_gi, prepare_ray_tracing, prepare_reflection, prepare_ssao,
    shadow_frame_draw, smaa_draws, transparent_draw, EmissiveIncrement,
};
use crate::driver::{
    diagnostics::FrameStopwatch,
    drawlist::{self, DrawabilitySources, ParityDirty},
    resize::rebuild_size_dependent,
    streaming::sample_gaps,
    view::{scene_world_aabb, FrameLight, FrameView},
};

/// ash 帧循环系统（注册与排序在 [`crate::driver`]；流程与错误分流见模块文档）。
#[system]
pub(crate) fn draw_frame(
    mut input: FrameInput,
    _main_thread: NonSendMarker,
) -> Result<(), BevyError> {
    input.gi.tables.invalidate_frame_submission();
    // 已置位致命错误：上一帧可能停在"fence 已 reset 但未提交"之类的半状态，
    // 再进一帧会在 wait_for_slot 上永久阻塞，连 fatal_gate 写的 AppExit 都轮不到
    // runner 观察。退出链由 teardown_vulkan 负责。
    if crate::common::error::fatal_pending() {
        return Ok(());
    }
    let FrameInput {
        gpu,
        timing,
        frame_trace,
        scene,
        frustum_cull,
        indirect,
        occlusion,
        lod,
        shadow,
        post,
        cluster,
        transparent,
        gap_snapshot,
        overlay,
        gate,
        logs,
        occlusion_gate,
        ray_tracing,
        ray_tracing_local,
        gi,
        gi_local,
        ssao_targets,
        ssao,
        ssao_local,
        reflection_targets,
        reflection,
    } = &mut input;

    // —— 帧首：最小化让路 + 挂起重建（尺寸相关资源随新 extent 重建，幂等；pending
    // 全部重建成功才清——失败帧让路或退出，下个帧首原样重试）。
    if gate.yield_minimized(&mut gpu.resized) {
        return Ok(());
    }
    gate.rebuild_if_pending(gpu.swapchain.pending_rebuild(), || {
        rebuild_size_dependent(
            gpu,
            &mut occlusion.hiz,
            post,
            cluster,
            ray_tracing,
            ssao_targets,
            reflection_targets,
        )
    })?;

    // —— 等本槽位上一轮提交完成 + 重置命令缓冲（fence 的重置在提交前一刻）。
    let mut watch = FrameStopwatch::start(&mut timing.perf);
    gpu.frames.wait_for_slot()?;
    let slot = gpu.frames.current_index();
    watch.wait_slot_done(&mut timing.timer, slot)?;

    // —— acquire：OUT_OF_DATE = 这个 swapchain 已不可用（最小化/恢复/独占模式切换等），
    // 必须立即重建，等不得下一帧
    // —— acquire：OUT_OF_DATE/次优在 Swapchain::acquire_index 内消化（置位 + 让路），
    // 重建交给下个帧首（幂等）；次优照常画完本帧。
    let index = gpu
        .swapchain
        .acquire_index(gpu.frames.current().image_available)?;
    watch.acquire_done();
    let extent = gpu.swapchain.extent;
    // 追踪从真正开始画的一帧起算：让路帧（最小化/acquire 过时）保留上一帧的完整读数。
    frame_trace.begin_frame();

    // —— 组装 DrawList（增量）：实例槽缺/mesh 未驻留/材质缺席的行暂缓，就绪后自愈。
    let sources = DrawabilitySources::new(
        &scene.pool,
        &scene.std_materials,
        &scene.lod_groups,
        scene.residency_settings.floor_anchor,
    );
    drawlist::assemble_update(&mut scene.ledger, sources);
    watch.assemble_done();
    scene.verify.verify_assembly(&scene.ledger, sources);
    // 奇偶脏集先于视图取走，此后 assembly 视图对账本共享借用
    // —— 静态门控要在取走**之前**取样：取走本身会把两套集合清空，之后再问
    // "本帧有没有模型环待写"就永远得到"没有"（判定线①会误判成静止）。
    let ledger_quiescent = scene.ledger.is_quiescent();
    let parity_pending = scene.ledger.parity_dirty_pending();
    // 11.8.7 只场景变档：本帧是否"只有模型矩阵在动"（其余五项全空）。判据必须在
    // `take` 之前取：`take` 会清两套奇偶集，之后 LOD 待写就再也看不出来了。
    let model_only = scene.ledger.model_only_change();
    let lod_pending = scene.ledger.parity_dirty_pending_lod();
    let dirty = ParityDirty::take(&mut scene.ledger, slot);
    // 模型脏实体 → 对象表槽（自发光表增量重建的输入；空 = 全量重建）。
    let emissive_changed_slots = scene.ledger.model_dirty_slots(&dirty.model);
    let ledger: &InstanceLedger = &scene.ledger;
    let assembly = ledger.assembly_view();
    let pending_rows = ledger.len() - assembly.slots.len();
    logs.log_assembly_status(pending_rows, ledger.len(), assembly.alpha_override);

    // —— 帧槽 UBO 与环写入：复用安全靠 wait_for_slot 的 fence——写发生在本槽上一轮
    // 使用完成之后（帧槽轮转只是定位）。
    let render_mode = *scene.render_mode;
    let view = FrameView::from_camera(&scene.cameras, logs);
    let light = FrameLight::gather(
        &scene.lights,
        &view,
        scene.ambient.as_deref(),
        render_mode,
        ledger.is_empty(),
        logs,
    );
    // 环境光照烘焙计划：脏帧才重烘（sky_hash 含大气参数/太阳/100 m 量化海拔），
    // ibl_enabled=false 时只可能带"布局初始化"一次。判定只在这里做，录制层照单执行。
    // 天空是环境光的上游：天空关掉时不捕获、环境项回退常量 ambient
    //（与 UBO 里 ibl_enabled 的合成口径一致）。
    let ibl_plan = scene.ibl_env.prepare(&IblBakeInput {
        sky: &scene.sky,
        dir_to_light: light.dir_to_light,
        light_color: light.light_color,
        altitude: view.camera.map_or(0.0, |c| c.pos.y),
        enabled: scene.ibl_settings.enabled && scene.sky.enabled,
    });
    let scene_aabb = scene_world_aabb(ledger, &scene.pool);
    shadow.write_ubo(slot, &view, &light, scene_aabb)?;
    watch.rings_shadow_done();
    post.write_slot_ubos(slot)?;
    cluster.write_slot(slot, &view, extent)?;
    watch.rings_cluster_done();
    transparent.clear_slot_count(slot)?;

    // —— 表面缓存：Volume 跟随 → 写 GI UBO / 清计数 → 组装 ④.5 段束。
    // GI 关/无相机返回 None（整段跳过，帧路径与无 GI 时逐位一致）。视图画在 LDR 目标上，
    // 句柄取自后链资源（同一次 swapchain 尺寸）。
    //
    // —— 静态收敛门控（11.8）：先推状态机拿快照，再把快照交给 `prepare_gi` 决定录不录。
    // 相机静止按 `view_proj` 逐位比（不做容差：帧内矩阵只要有一个 bit 变了就不是静止）；
    // 环境项指纹取本帧 `FrameLight` 的三组量 + IBL 是否需要重烘；场景侧取账本静止布尔。
    // 历史可用 = SCGI 全分辨率辐照度图真的被上一次全量帧写过（resize/重建后为假，立即解冻）。
    let gate_config = *gi_local.gate_config.get_or_insert_with(gi_gate_config);
    let gate_signals = GiStaticSignals {
        scene_clean: ledger_quiescent && !parity_pending,
        light_writes_total: cluster.clusters.light_dirty_writes_total(),
        env_key: GiEnvKey::new(light.dir_to_light, light.light_color, light.ambient_color),
        env_bake: !ibl_plan.is_empty(),
        // 设置指纹（11.8.5）：本帧 `GiSettings` 逐字段位模式。面板直改与 BRP `gi_set`
        // 两条路径都会落到同一个资源上，比对指纹即可覆盖，无需在写方法里埋计数器。
        settings_key: GiSettingsKey::new(&gi.settings),
    };
    let camera_static = view.view_proj == gi_local.prev_view_proj && gi_local.was_enabled;
    // 先取值再借 `gate`：`step_gi_gate` 要可变借 `gi_local.gate`，同时再读同结构的
    // 其它字段会被借用检查拒绝（这两个值在调用前后都不变）。
    let history_ready = gi_local.was_enabled && gi.scgi.initialized();
    let frame_index = gi_local.frame_index;
    let gate = step_gi_gate(
        &mut gi_local.gate,
        gate_config,
        gate_signals,
        camera_static,
        history_ready,
        gi.settings.view > 0 || gi.settings.voxel_wire,
        frame_index,
    );
    gi.tables.publish_gate(gate);
    let gbuffer_sampled_set = post.gbuffer.targets.sampled_set(slot);
    let ldr_target = (
        post.smaa.ldr_view(slot),
        post.smaa.ldr_image(slot),
        post.smaa.ldr_extent(),
    );
    // estimation 的六集之一：光线求交集（复用光线求交的 per-slot 集；光线求交关时没有集）。
    // 描述符集没写过的帧不绑（emerald 场景头几帧网格池/TLAS 未就绪，`ensure_bindings`
    // 返回 false 且整段光线求交不录；硬绑未更新的集会触发 validation 报
    // "descriptor ... has never been updated"）。
    let gi_ray_set = ray_tracing
        .settings
        .as_ref()
        .filter(|s| s.enabled)
        .and_then(|_| {
            ray_tracing
                .targets
                .as_ref()
                .filter(|targets| targets.bindings_ready())
                .map(|targets| targets.set(slot))
        });
    // 在场实例行数（= TLAS 实例数）：0 实例帧不录 estimation（未构建的 TLAS 不能打射线）
    let indirect_count = assembly.slots.len() as u32;
    // 1/4 屏幕目标随 swapchain 尺寸懒重建（布局与描述符池只建一次）
    gi.scgi
        .ensure(&gpu.ctx, extent)
        .or_fatal("SCGI 1/4 目标重建失败，渲染链无法继续")?;
    // AO 目标随 swapchain 尺寸懒重建（布局与描述符池只建一次）
    ssao_targets
        .ensure(&gpu.ctx, extent)
        .or_fatal("SSAO 目标重建失败，渲染链无法继续")?;
    // SSAO 录段（关档 = None，零命令零屏障）；帧号只扰动 IGN 旋转，不做时域累积。
    let ssao_draw = prepare_ssao(
        ssao_targets,
        &ssao.settings,
        &ssao.pipelines,
        slot,
        ssao_local.frame_index,
        gpu.frame_uniform_table.frame_set(slot),
        gbuffer_sampled_set,
    );
    ssao_local.frame_index = ssao_local.frame_index.wrapping_add(1);
    // 合成第 7 集恒绑——开到本槽全分辨率 AO，关绑 1×1 白图（乘 1.0 恒等）。
    let ssao_set = if ssao.settings.enabled {
        ssao_targets.sample_set(slot)
    } else {
        ssao_targets.dummy_sample_set()
    };
    // HDR 拷贝与半分辨率反射图随尺寸懒重建（布局与描述符池只建一次）
    reflection_targets
        .ensure(&gpu.ctx, extent, reflection.settings.scale)
        .or_fatal("反射目标重建失败，渲染链无法继续")?;
    // 反射录段（关档 / 调试视图 = None，零命令零屏障）：合成之后、透明层之前
    let camera_pose = view.camera.as_ref().map(|c| (c.pos, c.rot));
    let reflection_draw = prepare_reflection(
        reflection_targets,
        view.view_proj,
        camera_pose,
        reflection,
        render_mode,
        slot,
        extent,
        post.gbuffer.targets.hdr_image(slot),
        post.gbuffer.targets.hdr_view(slot),
        gpu.frame_uniform_table.frame_set(slot),
        gbuffer_sampled_set,
        scene.ibl_env.frame_set(),
    );
    let gi_draw = prepare_gi(
        gi,
        gi_local,
        &gate,
        slot,
        extent,
        &view,
        gpu.frame_uniform_table.frame_set(slot),
        gbuffer_sampled_set,
        scene.ibl_env.frame_set(),
        ldr_target,
        scene.instance_table.frame_set(slot),
        shadow.targets.frame_set(slot),
        gpu.tables.descriptor_set(),
        gi_ray_set,
        indirect_count,
        &cluster.clusters,
        EmissiveIncrement {
            slots: &emissive_changed_slots,
            model_only,
            lod_pending,
        },
    )?;
    // 消费开关以本帧实际的全分辨率生产者为准：GI / estimation / 求交器停机或无实例时
    // 不录上采样，合成必须回 IBL，不能读取上一帧或 resize 后尚未写过的目标。
    // 唯一的例外是静态收敛冻结帧：本帧没录，但上一全量帧写下的辐照度图仍然有效
    // （单缓冲持久图、布局恒 GENERAL），合成必须继续读它——否则冻结帧会闪回 IBL 基线。
    // UBO 写入仍在本槽 fence 之后、提交之前；prepare_gi 只组装命令，不在 CPU 上读它。
    let scgi_this_frame = scgi_consumer_enabled(
        gi.settings.scgi,
        gi_draw.as_ref().is_some_and(|draw| draw.upsample.is_some()),
        gate.frozen && gi.settings.enabled && gate.history_ready,
    );
    gpu.frame_uniform_table.write_frame_ubo(
        slot,
        &view,
        &light,
        render_mode,
        &scene.sky,
        &scene.ibl_settings,
        scgi_this_frame,
    )?;
    watch.rings_prepare_gi_done();

    // 四环写入：模型增量 + 材质全量 + 在场全量 + LOD 表增量，都落本帧槽的环
    // （wait_for_slot 之后，fence 证据同本帧 UBO）。
    drawlist::write_model_ring(&mut scene.instance_table, ledger, &dirty.model, slot)?;
    drawlist::write_material_ring(
        &mut scene.instance_table,
        sources.std_materials,
        &scene.image_cache,
        assembly.materials,
        slot,
    )?;
    drawlist::write_presence_ring(&mut scene.instance_table, assembly.slots, slot)?;
    drawlist::write_lod_table_ring(
        &mut scene.instance_table,
        ledger,
        sources.pool,
        sources.lod_groups,
        &dirty.lod,
        slot,
    )?;
    watch.rings_done();

    // —— compute 段：各步骤按开关决定 dispatch 或 host 填充（A/B 对照），诊断读数在
    // 写入路径之后取，都在 wait_for_slot 的 fence 保护内。诊断只进计量，任何系统不得
    // 据此决定画什么。
    let pass_frame = PassFrame {
        slot,
        bound: scene.instance_table.used_object_slots(),
        view_proj: view.view_proj,
        screen: [extent.width as f32, extent.height as f32],
        live: assembly.slots,
    };
    let instances = &mut scene.instance_table;

    // 视锥剔除：GPU 一个 dispatch 兼产两份标记——主视图 marks + 四级阴影视锥
    // shadow_marks；主视图标记受主开关控制（关 = 恒写全可见），阴影标记不受影响。
    let (frustum_cull_draw, visible_among_live) = create_frustum_cull_draw(
        &pass_frame,
        frustum_cull,
        shadow.settings.enabled,
        instances,
        &mut logs.cull_first_dispatch,
    )?;

    // 遮挡剔除：读两帧前的 Hi-Z 金字塔做遮挡测试；相机跳变/金字塔未就绪等判据
    // 任一命中则跳过 dispatch（b3 保持视锥结果、b6 host 填全可见）。跳变判定推入
    // 本帧机位、对照两帧前——金字塔拍摄时的机位。
    let camera_jumped = occlusion_gate.push(view.camera.map(|c| (c.pos, c.rot)));
    let occl_dispatch = create_occlusion_draw(
        &pass_frame,
        occlusion,
        frustum_cull.settings.enabled,
        camera_jumped,
        instances,
        &mut logs.occlusion_first_dispatch,
    )?;

    // LOD 选档：开关决定 dispatch 或 host 档位环填最细档（选档每帧现算，无 fallback）。
    let lod_dispatch = create_lod_draw(&pass_frame, lod, instances, &mut logs.lod_first_dispatch)?;
    // 缺口快照：读本槽缺口标记环（视锥剔除关闭帧 = host 全可见口径）。
    sample_gaps(
        &pass_frame,
        gap_snapshot,
        instances,
        frustum_cull_draw.is_none(),
    )?;

    // indirect 命令组装：在场行数 = GPU 命令条数；空场 = None（场景绘制整段跳过）。
    let indirect_dispatch = create_indirect_draw(
        indirect,
        indirect_count,
        visible_among_live,
        ledger.len(),
        pending_rows,
        &mut logs.indirect_first_submit,
    )?;

    // —— 求交器：TLAS 容量 → 光线求交集换绑 → 地址表 → ② 段录制束。光线求交关/未就绪
    // 为 None（整段跳过，画面与无光线求交时逐位一致）。容量增长会等全部在飞帧（低频）。
    let ray_tracing_draw = prepare_ray_tracing(
        ray_tracing,
        ray_tracing_local,
        &gpu.ctx,
        &mut gpu.frames,
        &mut scene.instance_table,
        ledger,
        &scene.pool,
        &scene.lod_groups,
        &dirty.model,
        slot,
        indirect_count,
        extent,
    )?;

    // —— overlay 绘制：图集整传（可能多一张 transfer 票据，本帧 upload_wait 快照必须在此后取，
    // 见 UploadWait::snapshot）→ 镶嵌 → 顶点环写入。UI 数据缺席 = None（record_frame 的
    // UI 段整段跳过）。
    let ui = create_overlay_draw(
        &gpu.ctx,
        &mut gpu.tables,
        &mut gpu.uploader,
        overlay,
        slot,
        extent,
    )?;

    // —— 录制 + 提交。上传票据在 GPU 侧等待（ALL_COMMANDS），CPU 不阻塞。
    // 坑：image_available 已被置位、image 已到手，从这里起任何失败都只能致命退出，
    // 不能 warn 后继续（理由见模块文档）。
    // 本帧呈现目标与 render_finished 同号（按 image 分配），录制提交与 present 共用
    let target = gpu.swapchain.target(index);
    let instances = &scene.instance_table;
    let transparent_frame = transparent_draw(transparent, slot, indirect_count)?;
    // shadow：命令组装（读 shadow 标记 + LOD 档位环，逐在场行 × 每 cascade，无遮挡参与、
    // LOD 再粗一档）与 depth pass 同门；空场/关闭整段跳过，set 与深度图屏障恒录。
    let shadow_frame = shadow_frame_draw(
        shadow,
        instances,
        &scene.pool,
        gpu.tables.descriptor_set(),
        slot,
        indirect_count,
    )?;
    let (smaa_edge_blend, smaa_nb) = smaa_draws(post, slot);
    // 自动曝光只在正常渲染模式下测光；调试显示模式的 HDR 是可视化直出，不参与适应，
    // 但 tonemap 仍会读 set3，所以必须显式写回中性倍数 1（否则沿用该槽上次 Lambert
    // 帧的倍数，把 albedo/metallic 这类 0–1 的可视化结果再乘一遍）。
    let exposure = (render_mode == RenderMode::Lambert).then(|| exposure_draw(post, slot));
    // 调试显示模式的 HDR 是可视化直出（albedo/metallic 这类 0–1 值），不该被曝光倍数
    // 再乘一遍；但它仍要过 tonemap，所以绑一张恒为 1 的中性状态集，而不是读帧槽状态
    // （读帧槽会把上一次 Lambert 的倍数带过来）。调色模式下曝光不跑，也不需要清历史。
    let exposure_state_set = if exposure.is_some() {
        post.exposure.state_set(slot)
    } else {
        post.exposure.neutral_state_set()
    };

    // 颜色校验采样：开关开且 tonemap 链启用才录一条 dispatch。必须在这里取
    // 可变借（`begin_frame` 要清零/写 bins 头），晚于下面 `res` 对 gbuffer 的不可变借。
    let grading_ev = post.grading_scope_ev();
    let color_scope = color_scope_draw(
        post,
        slot,
        render_mode == RenderMode::Lambert && post.bloom_settings.tonemap,
        grading_ev,
    )?;

    // —— ④⑤ 场景资源与规格（feature 各束的共用底座，②⑤⑧ 复绑）
    let res = SceneResources {
        pipeline: post.gbuffer.pipeline.rec(),
        bindless_set: gpu.tables.descriptor_set(),
        frame_set: gpu.frame_uniform_table.frame_set(slot),
        instance_set: instances.frame_set(slot),
        vertex_buffer: scene.pool.vertex_buffer(),
        index_buffer: scene.pool.index_buffer(),
        // 命令环句柄在 count = 0 时不被读（record_frame 的场景绘制整段跳过）
        indirect_count,
        indirect_buffer: instances.indirect_buffer(slot),
        // SceneResources 借 GBufferTargets 引用（record_frame 消费附件视图与采样集）
        gbuffer: &post.gbuffer.targets,
        composite: post.composite.rec(),
    };
    // 合成 pass 第 6 集恒绑 SCGI 辐照度（SCGI 关时着色器不读它）
    let scgi_set = gi.scgi.sample_set();
    let has_gi = gi_draw.is_some();
    let has_estimation = gi_draw
        .as_ref()
        .is_some_and(|draw| draw.estimation.is_some());
    let has_scgi = gi_draw.as_ref().is_some_and(|draw| draw.upsample.is_some());
    let submitted_normal_source = gi.settings.normal_source;
    // 追踪快照：录制束马上被 feature 消费，先把"本帧录没录"记成布尔，等提交后统一落状态。
    let trace_ibl_bake = !ibl_plan.is_empty();
    let trace_cull = frustum_cull_draw.is_some();
    let trace_occlusion = occl_dispatch.is_some();
    let trace_lod = lod_dispatch.is_some();
    let trace_indirect = indirect_dispatch.is_some();
    let trace_shadow = shadow_frame.passes.is_some();
    let trace_transparent = transparent_frame.is_some();
    let trace_ray_tracing = ray_tracing_draw.is_some();
    let trace_gi = gi_draw.is_some();
    let trace_ssao = ssao_draw.is_some();
    let trace_reflection = reflection_draw.is_some();
    let trace_exposure = exposure.is_some();
    let trace_color_scope = color_scope.is_some();
    let mut feature = RenderFeatures {
        // —— ① 帧首
        timer: timing.timer.enabled.then_some(&*timing.timer),
        // —— ② compute 前置
        frustum_cull: frustum_cull_draw,
        hiz: HizFrameDraw {
            occlusion: occl_dispatch,
            pyramid: &occlusion.hiz,
        },
        lod: lod_dispatch,
        indirect: indirect_dispatch,
        shadow: shadow_frame,
        cluster: ClusterFrameDraw {
            build: create_cluster_build_draw(cluster, indirect_count),
            set: cluster.clusters.frame_set(slot),
        },
        transparent: transparent_frame,
        scgi_set,
        ibl: IblFrameDraw {
            bake: Some(ibl_plan)
                .filter(|plan| !plan.is_empty())
                .map(|plan| IblBakeDraw {
                    env: &scene.ibl_env,
                    plan,
                }),
            set: scene.ibl_env.frame_set(),
        },
        // —— ② compute 前置：求交器（BLAS 待建 / TLAS / 调试图）
        ray_tracing: ray_tracing_draw,
        // —— ④.5 表面缓存：回收三件 + 播种 + ⑧ 段视图（GI 关 = None）
        gi: gi_draw,
        // —— ④.6 屏幕空间环境光遮蔽：GI 后、合成前（关档 = None）
        ssao: ssao_draw,
        ssao_set,
        // —— ④.7 屏幕空间反射：合成后、透明层前（关档 / 调试视图 = None）
        reflection: reflection_draw,
        // —— ⑦⑧ 后链 + UI
        post: PostChainDraw {
            tonemap: post.tonemap.rec(),
            bloom_params_set: post.bloom.params_set(slot),
            exposure_state_set,
            grading_set: post.grading.set(slot),
            exposure,
            bloom: bloom_draw(post, slot),
            smaa_edge_blend,
            smaa_nb,
            color_scope,
        },
        // 图集整传 → 镶嵌 → 顶点环写入后才有 UI 产物；无 UI 跳过
        ui: ui.as_ref().map(|(paint, buffers)| UiDraw {
            overlay: overlay.pipeline.rec(),
            paint,
            buffers: *buffers,
        }),
        // —— ⑨ 提交
        upload_wait: UploadWait::snapshot(&gpu.uploader),
    };
    gpu.frames.record_frame(&target, &mut feature, &res)?;
    // queueSubmit 成功后发布本次实际生产者和 push 参数；失败/让路保持资格为空。
    gi.tables.mark_frame_submitted(
        slot,
        has_gi,
        submitted_normal_source,
        has_estimation,
        has_scgi,
        extent,
    );
    if has_scgi {
        gi.scgi.mark_written();
    }
    // SSAO 同样只在提交成功后发布"本槽 AO 已写完"，ssao_stats 据此判读回新鲜度。
    if feature.ssao.is_some() {
        ssao_targets.mark_written(slot);
    }
    // 反射图同样只在提交成功后发布"本槽已写完"，ssr_stats 据此判读回新鲜度。
    if feature.reflection.is_some() {
        reflection_targets.mark_written(slot);
    }
    watch.record_done();

    // —— present：OUT_OF_DATE 已在 present_digest 内标过时（下个帧首重建）；真失败
    // 先暂存——提交已发生，advance 必须照常推进保持帧槽账本一致，收尾后在系统末尾冒泡。
    let present_failure =
        gpu.swapchain
            .present_digest(gpu.ctx.queue, target.render_finished, index);
    watch.present_done();

    // —— 帧样本入账：只进计量。让路帧（最小化/acquire 过时）不经过此处。
    watch.push(&mut timing.perf, indirect_count, visible_among_live);

    // —— 管线链追踪：只读展示本帧每段的录制状态与已打点 GPU 毫秒，
    // 状态全部取自本帧既有门控，不反向参与任何控制。
    let rt = ray_tracing.settings.as_ref().map(|settings| **settings);
    frame_trace.mark(SegmentId::FrameStart, TraceState::Recorded);
    if scene.ibl_settings.enabled {
        frame_trace.mark(SegmentId::Ibl, TraceState::Recorded);
        if !trace_ibl_bake {
            frame_trace.mark_reason(
                SegmentId::Ibl,
                TraceState::Recorded,
                "本帧仅应用（无待烘焙）",
            );
        }
    } else {
        frame_trace.mark_reason(
            SegmentId::Ibl,
            TraceState::Disabled,
            "IblSettings.enabled=false",
        );
    }
    match rt {
        None => frame_trace.mark_reason(
            SegmentId::RayTracingTlas,
            TraceState::NotReady,
            "设备不支持或未初始化",
        ),
        Some(settings) if !settings.enabled => frame_trace.mark_reason(
            SegmentId::RayTracingTlas,
            TraceState::Disabled,
            "RayTracingSettings.enabled=false",
        ),
        Some(_) if ray_tracing.ray.is_none() => frame_trace.mark_reason(
            SegmentId::RayTracingTlas,
            TraceState::NotReady,
            "求交器资源未就绪",
        ),
        Some(_) if trace_ray_tracing => {
            frame_trace.mark(SegmentId::RayTracingTlas, TraceState::Recorded);
        }
        Some(_) => {
            frame_trace.mark_reason(SegmentId::RayTracingTlas, TraceState::AutoSkipped, "空场")
        }
    }
    match rt {
        Some(settings) if settings.enabled && settings.debug => {
            if trace_ray_tracing {
                frame_trace.mark(SegmentId::RayTracingDebug, TraceState::Recorded);
            } else {
                frame_trace.mark_reason(
                    SegmentId::RayTracingDebug,
                    TraceState::AutoSkipped,
                    "空场",
                );
            }
        }
        Some(settings) if settings.enabled => frame_trace.mark_reason(
            SegmentId::RayTracingDebug,
            TraceState::Disabled,
            "RayTracingSettings.debug=false",
        ),
        _ => frame_trace.mark_reason(
            SegmentId::RayTracingDebug,
            TraceState::Disabled,
            "光线求交关",
        ),
    }
    if !frustum_cull.settings.enabled {
        frame_trace.mark_reason(
            SegmentId::FrustumCull,
            TraceState::Disabled,
            "CullSettings.enabled=false（host 填全可见）",
        );
    } else if trace_cull {
        frame_trace.mark(SegmentId::FrustumCull, TraceState::Recorded);
    } else if pass_frame.bound == 0 {
        frame_trace.mark_reason(
            SegmentId::FrustumCull,
            TraceState::AutoSkipped,
            "空场（0 个对象）",
        );
    } else {
        frame_trace.mark_reason(
            SegmentId::FrustumCull,
            TraceState::Unknown,
            "宿主未生成本帧剔除 dispatch",
        );
    }
    if !occlusion.settings.enabled {
        frame_trace.mark_reason(
            SegmentId::HiZOcclusion,
            TraceState::Disabled,
            "OcclusionSettings.enabled=false",
        );
    } else if trace_occlusion {
        frame_trace.mark(SegmentId::HiZOcclusion, TraceState::Recorded);
    } else if !frustum_cull.settings.enabled {
        frame_trace.mark_reason(
            SegmentId::HiZOcclusion,
            TraceState::AutoSkipped,
            "视锥剔除关（CullOff）",
        );
    } else if pass_frame.bound == 0 {
        frame_trace.mark_reason(SegmentId::HiZOcclusion, TraceState::AutoSkipped, "空场");
    } else if camera_jumped {
        frame_trace.mark_reason(
            SegmentId::HiZOcclusion,
            TraceState::AutoSkipped,
            "相机跳变 / 历史不足",
        );
    } else {
        frame_trace.mark_reason(
            SegmentId::HiZOcclusion,
            TraceState::AutoSkipped,
            "Hi-Z 金字塔预热",
        );
    }
    if !lod.settings.enabled {
        frame_trace.mark_reason(
            SegmentId::Lod,
            TraceState::Disabled,
            "LodSettings.enabled=false（host 填最细档）",
        );
    } else if trace_lod {
        frame_trace.mark(SegmentId::Lod, TraceState::Recorded);
    } else {
        frame_trace.mark_reason(SegmentId::Lod, TraceState::AutoSkipped, "空场（0 个对象）");
    }
    if trace_indirect {
        frame_trace.mark(SegmentId::Indirect, TraceState::Recorded);
    } else if indirect_count == 0 {
        frame_trace.mark_reason(
            SegmentId::Indirect,
            TraceState::AutoSkipped,
            "空场（0 个对象）",
        );
    } else {
        frame_trace.mark_reason(
            SegmentId::Indirect,
            TraceState::Unknown,
            "宿主未生成本帧命令",
        );
    }
    if !shadow.settings.enabled {
        frame_trace.mark_reason(
            SegmentId::ShadowCommands,
            TraceState::Disabled,
            "ShadowSettings.enabled=false",
        );
    } else if trace_shadow {
        frame_trace.mark(SegmentId::ShadowCommands, TraceState::Recorded);
    } else if indirect_count == 0 {
        frame_trace.mark_reason(SegmentId::ShadowCommands, TraceState::AutoSkipped, "空场");
    } else {
        frame_trace.mark_reason(
            SegmentId::ShadowCommands,
            TraceState::Unknown,
            "宿主未生成本帧阴影命令",
        );
    }
    if indirect_count == 0 {
        frame_trace.mark_reason(SegmentId::ClusterBuild, TraceState::AutoSkipped, "空场");
    } else {
        frame_trace.mark(SegmentId::ClusterBuild, TraceState::Recorded);
    }
    if trace_transparent {
        frame_trace.mark(SegmentId::TransparentCollect, TraceState::Recorded);
    } else if indirect_count == 0 {
        frame_trace.mark_reason(
            SegmentId::TransparentCollect,
            TraceState::AutoSkipped,
            "空场",
        );
    } else {
        frame_trace.mark_reason(
            SegmentId::TransparentCollect,
            TraceState::AutoSkipped,
            "无透明行",
        );
    }
    frame_trace.mark(SegmentId::ComputeTotal, TraceState::Recorded);
    if !shadow.settings.enabled {
        frame_trace.mark_reason(
            SegmentId::ShadowDepth,
            TraceState::Disabled,
            "ShadowSettings.enabled=false",
        );
    } else if trace_shadow {
        frame_trace.mark(SegmentId::ShadowDepth, TraceState::Recorded);
    } else {
        frame_trace.mark_reason(SegmentId::ShadowDepth, TraceState::AutoSkipped, "空场");
    }
    frame_trace.mark(SegmentId::GBuffer, TraceState::Recorded);
    if !gi.settings.enabled {
        frame_trace.mark_reason(
            SegmentId::Scgi,
            TraceState::Disabled,
            "GiSettings.enabled=false",
        );
    } else if trace_gi {
        frame_trace.mark(SegmentId::Scgi, TraceState::Recorded);
    } else if view.camera.is_none() {
        frame_trace.mark_reason(SegmentId::Scgi, TraceState::AutoSkipped, "无相机");
    } else if gate.frozen {
        // 11.8 静态收敛冻结：本帧整条 GI 链**有意**不录，合成继续消费上一全量帧的
        // 全分辨率辐照度。这是一条健康的常规路径，不能落到下面的 `Unknown`——
        // 面板上的"?"会让人误以为门控出了故障。
        frame_trace.mark_reason(SegmentId::Scgi, TraceState::AutoSkipped, "静态收敛冻结");
    } else {
        frame_trace.mark_reason(SegmentId::Scgi, TraceState::Unknown, "GI 内部门控未明");
    }
    if !ssao.settings.enabled {
        frame_trace.mark_reason(
            SegmentId::Ssao,
            TraceState::Disabled,
            "SsaoSettings.enabled=false",
        );
    } else if trace_ssao {
        frame_trace.mark(SegmentId::Ssao, TraceState::Recorded);
    } else {
        frame_trace.mark_reason(
            SegmentId::Ssao,
            TraceState::AutoSkipped,
            "目标未就绪（尺寸为零）",
        );
    }
    frame_trace.mark(SegmentId::Composite, TraceState::Recorded);
    if !reflection.settings.enabled {
        frame_trace.mark_reason(
            SegmentId::Ssr,
            TraceState::Disabled,
            "ReflectionSettings.enabled=false",
        );
    } else if trace_reflection {
        frame_trace.mark(SegmentId::Ssr, TraceState::Recorded);
    } else if render_mode != RenderMode::Lambert {
        frame_trace.mark_reason(
            SegmentId::Ssr,
            TraceState::AutoSkipped,
            "仅 Lambert 模式录制",
        );
    } else {
        frame_trace.mark_reason(
            SegmentId::Ssr,
            TraceState::AutoSkipped,
            "调试视图或尺寸为零",
        );
    }
    if trace_transparent {
        frame_trace.mark(SegmentId::TransparentForward, TraceState::Recorded);
    } else if indirect_count == 0 {
        frame_trace.mark_reason(
            SegmentId::TransparentForward,
            TraceState::AutoSkipped,
            "空场",
        );
    } else {
        frame_trace.mark_reason(
            SegmentId::TransparentForward,
            TraceState::AutoSkipped,
            "无透明行",
        );
    }
    frame_trace.mark(SegmentId::HiZReduce, TraceState::Recorded);
    if post.bloom_settings.enabled {
        frame_trace.mark(SegmentId::Bloom, TraceState::Recorded);
    } else {
        frame_trace.mark_reason(
            SegmentId::Bloom,
            TraceState::Disabled,
            "BloomSettings.enabled=false",
        );
    }
    frame_trace.mark(SegmentId::PostProcess, TraceState::Recorded);
    frame_trace.mark(SegmentId::Submit, TraceState::Recorded);
    if !scene.sky.enabled {
        frame_trace.mark_reason(
            SegmentId::SubSky,
            TraceState::Disabled,
            "SkySettings.enabled=false",
        );
    } else if !scene.ibl_settings.enabled {
        frame_trace.mark_reason(
            SegmentId::SubSky,
            TraceState::AutoSkipped,
            "IBL 关（背景回清屏色）",
        );
    } else {
        frame_trace.mark(SegmentId::SubSky, TraceState::Recorded);
    }
    if render_mode != RenderMode::Lambert {
        frame_trace.mark_reason(
            SegmentId::SubExposure,
            TraceState::AutoSkipped,
            "仅 Lambert 模式测光",
        );
    } else if trace_exposure {
        frame_trace.mark(SegmentId::SubExposure, TraceState::Recorded);
    } else {
        frame_trace.mark_reason(
            SegmentId::SubExposure,
            TraceState::Unknown,
            "宿主未生成本帧曝光",
        );
    }
    if !post.color_scope_settings.enabled {
        frame_trace.mark_reason(
            SegmentId::SubColorScope,
            TraceState::Disabled,
            "ColorScopeSettings.enabled=false",
        );
    } else if trace_color_scope {
        frame_trace.mark(SegmentId::SubColorScope, TraceState::Recorded);
    } else {
        frame_trace.mark_reason(
            SegmentId::SubColorScope,
            TraceState::AutoSkipped,
            "需 Lambert 且 tonemap 开",
        );
    }
    if post.bloom_settings.tonemap {
        frame_trace.mark(SegmentId::SubTonemap, TraceState::Recorded);
    } else {
        frame_trace.mark_reason(
            SegmentId::SubTonemap,
            TraceState::Disabled,
            "tonemap 关（线性钳位）",
        );
    }
    if post.smaa_settings.enabled {
        frame_trace.mark(SegmentId::SubSmaa, TraceState::Recorded);
    } else {
        frame_trace.mark_reason(
            SegmentId::SubSmaa,
            TraceState::Disabled,
            "SmaaSettings.enabled=false",
        );
    }
    // 毫秒只填有独立 timestamp 的段；其余行在面板上显示"并入父段"。
    if timing.timer.enabled
        && let Some(sample) = timing.perf.latest()
    {
        frame_trace.set_ms(SegmentId::Ibl, sample.gpu_ibl_capture_ms);
        frame_trace.set_ms(SegmentId::RayTracingTlas, sample.gpu_ray_tracing_tlas_ms);
        frame_trace.set_ms(SegmentId::RayTracingDebug, sample.gpu_ray_tracing_rays_ms);
        frame_trace.set_ms(SegmentId::ComputeTotal, sample.gpu_compute_ms);
        frame_trace.set_ms(SegmentId::ShadowDepth, sample.gpu_shadow_ms);
        frame_trace.set_ms(SegmentId::GBuffer, sample.gpu_gbuffer_ms);
        frame_trace.set_ms(SegmentId::Scgi, sample.gpu_gi_ms);
        frame_trace.set_ms(SegmentId::Ssao, sample.gpu_ssao_ms);
        frame_trace.set_ms(SegmentId::Composite, sample.gpu_lighting_ms);
        frame_trace.set_ms(SegmentId::Ssr, sample.gpu_ssr_ms);
        frame_trace.set_ms(SegmentId::HiZReduce, sample.gpu_hiz_ms);
        frame_trace.set_ms(SegmentId::PostProcess, sample.gpu_present_ms);
    }

    occlusion.hiz.note_reduced();
    gpu.frames.advance();
    match present_failure {
        Some(e) => Err(fatal("present 失败，渲染链无法继续", e)),
        None => Ok(()),
    }
}

/// 用户开关只表达请求；只有本帧真的写全分辨率辐照度，合成才能消费这张图。
///
/// `frozen_with_valid_history` 是 11.8 静态收敛冻结帧的例外：本帧没录上采样，但上一
/// 全量帧写下的辐照度图仍在（单缓冲持久图、布局恒 GENERAL、`mark_written` 早已置位），
/// 合成继续读它才不会闪回 IBL 基线。`requested` 仍是硬闸：GI 关时这一位不能放行。
fn scgi_consumer_enabled(
    requested: bool,
    has_upsample: bool,
    frozen_with_valid_history: bool,
) -> bool {
    requested && (has_upsample || frozen_with_valid_history)
}

#[cfg(test)]
mod tests {
    use super::scgi_consumer_enabled;

    #[test]
    fn scgi_initialization_is_published_only_after_successful_submission() {
        let source = include_str!("draw_frame.rs");
        let submit = source.find("gpu.frames.record_frame(&target").unwrap();
        let published = source.find("gi.scgi.mark_written();").unwrap();
        assert!(published > submit);
        assert!(!include_str!("prepare/gi.rs").contains("mark_written()"));
    }

    #[test]
    fn failed_attempts_clear_provenance_and_probes_use_submitted_passes() {
        let source = include_str!("draw_frame.rs");
        let clear = source
            .find("input.gi.tables.invalidate_frame_submission();")
            .unwrap();
        assert!(
            clear
                < source
                    .find("if crate::common::error::fatal_pending()")
                    .unwrap()
        );
        assert!(
            source.find("mark_frame_submitted(").unwrap()
                > source.find("gpu.frames.record_frame(&target").unwrap()
        );
        let probe = include_str!("../../remote/features/gi.rs");
        assert!(probe.contains("pixel_input(world, slot, pixel, submitted.normal_source)"));
        assert!(probe.contains("!submitted.has_estimation"));
        assert!(!probe.contains("pixel_input(world, slot, pixel, settings.normal_source)"));
    }

    #[test]
    fn scgi_consumer_requires_current_frame_upsample() {
        // 无冻结（11.8 之前的全部帧）：只有本帧真录了上采样才消费。
        assert!(!scgi_consumer_enabled(false, false, false));
        assert!(!scgi_consumer_enabled(false, true, false));
        assert!(!scgi_consumer_enabled(true, false, false));
        assert!(scgi_consumer_enabled(true, true, false));
        // 冻结且有有效历史：本帧没录也继续消费上一全量帧的辐照度图。
        assert!(scgi_consumer_enabled(true, false, true));
        assert!(scgi_consumer_enabled(true, true, true));
        // `requested` 是硬闸：GI 关时冻结位不能放行（否则会读死图/未写过图）。
        assert!(!scgi_consumer_enabled(false, false, true));
    }

    #[test]
    fn frozen_frames_are_traced_as_auto_skipped_not_unknown() {
        // 冻结帧整链不录 ⇒ `trace_gi` 为假，会落到 SCGI 的 trace 分支。若没有专门的
        // `gate.frozen` 分支，面板会把这条健康的常规路径显示成 "?"/"未知"，看起来像
        // 门控故障。这里锁住三件事：冻结分支存在、在 `Unknown` 兜底之前、且带原因文本。
        let source = include_str!("draw_frame.rs");
        let frozen_at = source
            .find("} else if gate.frozen {")
            .expect("冻结帧需要专门的 trace 分支");
        let unknown_at = source
            .find("TraceState::Unknown, \"GI 内部门控未明\"")
            .expect("Unknown 兜底分支应保留");
        assert!(frozen_at < unknown_at, "冻结分支必须在 Unknown 兜底之前");
        let branch = &source[frozen_at..unknown_at];
        assert!(branch.contains("TraceState::AutoSkipped"));
        assert!(branch.contains("静态收敛冻结"));
    }
}
