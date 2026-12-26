//! 独立渲染通道的整帧有序注入点（[`RenderPassEvent`]）。
//!
//! 每个变体的声明顺序严格对应整帧 GPU 录制顺序；任何挂入某注入点的 [`super::RenderPass`]
//! 都必须遵守该点位的进出附件布局契约，并在退出前闭合全部动态渲染。

/// 整帧录制主干上的有序注入点（下标恒等于执行顺序 `0..COUNT`）。
#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RenderPassEvent {
    /// ① 帧首进场屏障之后、基础层光追与可见性计算之前（例：天空 IBL 环境贴图烘焙）。
    PreCompute = 0,
    /// ② 基础层视锥/遮挡/LOD/Indirect 计算之后、分簇与透明收集之前（例：消费阴影视锥标记的阴影命令组装）。
    AfterVisibility = 1,
    /// ③ 前置计算全部结束之后、④ 几何 G-buffer 之前（例：CSM 多级联深度光栅化）。
    ShadowDepth = 2,
    /// ④ G-buffer 写完并转 `SHADER_READ_ONLY` 之后、⑤ 屏幕前光照之前（例：地表湿润/积雪等表面修饰）。
    AfterGBuffer = 3,
    /// ⑤ 屏幕前光照阶段，位于 `AfterGBuffer` 与 ⑥ 主延迟光照合成之间（例：SCGI、SSAO、屏幕阴影遮罩）。
    PreLighting = 4,
    /// ⑥ 主延迟光照合成写完 HDR 之后（例：SSR 屏幕空间反射原地合成到 HDR）。
    AfterComposite = 5,
    /// ⑥ 主着色与反射之后、⑦ 透明前向之前（例：大气透视、体积雾、夜空星空、2D/3D 云层）。
    PostOpaqueAtmosphere = 6,
    /// ⑦ 透明前向写完 HDR 且主深度归还只读之后、HDR 转只读前（例：太阳光晕、雨雪粒子、闪电、彩虹）。
    PostTransparent = 7,
    /// ⑧ Hi-Z 深度归约之后、HDR 已转 `SHADER_READ_ONLY`、⑨ Tonemap 之前（例：自动曝光、Bloom 泛光）。
    BeforePostLdr = 8,
    /// ⑨ 后处理写完 LDR 并转 `SHADER_READ_ONLY` 之后、⑩ 呈现出口 neighborhood/调试叠层/UI 之前
    /// （例：GI 辐照度调试叠加、显示域风格化滤镜、镜头雨滴、暗视觉）。
    AfterPostLdr = 9,
}

impl RenderPassEvent {
    /// 注入点总数。
    pub const COUNT: usize = 10;

    /// 严格按整帧 GPU 录制先后排列的全部注入点。
    pub const ALL: [Self; Self::COUNT] = [
        Self::PreCompute,
        Self::AfterVisibility,
        Self::ShadowDepth,
        Self::AfterGBuffer,
        Self::PreLighting,
        Self::AfterComposite,
        Self::PostOpaqueAtmosphere,
        Self::PostTransparent,
        Self::BeforePostLdr,
        Self::AfterPostLdr,
    ];

    /// 兼容旧称呼：显示域后注入点等价于 [`Self::AfterPostLdr`]。
    pub const POST_TONEMAP: Self = Self::AfterPostLdr;

    /// 固定数组下标（`0..COUNT`）。
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// 供调试总览、追踪与日志展示的中文名称。
    #[must_use]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::PreCompute => "前置计算（PreCompute）",
            Self::AfterVisibility => "可见性后计算（AfterVisibility）",
            Self::ShadowDepth => "阴影深度（ShadowDepth）",
            Self::AfterGBuffer => "几何后表面修饰（AfterGBuffer）",
            Self::PreLighting => "屏幕前光照（PreLighting）",
            Self::AfterComposite => "主着色合成后（AfterComposite）",
            Self::PostOpaqueAtmosphere => "不透明后大气（PostOpaqueAtmosphere）",
            Self::PostTransparent => "透明前向后（PostTransparent）",
            Self::BeforePostLdr => "后处理前 HDR（BeforePostLdr）",
            Self::AfterPostLdr => "显示域后（AfterPostLdr）",
        }
    }

    /// 本注入点进入与离开时必须维持的核心附件图像布局契约说明。
    #[must_use]
    pub const fn layout_contract(self) -> &'static str {
        match self {
            Self::PreCompute => "进/出：交换链与 HDR/G-buffer 处于写入布局，主深度处于 DEPTH_STENCIL_ATTACHMENT；仅执行离屏计算或环境烘焙",
            Self::AfterVisibility => "进/出：基础层可见性环（视锥/阴影标记/LOD/Indirect）已写入并有 compute 屏障，核心颜色/深度布局不变",
            Self::ShadowDepth => "进/出：仅读写各模块私有阴影深度目标，离开前须将阴影深度转为 SHADER_READ_ONLY，核心附件布局不变",
            Self::AfterGBuffer => "进/出：G-buffer×4 为 SHADER_READ_ONLY、主深度为 DEPTH_STENCIL_READ_ONLY；HDR 为 COLOR_ATTACHMENT；离开须还原一致",
            Self::PreLighting => "进/出：G-buffer×4 为 SHADER_READ_ONLY、主深度为 DEPTH_STENCIL_READ_ONLY；HDR 为 COLOR_ATTACHMENT；仅产出屏幕前光照供合成采样",
            Self::AfterComposite => "进/出：HDR 为 COLOR_ATTACHMENT（已写入不透明主着色）；G-buffer×4 为 SHADER_READ_ONLY、主深度为 DEPTH_STENCIL_READ_ONLY",
            Self::PostOpaqueAtmosphere => "进/出：HDR 为 COLOR_ATTACHMENT（含主着色与 SSR）；G-buffer×4 为 SHADER_READ_ONLY、主深度为 DEPTH_STENCIL_READ_ONLY",
            Self::PostTransparent => "进/出：HDR 为 COLOR_ATTACHMENT（含透明前向）；主深度已归还 DEPTH_STENCIL_READ_ONLY",
            Self::BeforePostLdr => "进/出：HDR 与 G-buffer×4 为 SHADER_READ_ONLY、主深度为 DEPTH_STENCIL_READ_ONLY；本帧 Hi-Z 已归约就绪（黑板 hiz_set 仍指向 prev_slot）",
            Self::AfterPostLdr => "进/出：LDR、HDR 与 G-buffer×4 为 SHADER_READ_ONLY、主深度为 DEPTH_STENCIL_READ_ONLY；交换链为 COLOR_ATTACHMENT",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_strictly_ordered_and_contiguous() {
        assert_eq!(RenderPassEvent::ALL.len(), RenderPassEvent::COUNT);
        for (i, event) in RenderPassEvent::ALL.iter().enumerate() {
            assert_eq!(event.index(), i, "{event:?} 下标必须与 ALL 顺序严格一致");
            assert!(!event.label_zh().is_empty());
            assert!(!event.layout_contract().is_empty());
        }
        assert!(RenderPassEvent::ALL.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(RenderPassEvent::POST_TONEMAP, RenderPassEvent::AfterPostLdr);
    }
}
