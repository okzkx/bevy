//! 场景侧的帧取值单元：场景取用束（SceneInput）、相机查询、本帧视图
//!（FrameView）、场景世界 AABB 与帧 UBO 写入。draw_frame 的
//! "帧槽 UBO 与环写入"段从这里取数。

use bevy::{
    camera::{Camera, Projection},
    ecs::system::SystemParam,
    light::{AmbientLight, GlobalAmbientLight},
    math::{Mat4, Quat},
    prelude::*,
};

use crate::{
    common::{error_syntax::ResultTierExt, material::AshMaterial},
    render::{
        frame_uniform_abi::pack_frame_uniforms, instance_abi::conservative_world_aabb,
        FrameUniformTable, FrameUniformsData, ImageCache, InstanceTable, MeshPool, RenderMode,
        SkySettings,
    },
    scene::{
        DrawListVerify, InstanceLedger, LodDemand, LodGroups, SceneResetEpoch,
        StreamingLoadProgress,
    },
};

use super::lighting::{FrameLight, LightQuery};
use crate::driver::diagnostics::FrameLogs;

/// 相机查询：投影 + 位姿 + 可选的每相机 `AmbientLight` 覆盖（挂了则压过全局资源）。
pub(in crate::driver) type CameraQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Projection,
        &'static GlobalTransform,
        Option<&'static AmbientLight>,
    ),
    With<Camera>,
>;

/// 场景侧输入：账本、资产容器与驻留、GPU 常驻绘制数据、相机与灯光。
#[derive(SystemParam)]
pub(in crate::driver) struct SceneInput<'w, 's> {
    /// 稳定槽账本（跨帧增量维护；模型环待写集的独占消费点在本系统）。
    pub(in crate::driver) ledger: ResMut<'w, InstanceLedger>,
    pub(in crate::driver) std_materials: Res<'w, Assets<AshMaterial>>,
    pub(in crate::driver) pool: Res<'w, MeshPool>,
    pub(in crate::driver) image_cache: Res<'w, ImageCache>,
    /// GPU 常驻绘制数据（对象表/各帧槽环）：本帧环写入与标记环读写的写点。
    pub(in crate::driver) instance_table: ResMut<'w, InstanceTable>,
    /// LOD 组登记处（只读——可绘锚解析与 LOD 表环写入的变体柄来源）。
    pub(in crate::driver) lod_groups: Res<'w, LodGroups>,
    /// 驻留保底锚生效态唯一真源（`residency_tick` 每帧发布，供 DrawList 与光追 BLAS 共用）。
    pub(in crate::driver) lod_demand: Res<'w, LodDemand>,
    /// 组装对照账面（BRP 开关；关闭时零成本）。
    pub(in crate::driver) verify: ResMut<'w, DrawListVerify>,
    pub(in crate::driver) cameras: CameraQuery<'w, 's>,
    pub(in crate::driver) lights: LightQuery<'w, 's>,
    pub(in crate::driver) ambient: Option<Res<'w, GlobalAmbientLight>>,
    /// 着色模式（AshDriverPlugin 恒插入；BRP 与热键写入）。
    pub(in crate::driver) render_mode: Res<'w, RenderMode>,
    /// 程序化天空参数（AshDriverPlugin 恒插入；BRP `sky_set` 写入）。
    pub(in crate::driver) sky: Res<'w, SkySettings>,
    /// 场景卸载复位代数（推进时清空 AABB/自发光缓存并通知后链与托管特性复位）。
    pub(in crate::driver) scene_reset: Option<Res<'w, SceneResetEpoch>>,
    /// 流式场景进场进度（提供首帧已知总包围盒与几何/贴图流送状态）。
    pub(in crate::driver) stream_progress: Option<Res<'w, StreamingLoadProgress>>,
}

/// 非透视投影的 near 兜底：级联的 near/d 视深换算只对透视投影成立，正交下
/// 级联拟合不保证正确，此值只保证换算有定义。
const NON_PERSPECTIVE_NEAR: f32 = 100.0;

/// 相机位姿（相机在场帧才有）：遮挡跳变判定、级联拟合与光照 V 向量的输入。
#[derive(Clone, Copy)]
pub(in crate::driver) struct CameraPose {
    pub(in crate::driver) pos: Vec3,
    pub(in crate::driver) rot: Quat,
    /// 投影 near（级联 z_ndc↔视深换算）。
    pub(in crate::driver) near: f32,
    /// 垂直视场角（弧度），用于解析计算零旋转抖动级联包围球。
    pub(in crate::driver) fov: f32,
    /// 视口宽高比。
    pub(in crate::driver) aspect_ratio: f32,
}

impl CameraPose {
    pub(in crate::driver) fn forward(&self) -> Vec3 {
        self.rot * Vec3::NEG_Z
    }
}

/// 本帧视图：相机矩阵 + 位姿 + 每相机环境光覆盖。相机缺席是场景装配问题，
/// 报一次后 identity 兜底、位姿 None（画面不可读但不崩帧循环）。矩阵乘序/
/// 列主序与 WGSL 端同一约定。
#[derive(Clone, Copy)]
pub(in crate::driver) struct FrameView {
    pub(in crate::driver) view_proj: Mat4,
    /// clip→world 反投影（深度重建与级联角点反推；与 view_proj 同帧同源）。
    pub(in crate::driver) inv_view_proj: Mat4,
    pub(in crate::driver) camera: Option<CameraPose>,
    /// 相机组件 `AmbientLight` 覆盖值 `(color, brightness)`（若挂则压过全局 `GlobalAmbientLight`）。
    pub(in crate::driver) ambient_override: Option<(Color, f32)>,
}

impl FrameView {
    pub(in crate::driver) fn from_camera(cameras: &CameraQuery, logs: &mut FrameLogs) -> Self {
        match cameras.single() {
            Ok((projection, global, ambient_override)) => {
                let view_proj = projection.get_clip_from_view() * global.affine().inverse();
                let (near, fov, aspect_ratio) = match projection {
                    Projection::Perspective(p) => (p.near, p.fov, p.aspect_ratio),
                    _ => (
                        NON_PERSPECTIVE_NEAR,
                        std::f32::consts::FRAC_PI_4,
                        16.0 / 9.0,
                    ),
                };
                Self {
                    view_proj,
                    // glam 的 Mat4::inverse 通用逆，投影矩阵可逆性由投影构造保证
                    inv_view_proj: view_proj.inverse(),
                    camera: Some(CameraPose {
                        pos: global.translation(),
                        rot: global.rotation(),
                        near,
                        fov,
                        aspect_ratio,
                    }),
                    ambient_override: ambient_override.map(|a| (a.color, a.brightness)),
                }
            }
            Err(_) => {
                logs.warned_no_camera.log(|| {
                    warn!("相机缺席：view_proj 用 identity 兜底（画面不可读属预期，查相机装配）")
                });
                Self {
                    view_proj: Mat4::IDENTITY,
                    inv_view_proj: Mat4::IDENTITY,
                    camera: None,
                    ambient_override: None,
                }
            }
        }
    }

    /// 相机世界位置（w = 0；相机缺席帧 zeros 兜底）。
    pub(in crate::driver) fn camera_pos4(&self) -> [f32; 4] {
        self.camera
            .map(|c| c.pos.extend(0.0).to_array())
            .unwrap_or([0.0; 4])
    }
}

/// 写入本帧槽 352B 主帧 UBO 的只读入参束。
pub(in crate::driver) struct FrameUboWriteArgs<'a> {
    pub(in crate::driver) view: &'a FrameView,
    pub(in crate::driver) light: &'a FrameLight,
    pub(in crate::driver) render_mode: RenderMode,
    pub(in crate::driver) sky: &'a SkySettings,
    /// `(ibl_enabled, ibl_mode, ibl_intensity)`（由 `IblFeature` 发布至帧资源板）。
    pub(in crate::driver) ibl_summary: (u32, u32, f32),
    pub(in crate::driver) direct_ao_strength: f32,
    pub(in crate::driver) scgi: [u32; 4],
}

/// 打包并写入本帧槽 352B 主帧 UBO（自由函数留在 `driver` 层，避免跨层 `impl FrameUniformTable`）。
pub(in crate::driver) fn write_frame_ubo(
    table: &mut FrameUniformTable,
    slot: usize,
    args: FrameUboWriteArgs<'_>,
) -> Result<(), BevyError> {
    let FrameUboWriteArgs {
        view,
        light,
        render_mode,
        sky,
        ibl_summary: (ibl_enabled, ibl_mode, ibl_intensity),
        direct_ao_strength,
        scgi,
    } = args;
    table
        .ubo(slot)
        .write(
            0,
            &pack_frame_uniforms(&FrameUniformsData {
                view_proj: view.view_proj,
                inv_view_proj: view.inv_view_proj,
                dir_to_light: light.dir_to_light,
                ambient_color: light.ambient_color,
                light_color: light.light_color,
                mode: render_mode.as_u32(),
                sky_enabled: u32::from(sky.enabled),
                sky_intensity: sky.intensity,
                camera_pos: view.camera_pos4(),
                sky_rayleigh: [
                    sky.rayleigh_scattering[0],
                    sky.rayleigh_scattering[1],
                    sky.rayleigh_scattering[2],
                    sky.rayleigh_scale_height,
                ],
                sky_mie: [
                    sky.mie_scattering,
                    sky.mie_scale_height,
                    sky.mie_anisotropy,
                    0.0,
                ],
                sky_ozone: [
                    sky.ozone_absorption[0],
                    sky.ozone_absorption[1],
                    sky.ozone_absorption[2],
                    0.0,
                ],
                // 大气顶半径由行星半径 + 壳厚现算，着色器只读一个值
                sky_geo: [
                    sky.planet_radius,
                    sky.planet_radius + sky.atmosphere_height,
                    sky.ozone_center,
                    sky.ozone_width,
                ],
                sky_ground: [
                    sky.ground_albedo[0],
                    sky.ground_albedo[1],
                    sky.ground_albedo[2],
                    0.0,
                ],
                sky_sun: [sky.sun_gain, sky.sun_radius, 0.0, 0.0],
                // 天空是环境光的上游：天空关掉时环境项回退常量
                // ambient（不是黑），与 Unity 的 Ambient Mode=Skybox 同语义。
                ibl_enabled,
                ibl_mode,
                ibl_intensity,
                direct_ao_strength,
                // 常量天空：w 是开关。关时 rgb 保留原值也无妨（着色器先看 w）
                sky_uniform: [
                    sky.uniform_radiance[0],
                    sky.uniform_radiance[1],
                    sky.uniform_radiance[2],
                    if sky.uniform_enabled { 1.0 } else { 0.0 },
                ],
                // SCGI 合成参数：x = 开关，y = gi_intensity bits，z = 有效高光遮蔽强度 bits，w = 保留
                scgi,
            }),
        )
        .or_fatal("帧 UBO 写失败，渲染链无法继续")
}

/// 场景世界 AABB 缓存：静态帧零全量遍历，仅在实例表脏标/在场行数变化时重算。
#[derive(Default)]
pub(in crate::driver) struct SceneAabbCache {
    cached: Option<(Vec3, Vec3)>,
    last_ledger_len: usize,
    last_live_count: usize,
    valid: bool,
}

/// `SceneAabbCache::get_or_update` 的输入参数束。
pub(in crate::driver) struct SceneAabbUpdate<'a> {
    pub(in crate::driver) ledger: &'a InstanceLedger,
    pub(in crate::driver) pool: &'a MeshPool,
    pub(in crate::driver) lod_groups: &'a crate::scene::LodGroups,
    pub(in crate::driver) live_count: usize,
    pub(in crate::driver) geometry_clean: bool,
    pub(in crate::driver) stream_aabb: Option<(Vec3, Vec3)>,
    pub(in crate::driver) merge_stream_aabb: bool,
}

impl SceneAabbCache {
    /// 整场景卸载后主动失效，避免空场或切场瞬间残留旧场景包围盒。
    pub(in crate::driver) fn invalidate(&mut self) {
        self.cached = None;
        self.last_ledger_len = 0;
        self.last_live_count = 0;
        self.valid = false;
    }

    pub(in crate::driver) fn get_or_update(
        &mut self,
        input: SceneAabbUpdate<'_>,
    ) -> Option<(Vec3, Vec3)> {
        if !(self.valid
            && input.geometry_clean
            && self.last_ledger_len == input.ledger.len()
            && self.last_live_count == input.live_count)
        {
            self.cached = scene_world_aabb(input.ledger, input.pool, input.lod_groups);
            self.last_ledger_len = input.ledger.len();
            self.last_live_count = input.live_count;
            self.valid = true;
        }
        combine_with_stream_aabb(
            self.cached,
            input.stream_aabb,
            input.merge_stream_aabb,
            !input.ledger.is_empty(),
        )
    }
}

/// 流式几何未全部到齐前优先并入骨架首帧总包围盒，避免 GI 自适应 Volume 与阴影分界中途反复重建。
pub(in crate::driver) fn combine_with_stream_aabb(
    local_aabb: Option<(Vec3, Vec3)>,
    stream_aabb: Option<(Vec3, Vec3)>,
    merge_stream_aabb: bool,
    ledger_non_empty: bool,
) -> Option<(Vec3, Vec3)> {
    if !merge_stream_aabb || !ledger_non_empty {
        return local_aabb;
    }
    match (local_aabb, stream_aabb) {
        (Some((lmin, lmax)), Some((smin, smax))) => Some((lmin.min(smin), lmax.max(smax))),
        (None, Some(stream)) => Some(stream),
        (local, None) => local,
    }
}

/// 场景世界 AABB 并集（支持保底锚淘汰基准档时回退已驻留变体，供级联阴影深度盒与 GI Volume 使用）。
pub(in crate::driver) fn scene_world_aabb(
    ledger: &InstanceLedger,
    pool: &MeshPool,
    lod_groups: &crate::scene::LodGroups,
) -> Option<(Vec3, Vec3)> {
    let mut scene_aabb: Option<(Vec3, Vec3)> = None;
    for (_, row) in ledger.rows() {
        let Some(mesh_slot) =
            crate::driver::drawlist::resident_mesh_slot(pool, lod_groups, row.mesh.id())
        else {
            continue;
        };
        let (wmin, wmax) =
            conservative_world_aabb(&row.model, mesh_slot.local_aabb.0, mesh_slot.local_aabb.1);
        let (wmin, wmax) = (Vec3::from_array(wmin), Vec3::from_array(wmax));
        scene_aabb = Some(match scene_aabb {
            None => (wmin, wmax),
            Some((mn, mx)) => (mn.min(wmin), mx.max(wmax)),
        });
    }
    scene_aabb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_aabb_merges_during_geometry_streaming_and_yields_to_local_when_settled() {
        let local = Some((Vec3::new(-5.0, 0.0, -5.0), Vec3::new(5.0, 3.0, 5.0)));
        let stream = Some((Vec3::new(-100.0, 0.0, -100.0), Vec3::new(100.0, 80.0, 100.0)));

        // 流式几何未齐且局部尚未出网格：优先采用骨架总包围盒
        assert_eq!(combine_with_stream_aabb(None, stream, true, true), stream);
        // 空场（卸载态）：不得沿用残留流式包围盒
        assert_eq!(combine_with_stream_aabb(None, stream, true, false), None);
        // 流式进行中：局部与总包围盒取并集
        assert_eq!(combine_with_stream_aabb(local, stream, true, true), stream);
        // 几何全部到位后：退回真实局部包围盒以反映后续动态编辑
        assert_eq!(combine_with_stream_aabb(local, stream, false, true), local);
    }
}
