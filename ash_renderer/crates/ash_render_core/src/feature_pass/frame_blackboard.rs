//! 标准帧资源板（[`FrameBlackboard`]）：基础层向特性/扩展层提供只读核心信息，特性层向基础主干与下游
//! 扩展层发布强类型标准绑定集，扩展之间通过跨帧复用的轻量扩展槽做只读联动。
//!
//! 热路径设计纪律：基础与特性槽位全为编译期强类型字段（零哈希、零拼写风险）；扩展槽复用
//! 跨帧 `Vec` 容量，每帧 `begin_frame` 仅清空长度、稳态零堆分配。

use ash::vk;
use bevy::math::{Mat4, Quat, Vec3};

use crate::core::binding::set_layout::DescSet;
use crate::core::device::buffer::BufferHandle;
use crate::resident::render_mode::RenderMode;
use crate::resident::tables::light_record::LightRecord;

/// 本帧只读相机视图快照（纯数学值，零 ECS 依赖）。
#[derive(Clone, Copy, Debug)]
pub struct FrameCameraInfo {
    pub view_proj: Mat4,
    pub inv_view_proj: Mat4,
    pub position: Vec3,
    pub rotation: Quat,
    pub forward: Vec3,
    pub near: f32,
    pub fov: f32,
    pub aspect_ratio: f32,
    pub valid: bool,
}

impl Default for FrameCameraInfo {
    fn default() -> Self {
        Self {
            view_proj: Mat4::IDENTITY,
            inv_view_proj: Mat4::IDENTITY,
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            forward: Vec3::NEG_Z,
            near: 0.1,
            fov: std::f32::consts::FRAC_PI_4,
            aspect_ratio: 16.0 / 9.0,
            valid: false,
        }
    }
}

/// 本帧主方向光与环境光只读快照。
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameSunInfo {
    /// 指向太阳的单位方向（`w = 0`，与帧 UBO 同口径）。
    pub dir_to_light: [f32; 4],
    /// 线性光色 × 照度（无灯为 0）。
    pub light_color: [f32; 4],
    /// 线性环境光色 × 亮度（无环境光为 0）。
    pub ambient_color: [f32; 4],
    /// 均匀天空参数 `[r, g, b, enabled]`（与主帧 UBO `sky_uniform` 同源）。
    pub sky_uniform: [f32; 4],
}

/// 本帧槽位、分辨率与运行时间。
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTimingInfo {
    pub slot: usize,
    pub extent: vk::Extent2D,
    pub time_secs: f32,
    pub dt_secs: f32,
}

/// 本帧场景静态/动态状态与着色模式摘要。
#[derive(Clone, Copy, Debug)]
pub struct FrameSceneInfo {
    /// 用户设置的原始着色模式。
    pub render_mode: RenderMode,
    /// 实际显示模式（例如阴影调试视图开启时会覆写为 `Unlit`）。
    pub display_mode: RenderMode,
    /// 场景世界轴对齐包围盒（空场为 `None`）。
    pub scene_aabb: Option<(Vec3, Vec3)>,
    /// 场景世界尺寸跨度（`max - min`，空场为零向量）。
    pub scene_extents: Vec3,
    /// 当前可绘实例总数。
    pub indirect_count: u32,
    /// 场景相对上一帧是否完全静止无变动（含贴图事件，供静态收敛冻结门控使用）。
    pub scene_clean: bool,
    /// 本帧几何拓扑、实例变换、网格或材质资产是否干净（不含纯贴图到达与 Mip 换挡）。
    pub geometry_clean: bool,
    /// 本帧影响级联阴影深度的场景状态是否干净（非镂空贴图到达与 Mip 换挡不置脏）。
    pub shadow_scene_clean: bool,
    /// 本帧影响 GI 自发光三角形表的场景状态是否干净（非自发光贴图到达与 Mip 换挡不置脏）。
    pub emissive_scene_clean: bool,
    /// 后台 glTF 流式进场是否仍在进行中。
    pub streaming_active: bool,
    /// 场景总包围盒是否已完整可用于一次性落位 GI 自适应 Volume 规格。
    pub volume_aabb_ready: bool,
    /// 本帧是否仅有模型矩阵变动（无增删/换资产）。
    pub model_only: bool,
    /// 是否仍有流式 LOD 网格排队就绪。
    pub lod_pending: bool,
    /// 当前昼夜校色计算的室外融合权重（`0.0` = 封闭室内，`1.0` = 室外，供 SCGI 打包主帧 UBO 消费）。
    pub outdoor_factor: f32,
}

impl Default for FrameSceneInfo {
    fn default() -> Self {
        Self {
            render_mode: RenderMode::Lambert,
            display_mode: RenderMode::Lambert,
            scene_aabb: None,
            scene_extents: Vec3::ZERO,
            indirect_count: 0,
            scene_clean: false,
            geometry_clean: false,
            shadow_scene_clean: false,
            emissive_scene_clean: false,
            streaming_active: false,
            volume_aabb_ready: false,
            model_only: false,
            lod_pending: false,
            outdoor_factor: 1.0,
        }
    }
}

/// 基础层提供的只读公共描述符集。
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameCoreSets {
    pub frame_uniform_set: Option<DescSet>,
    pub bindless_set: Option<DescSet>,
    pub instance_set: Option<DescSet>,
    pub gbuffer_sampled_set: Option<DescSet>,
    pub cluster_set: Option<DescSet>,
    /// 上帧已就绪的 Hi-Z 深度金字塔采样集（预热期未就绪为 `None`）。
    pub hiz_set: Option<DescSet>,
    /// 硬件光追公共底座就绪后的只读场景集（不支持或关闭为 `None`）。
    pub ray_scene_set: Option<DescSet>,
}

/// 基础层提供的渲染目标句柄（通道按所在 [`super::RenderPassEvent`] 布局契约读写）。
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameCoreTargets {
    pub hdr_image: vk::Image,
    pub hdr_view: vk::ImageView,
    pub ldr_image: vk::Image,
    pub ldr_view: vk::ImageView,
    pub ldr_extent: vk::Extent2D,
    pub swapchain_image: vk::Image,
    pub swapchain_view: vk::ImageView,
    pub depth_image: vk::Image,
    pub depth_view: vk::ImageView,
    /// 上帧就绪 Hi-Z 深度金字塔图像与级数（未就绪为 `vk::Image::null()` / `0`）。
    pub hiz_image: vk::Image,
    pub hiz_levels: u32,
    /// 常驻几何大池顶点/索引缓冲（空场未建池时为 `None`，供阴影深度等几何通道消费）。
    pub mesh_vertex_buffer: Option<BufferHandle>,
    pub mesh_index_buffer: Option<BufferHandle>,
}

/// 特性核心通道向基础主干及下游通道发布的强类型标准产出槽位。
///
/// 特性包即便内部算法开关关闭，也必须在 `prepare` 中写入安全的兜底绑定集
/// （如 1×1 白图 AO 集、恒亮阴影遮罩集），保证基础延迟合成的管线布局恒定零报错。
#[derive(Clone, Copy, Debug, Default)]
pub struct FeatureBlackboardOutputs {
    /// IBL 环境光只读采样集（供延迟合成、透明前向与大气/云层消费）。
    pub ibl_set: Option<DescSet>,
    /// 本帧是否触发天空 IBL 重烘（供 GI 等感知环境变化）。
    pub ibl_baked_this_frame: bool,
    /// 本帧 IBL 重烘是否仅由太阳方向/颜色变动引起（供 GI 协同避免松手后二次重置）。
    pub ibl_bake_sun_only: bool,
    /// 本帧 IBL 重烘对应的太阳变化归一化幅度（`[0.0, 1.0]`）。
    pub ibl_bake_delta: f32,
    /// 写入主帧 UBO 的 IBL 摘要 `(ibl_enabled, ibl_mode, ibl_intensity)`。
    pub ibl_frame_summary: Option<(u32, u32, f32)>,
    /// 阴影级联采样集（供延迟合成、透明前向与体积雾消费）。
    pub shadow_set: Option<DescSet>,
    /// 屏幕空间阴影遮罩集（含关闭态恒亮兜底集，供延迟合成消费）。
    pub shadow_mask_set: Option<DescSet>,
    /// 表面缓存 GI（SCGI）只读采样集（供延迟合成与 SSR 消费）。
    pub scgi_set: Option<DescSet>,
    /// 表面缓存 GI 常驻表只读描述符集（供透明前向单次 O(1) 查表消费）。
    pub gi_set: Option<DescSet>,
    /// 写入主帧 UBO 的 16 字节 SCGI 打包摘要 `[enable, gi_intensity_bits, so_strength_bits, outdoor_factor_bits]`。
    pub gi_frame_summary: Option<[u32; 4]>,
    /// 相机处室外天空开放度（`0.0` = 封闭室内，`1.0` = 开阔室外；供昼夜校色与天气系统消费）。
    pub outdoor_sky_openness: Option<f32>,
    /// 环境光遮蔽（SSAO）采样集（含关闭态 1×1 白图兜底集，供延迟合成与 SSR 消费）。
    pub ssao_set: Option<DescSet>,
    /// 直接局部光 SSAO 接触缝压实强度（0..1，SSAO 关闭时恒 0.0）。
    pub ssao_direct_strength: f32,
    /// 自动曝光只读缓冲集（预留给后处理特性润色与基础呈现出口解耦）。
    pub exposure_set: Option<DescSet>,
    /// Bloom 泛光输出采样集（预留给后处理特性润色与基础呈现出口解耦）。
    pub bloom_set: Option<DescSet>,
}

/// 扩展层黑板槽位承载的轻量只读值（全部为 `Copy`，零堆分配）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExtensionBlackboardValue {
    DescSet(DescSet),
    ImageView {
        image: vk::Image,
        view: vk::ImageView,
    },
    Scalar(f32),
    Vec4([f32; 4]),
}

#[derive(Clone, Copy, Debug)]
struct ExtensionSlotEntry {
    key: &'static str,
    value: ExtensionBlackboardValue,
}

/// 单帧核心初始化载荷：由帧循环在 `prepare` 前一次性填入 [`FrameBlackboard`]。
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameBlackboardInit {
    pub timing: FrameTimingInfo,
    pub camera: FrameCameraInfo,
    pub sun: FrameSunInfo,
    pub scene: FrameSceneInfo,
    pub core_sets: FrameCoreSets,
    pub core_targets: FrameCoreTargets,
}

/// 全局标准帧资源板：跨帧复用内部容量，每帧先由基础层写入核心快照，再由各特性/扩展通道有序发布产出。
#[derive(Debug, Default)]
pub struct FrameBlackboard {
    pub timing: FrameTimingInfo,
    pub camera: FrameCameraInfo,
    pub sun: FrameSunInfo,
    pub scene: FrameSceneInfo,
    pub core_sets: FrameCoreSets,
    pub core_targets: FrameCoreTargets,
    pub feature: FeatureBlackboardOutputs,
    extension_slots: Vec<ExtensionSlotEntry>,
    active_lights: Vec<LightRecord>,
    light_dirty_writes_total: u64,
    dirty_model_slots: Vec<u32>,
    dirty_model_bounds: Vec<[f32; 4]>,
}

impl FrameBlackboard {
    /// 开始新帧：刷新基础层快照、清空特性产出槽与扩展槽（保留 `Vec` 容量，零堆分配）。
    pub fn begin_frame(&mut self, init: FrameBlackboardInit) {
        self.timing = init.timing;
        self.camera = init.camera;
        self.sun = init.sun;
        self.scene = init.scene;
        self.core_sets = init.core_sets;
        self.core_targets = init.core_targets;
        self.feature = FeatureBlackboardOutputs::default();
        self.extension_slots.clear();
        self.active_lights.clear();
        self.light_dirty_writes_total = 0;
        self.dirty_model_slots.clear();
        self.dirty_model_bounds.clear();
    }

    /// 写入本帧活跃局部光源切片与累计变更写次数（复用内部 `Vec` 容量，稳态零堆分配）。
    pub fn set_active_lights<I>(&mut self, dirty_writes_total: u64, lights: I)
    where
        I: IntoIterator<Item = LightRecord>,
    {
        self.light_dirty_writes_total = dirty_writes_total;
        self.active_lights.clear();
        self.active_lights.extend(lights);
    }

    /// 本帧活跃局部光源列表（供 GI 光源重要性采样及未来体积雾/闪电等扩展通道消费）。
    #[must_use]
    pub fn active_lights(&self) -> &[LightRecord] {
        &self.active_lights
    }

    /// 局部光源表自启动以来的累计脏写次数（供 GI 门控感知动态光源变化）。
    #[must_use]
    pub fn light_dirty_writes_total(&self) -> u64 {
        self.light_dirty_writes_total
    }

    /// 写入本帧仅模型矩阵发生变动的实例槽号（供 GI 自发光表增量更新）。
    pub fn set_dirty_model_slots(&mut self, slots: &[u32]) {
        self.dirty_model_slots.clear();
        self.dirty_model_slots.extend_from_slice(slots);
    }

    /// 本帧仅模型矩阵发生变动的实例槽号切片。
    #[must_use]
    pub fn dirty_model_slots(&self) -> &[u32] {
        &self.dirty_model_slots
    }

    /// 写入本帧移动物体新旧两态的世界包围球 `[cx, cy, cz, base_radius]`（供 GI 邻域温和回退）。
    pub fn set_dirty_model_bounds(&mut self, bounds: &[[f32; 4]]) {
        self.dirty_model_bounds.clear();
        self.dirty_model_bounds.extend_from_slice(bounds);
    }

    /// 本帧移动物体新旧两态世界包围球切片。
    #[must_use]
    pub fn dirty_model_bounds(&self) -> &[[f32; 4]] {
        &self.dirty_model_bounds
    }

    /// 发布或覆盖一条扩展层只读槽位（同 `key` 原地覆写，稳态零堆分配）。
    pub fn publish_extension_slot(&mut self, key: &'static str, value: ExtensionBlackboardValue) {
        if let Some(entry) = self.extension_slots.iter_mut().find(|e| e.key == key) {
            entry.value = value;
        } else {
            self.extension_slots
                .push(ExtensionSlotEntry { key, value });
        }
    }

    /// 按键读取任意扩展槽原始值。
    #[must_use]
    pub fn extension_slot(&self, key: &str) -> Option<ExtensionBlackboardValue> {
        self.extension_slots
            .iter()
            .find(|e| e.key == key)
            .map(|e| e.value)
    }

    /// 按键读取扩展发布的描述符集。
    #[must_use]
    pub fn extension_set(&self, key: &str) -> Option<DescSet> {
        match self.extension_slot(key) {
            Some(ExtensionBlackboardValue::DescSet(set)) => Some(set),
            _ => None,
        }
    }

    /// 按键读取扩展发布的标量值。
    #[must_use]
    pub fn extension_scalar(&self, key: &str) -> Option<f32> {
        match self.extension_slot(key) {
            Some(ExtensionBlackboardValue::Scalar(v)) => Some(v),
            _ => None,
        }
    }

    /// 按键读取扩展发布的 `vec4` 参数。
    #[must_use]
    pub fn extension_vec4(&self, key: &str) -> Option<[f32; 4]> {
        match self.extension_slot(key) {
            Some(ExtensionBlackboardValue::Vec4(v)) => Some(v),
            _ => None,
        }
    }

    /// 按键读取扩展发布的图像与视图句柄。
    #[must_use]
    pub fn extension_image(&self, key: &str) -> Option<(vk::Image, vk::ImageView)> {
        match self.extension_slot(key) {
            Some(ExtensionBlackboardValue::ImageView { image, view }) => Some((image, view)),
            _ => None,
        }
    }

    /// 当前帧已发布的扩展槽数量。
    #[must_use]
    pub fn extension_slot_count(&self) -> usize {
        self.extension_slots.len()
    }
}

#[cfg(test)]
mod tests {
    use ash::vk::Handle;

    use super::*;

    #[test]
    fn blackboard_resets_feature_and_extension_slots_while_reusing_capacity() {
        let mut bb = FrameBlackboard::default();
        bb.begin_frame(FrameBlackboardInit {
            timing: FrameTimingInfo {
                slot: 1,
                extent: vk::Extent2D {
                    width: 1280,
                    height: 720,
                },
                time_secs: 3.5,
                dt_secs: 0.016,
            },
            ..FrameBlackboardInit::default()
        });
        bb.feature.outdoor_sky_openness = Some(0.75);
        bb.publish_extension_slot("fog_density", ExtensionBlackboardValue::Scalar(0.25));
        bb.publish_extension_slot("fog_density", ExtensionBlackboardValue::Scalar(0.5));
        bb.publish_extension_slot(
            "wind_vec",
            ExtensionBlackboardValue::Vec4([1.0, 0.0, 2.0, 4.0]),
        );
        bb.publish_extension_slot(
            "rain_depth",
            ExtensionBlackboardValue::ImageView {
                image: vk::Image::from_raw(0x10),
                view: vk::ImageView::from_raw(0x20),
            },
        );

        assert_eq!(bb.extension_slot_count(), 3);
        assert_eq!(bb.extension_scalar("fog_density"), Some(0.5));
        assert_eq!(bb.extension_vec4("wind_vec"), Some([1.0, 0.0, 2.0, 4.0]));
        assert_eq!(
            bb.extension_image("rain_depth"),
            Some((vk::Image::from_raw(0x10), vk::ImageView::from_raw(0x20)))
        );
        assert_eq!(bb.feature.outdoor_sky_openness, Some(0.75));
        let cap_before = bb.extension_slots.capacity();

        // 下一帧清空长度但不释放已预留容量
        bb.begin_frame(FrameBlackboardInit::default());
        assert_eq!(bb.extension_slot_count(), 0);
        assert_eq!(bb.feature.outdoor_sky_openness, None);
        assert_eq!(bb.extension_slots.capacity(), cap_before);
    }
}
