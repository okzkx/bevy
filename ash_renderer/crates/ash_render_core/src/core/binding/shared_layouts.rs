//! 跨渲染通道共享的描述符集布局声明与附件格式真源（底座契约）。
//!
//! 基础层与特性层通道之间互相引用的描述符集布局统一沉淀在此，使各通道包仅向下依赖底座，
//! 彼此零横向依赖，为 `ash_render_base` / `ash_render_features` / `ash_render_extensions`
//! 编译期硬隔离与并行编译提供唯一契约源。

use ash::vk;

use super::set_layout::{stages, BindingDesc, DescKind, SetLayoutDesc};

const CS: vk::ShaderStageFlags = vk::ShaderStageFlags::COMPUTE;
const FS: vk::ShaderStageFlags = vk::ShaderStageFlags::FRAGMENT;
const VS: vk::ShaderStageFlags = vk::ShaderStageFlags::VERTEX;
const FS_CS: vk::ShaderStageFlags = stages(&[FS, CS]);
const VS_FS_CS: vk::ShaderStageFlags = stages(&[VS, FS, CS]);

/// 最终 LDR 显示域附件格式（供后处理 SMAA/ToneMap 与 GI 调试视图共享）。
pub const LDR_FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;

/// G-buffer 采样集：六张附件视图 + 一个共享采样器，片元与 compute 阶段读。
pub static GBUFFER_SAMPLED_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "gbuffer_sampled",
    &[
        BindingDesc::new(0, DescKind::SampledImage, FS_CS),
        BindingDesc::new(1, DescKind::SampledImage, FS_CS),
        BindingDesc::new(2, DescKind::SampledImage, FS_CS),
        BindingDesc::new(3, DescKind::SampledImage, FS_CS),
        BindingDesc::new(5, DescKind::SampledImage, FS_CS),
        BindingDesc::new(6, DescKind::SampledImage, FS_CS),
        BindingDesc::new(4, DescKind::Sampler, FS_CS),
    ],
);

/// 光源分簇集：b0 均匀数据 / b1 光源常驻表 / b2 每格列表 / b3 每格计数。
pub static LIGHT_CLUSTER_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "light_clusters",
    &[
        BindingDesc::new(0, DescKind::StorageBuffer, FS_CS),
        BindingDesc::new(1, DescKind::StorageBuffer, FS_CS),
        BindingDesc::new(2, DescKind::StorageBuffer, FS_CS),
        BindingDesc::new(3, DescKind::StorageBuffer, FS_CS),
    ],
);

/// 场景求交描述符集（分辨率无关）：b0 TLAS / b1 顶点池 / b2 索引池（compute + fragment 共享）。
pub static RAY_SCENE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ray_scene",
    &[
        BindingDesc::new(0, DescKind::AccelerationStructure, FS_CS),
        BindingDesc::new(1, DescKind::StorageBuffer, FS_CS),
        BindingDesc::new(2, DescKind::StorageBuffer, FS_CS),
    ],
);

/// 合成/透明前向/GI 读的 IBL 集：b0 预滤波 cube / b1 采样器 / b2 DFG LUT / b3 SH / b4 GlobalProbe。
pub static IBL_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ibl",
    &[
        BindingDesc::new(0, DescKind::SampledImage, FS_CS),
        BindingDesc::new(1, DescKind::Sampler, FS_CS),
        BindingDesc::new(2, DescKind::SampledImage, FS),
        BindingDesc::new(3, DescKind::StorageBuffer, FS_CS),
        BindingDesc::new(4, DescKind::StorageBuffer, FS_CS),
    ],
);

pub const SHADOW_BINDING_UNIFORM: u32 = 0;
/// 5 层深度数组采样视图（`texture_depth_2d_array`）。
pub const SHADOW_BINDING_MAP_ARRAY: u32 = 1;
/// 硬件深度比较采样器（`sampler_comparison`，`CompareOp::GREATER_OR_EQUAL`）。
pub const SHADOW_BINDING_CMP_SAMPLER: u32 = 2;
pub const SHADOW_BINDING_MARK0: u32 = 5;
pub const SHADOW_BINDING_CMD0: u32 = 6;
/// MASK 行命令环（b10..b12，仅覆盖 c0..c2）。
pub const SHADOW_BINDING_MASK_CMD0: u32 = 10;
/// 压缩计数（b13）：12×u32，单面不透明 c0..3 + 双面不透明 c0..3 + MASK c0..2 + 预留。
pub const SHADOW_BINDING_COUNTS: u32 = 13;
/// 双面不透明命令环（b14..b17，覆盖全 4 级 c0..c3，绑定无背面剔除深度管线）。
pub const SHADOW_BINDING_DOUBLE_SIDED_CMD0: u32 = 14;

/// shadow 集：b0 UBO / b1 5 层深度数组 / b2 硬件比较采样器 / b5 DEVICE_LOCAL 标记 /
/// b6..b9 单面不透明命令环 / b10..b12 MASK 命令环 / b13 压缩计数 / b14..b17 双面不透明命令环。
pub static SHADOW_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "shadow",
    &[
        BindingDesc::new(SHADOW_BINDING_UNIFORM, DescKind::UniformBuffer, VS_FS_CS),
        BindingDesc::new(SHADOW_BINDING_MAP_ARRAY, DescKind::SampledImage, FS_CS),
        BindingDesc::new(SHADOW_BINDING_CMP_SAMPLER, DescKind::Sampler, FS_CS),
        BindingDesc::new(SHADOW_BINDING_MARK0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 1, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 2, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_CMD0 + 3, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0 + 1, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_MASK_CMD0 + 2, DescKind::StorageBuffer, CS),
        BindingDesc::new(SHADOW_BINDING_COUNTS, DescKind::StorageBuffer, CS),
        BindingDesc::new(
            SHADOW_BINDING_DOUBLE_SIDED_CMD0,
            DescKind::StorageBuffer,
            CS,
        ),
        BindingDesc::new(
            SHADOW_BINDING_DOUBLE_SIDED_CMD0 + 1,
            DescKind::StorageBuffer,
            CS,
        ),
        BindingDesc::new(
            SHADOW_BINDING_DOUBLE_SIDED_CMD0 + 2,
            DescKind::StorageBuffer,
            CS,
        ),
        BindingDesc::new(
            SHADOW_BINDING_DOUBLE_SIDED_CMD0 + 3,
            DescKind::StorageBuffer,
            CS,
        ),
    ],
);

/// 屏幕阴影遮罩采样集（供 `shadow_denoise` set2 与 `gbuffer_composite` set7 共用）。
pub static SHADOW_MASK_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "shadow_mask",
    &[BindingDesc::new(0, DescKind::SampledImage, FS)],
);

/// 合成 pass 与 GI 调试视图共享的 SCGI 采样集：
/// b0 = 全分辨率辐照度，b1 = 全分辨率 9-tap 几何平法线，b2 = 全分辨率逐像素天空开放度（片元读）。
pub static SCGI_SAMPLE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "scgi_sample",
    &[
        BindingDesc::new(0, DescKind::SampledImage, FS),
        BindingDesc::new(1, DescKind::SampledImage, FS),
        BindingDesc::new(2, DescKind::SampledImage, FS),
    ],
);

/// GI 常驻表描述符集（底座共享声明，供 GI 通道与透明前向只读 O(1) 查表共用）：
/// b0..b20 覆盖 cell 双表、patch 几何/辐照度/统计/反向指针、ring/计数/UBO、光源/自发光/bounce、
/// 滤波表、分块计划表、增量脏球、紧凑活跃表、Indirect 参数与自发光功率 CDF。
pub static GI_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "gi",
    &[
        BindingDesc::new(0, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(1, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(2, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(3, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(4, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(5, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(6, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(7, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(8, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(9, DescKind::UniformBuffer, VS_FS_CS),
        BindingDesc::new(10, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(11, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(12, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(13, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(14, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(15, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(16, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(17, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(18, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(19, DescKind::StorageBuffer, VS_FS_CS),
        BindingDesc::new(20, DescKind::StorageBuffer, VS_FS_CS),
    ],
);

/// 合成 pass 侧 SSAO 采样集：b0 = 全分辨率 AO（关档绑 1×1 白 dummy）。
pub static SSAO_SAMPLE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
    "ssao_sample",
    &[BindingDesc::new(0, DescKind::SampledImage, FS)],
);
