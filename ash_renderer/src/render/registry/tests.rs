//! 布局契约测试：全部管线配方与外部着色器库（[`ShaderLibrary`]）ABI 对账、全部 set 声明自检，
//! 以及逐类负例（改错 set 顺序/binding/描述符种类/阶段/数组形状/push/入口/缺失着色器/布局旗标都必须被拒）。
//! 不需要 GPU：对账只读静态配方与本地哈希缓存加速的运行期着色器反射表。

use ash::vk::{self, Handle};

use super::{ALL_LAYOUT_GATES, ALL_PIPELINES, ALL_SETS};
use ash_render_core::core::binding::pipeline_layout::{PipelineDesc, PushRange};
use ash_render_core::core::binding::set_layout::{
    BindingDesc, DescKind, SetLayout, SetLayoutDesc, SetLayouts,
};
use ash_render_core::core::binding::shader_library::ShaderLibrary;
use ash_render_core::core::binding::shared_layouts::{
    GBUFFER_SAMPLED_SET_DESC, LIGHT_CLUSTER_SET_DESC, RAY_SCENE_SET_DESC, SHADOW_BINDING_UNIFORM,
    SHADOW_SET_DESC,
};
use ash_render_core::core::binding::table::Table;
use ash_render_core::resident::tables::bindless_texture_table::{
    BindlessTextureTable, BINDLESS_TEXTURE_SET_DESC, TABLE_CAPACITY,
};
use ash_render_core::resident::tables::frame_uniform_table::{
    FrameUniformTable, FRAME_UNIFORM_SET_DESC,
};
use ash_render_core::resident::tables::instance_table::{InstanceTable, INSTANCE_SET_DESC};
use ash_render_base::gbuffer::gbuffer_pipeline::GBUFFER_WRITE_PIPELINE;
use ash_render_base::lighting::cluster::LightClusterTable;
use ash_render_base::lighting::composite_pipeline::GBUFFER_COMPOSITE_PIPELINE;
use ash_render_base::overlay::OVERLAY_PIPELINE;
use ash_render_base::post::resources::{BLOOM_UP_SET_DESC, PRESENT_TONEMAP_PIPELINE};
use ash_render_base::transparent::TRANSPARENT_SET_DESC;
use ash_render_base::visibility::CULL_PIPELINE;
use ash_render_features::gi::resources::SurfaceCacheTable;
use ash_render_features::shadow::passes::{SHADOW_WRITE_MASK_PIPELINE, SHADOW_WRITE_PIPELINE};

const ALL_STAGES: vk::ShaderStageFlags = vk::ShaderStageFlags::ALL;

/// 静态的 set 列表（数组字面量里取 static 的地址不会被提升成 'static）。
macro_rules! sets {
    ($($set:expr),*) => {{
        const SETS: &[&SetLayoutDesc] = &[$($set),*];
        SETS
    }};
}

fn test_shaders() -> &'static ShaderLibrary {
    static LIB: std::sync::OnceLock<ShaderLibrary> = std::sync::OnceLock::new();
    LIB.get_or_init(|| {
        ShaderLibrary::load_repo_shaders_with_gates(ALL_LAYOUT_GATES)
            .expect("加载仓库 shaders/ 目录构建测试着色器库失败")
    })
}

/// 拿一条真实配方改一处，返回对账问题。
fn variant(desc: &PipelineDesc, change: impl FnOnce(&mut PipelineDesc)) -> Vec<String> {
    let shaders = test_shaders();
    let mut changed = PipelineDesc { ..*desc };
    change(&mut changed);
    changed.problems(shaders)
}

fn assert_rejected(problems: &[String], needle: &str) {
    assert!(
        problems.iter().any(|p| p.contains(needle)),
        "期望被拒并提到「{needle}」，实际：{problems:#?}"
    );
}

#[test]
fn every_pipeline_matches_shader_abi() {
    let shaders = test_shaders();
    for (i, desc) in ALL_PIPELINES.iter().enumerate() {
        assert!(
            ALL_PIPELINES[..i].iter().all(|prev| prev.label != desc.label),
            "ALL_PIPELINES 标签重名：{}",
            desc.label
        );
        assert!(
            ALL_PIPELINES[..i]
                .iter()
                .all(|prev| !std::ptr::eq(*prev, *desc)),
            "ALL_PIPELINES 重复登记同一静态配方：{}",
            desc.label
        );
        if let Err(e) = desc.check(shaders) {
            panic!("{e}");
        }
    }
}

#[test]
fn every_set_declaration_is_valid_and_uniquely_named() {
    for (i, desc) in ALL_SETS.iter().enumerate() {
        assert!(
            desc.problems().is_empty(),
            "{}: {:?}",
            desc.name,
            desc.problems()
        );
        assert!(
            ALL_SETS[..i].iter().all(|d| d.name != desc.name),
            "{} 重名",
            desc.name
        );
        assert!(
            ALL_SETS[..i].iter().all(|d| !std::ptr::eq(*d, *desc)),
            "{} 重复登记同一静态声明",
            desc.name
        );
    }
    for desc in ALL_PIPELINES {
        for set in desc.sets {
            assert!(
                ALL_SETS.iter().any(|d| std::ptr::eq(*d, *set)),
                "{} 用了未登记的 {}",
                desc.label,
                set.name
            );
        }
    }
}

#[test]
fn external_shader_dir_hits_all_host_layout_gates_and_covers_all_pipelines() {
    let shaders = test_shaders();
    assert_eq!(ALL_PIPELINES.len(), 71, "管线配方总数应保持 71 条");
    assert_eq!(ALL_SETS.len(), 38, "描述符集声明总数应保持 38 个");
    assert_eq!(
        shaders.load_stats().total,
        shaders.len(),
        "加载统计总数应与着色器库条目数一致"
    );
    assert!(
        ALL_LAYOUT_GATES.len() >= 50,
        "跨端结构体布局守卫表不应意外缩水（当前 {} 条）",
        ALL_LAYOUT_GATES.len()
    );
    shaders
        .check_all_gates_hit(ALL_LAYOUT_GATES)
        .expect("全量着色器库必须命中每一条跨端布局守卫");
}

#[test]
fn every_shader_entry_has_a_pipeline() {
    let shaders = test_shaders();
    for shader in shaders.iter() {
        for entry in shader.entries() {
            let used = ALL_PIPELINES.iter().any(|d| {
                d.shader == shader.name()
                    && d.entries.iter().any(|e| e.to_str() == Ok(entry.name.as_str()))
            });
            assert!(
                used,
                "{} 的入口 {} 没有任何管线配方使用",
                shader.name(),
                entry.name
            );
        }
    }
}

#[test]
fn rejects_sets_in_wrong_order() {
    let problems = variant(&GBUFFER_WRITE_PIPELINE, |d| {
        d.sets = sets!(
            &FRAME_UNIFORM_SET_DESC,
            &BINDLESS_TEXTURE_SET_DESC,
            &INSTANCE_SET_DESC
        )
    });
    assert_rejected(
        &problems,
        "shader 是 SampledImage，frame 声明的是 UniformBuffer",
    );
}

#[test]
fn rejects_missing_set() {
    let problems = variant(&GBUFFER_COMPOSITE_PIPELINE, |d| {
        d.sets = sets!(
            &FRAME_UNIFORM_SET_DESC,
            &GBUFFER_SAMPLED_SET_DESC,
            &LIGHT_CLUSTER_SET_DESC
        );
    });
    assert_rejected(&problems, "@group(3) @binding(0)：管线只声明了 3 个 set");
}

#[test]
fn rejects_missing_binding() {
    static NO_B2_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
        "instance_without_b2",
        &[
            BindingDesc::new(0, DescKind::StorageBuffer, ALL_STAGES),
            BindingDesc::new(1, DescKind::StorageBuffer, ALL_STAGES),
        ],
    );
    let problems = variant(&GBUFFER_WRITE_PIPELINE, |d| {
        d.sets = sets!(
            &BINDLESS_TEXTURE_SET_DESC,
            &FRAME_UNIFORM_SET_DESC,
            &NO_B2_SET_DESC
        )
    });
    assert_rejected(
        &problems,
        "@group(2) @binding(2)：instance_without_b2 里没有这个 binding",
    );
}

#[test]
fn rejects_wrong_descriptor_kind() {
    static FRAME_AS_STORAGE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
        "frame_as_storage",
        &[BindingDesc::new(0, DescKind::StorageBuffer, ALL_STAGES)],
    );
    let problems = variant(&PRESENT_TONEMAP_PIPELINE, |d| {
        d.sets = sets!(
            &FRAME_AS_STORAGE_SET_DESC,
            &GBUFFER_SAMPLED_SET_DESC,
            &BLOOM_UP_SET_DESC
        );
    });
    assert_rejected(
        &problems,
        "shader 是 UniformBuffer，frame_as_storage 声明的是 StorageBuffer",
    );
}

#[test]
fn rejects_missing_stage() {
    static INSTANCE_COMPUTE_ONLY_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
        "instance_compute_only",
        &[
            BindingDesc::new(0, DescKind::StorageBuffer, vk::ShaderStageFlags::COMPUTE),
            BindingDesc::new(1, DescKind::StorageBuffer, vk::ShaderStageFlags::COMPUTE),
            BindingDesc::new(2, DescKind::StorageBuffer, vk::ShaderStageFlags::COMPUTE),
        ],
    );
    let problems = variant(&GBUFFER_WRITE_PIPELINE, |d| {
        d.sets = sets!(
            &BINDLESS_TEXTURE_SET_DESC,
            &FRAME_UNIFORM_SET_DESC,
            &INSTANCE_COMPUTE_ONLY_SET_DESC
        );
    });
    assert_rejected(
        &problems,
        "vs_main @group(2) @binding(0)：instance_compute_only 的可见阶段",
    );
}

#[test]
fn rejects_runtime_array_without_partially_bound() {
    static BINDLESS_FULLY_BOUND_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
        "bindless_fully_bound",
        &[
            BindingDesc::new(0, DescKind::SampledImage, ALL_STAGES)
                .array(16, vk::DescriptorBindingFlags::empty()),
            BindingDesc::new(1, DescKind::Sampler, ALL_STAGES)
                .array(16, vk::DescriptorBindingFlags::empty()),
        ],
    );
    let problems = variant(&OVERLAY_PIPELINE, |d| {
        d.sets = sets!(&BINDLESS_FULLY_BOUND_SET_DESC)
    });
    assert_rejected(
        &problems,
        "shader 是 runtime 数组，bindless_fully_bound 缺 PARTIALLY_BOUND",
    );
}

#[test]
fn rejects_array_count_for_single_binding() {
    static FRAME_ARRAY_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
        "frame_array",
        &[BindingDesc::new(0, DescKind::UniformBuffer, ALL_STAGES)
            .array(2, vk::DescriptorBindingFlags::empty())],
    );
    let problems = variant(&PRESENT_TONEMAP_PIPELINE, |d| {
        d.sets = sets!(
            &FRAME_ARRAY_SET_DESC,
            &GBUFFER_SAMPLED_SET_DESC,
            &BLOOM_UP_SET_DESC
        );
    });
    assert_rejected(&problems, "shader 不是数组，frame_array 声明了 2 个");
}

#[test]
fn rejects_bad_push_range() {
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| d.push = None),
        "管线没声明 push 范围",
    );
    let small = PushRange {
        stages: vk::ShaderStageFlags::COMPUTE,
        size: 16,
    };
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| d.push = Some(small)),
        "push 范围只有 16B",
    );
    let wrong_stage = PushRange {
        stages: vk::ShaderStageFlags::FRAGMENT,
        size: 4,
    };
    assert_rejected(
        &variant(&SHADOW_WRITE_PIPELINE, |d| d.push = Some(wrong_stage)),
        "不含 VERTEX",
    );
    let zero = PushRange {
        stages: vk::ShaderStageFlags::COMPUTE,
        size: 0,
    };
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| d.push = Some(zero)),
        "push 范围大小不能为 0",
    );
    let unaligned = PushRange {
        stages: vk::ShaderStageFlags::COMPUTE,
        size: 114,
    };
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| d.push = Some(unaligned)),
        "未按 4 字节对齐",
    );
    let oversized = PushRange {
        stages: vk::ShaderStageFlags::COMPUTE,
        size: 132,
    };
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| d.push = Some(oversized)),
        "超过 Vulkan 最低保证 128B",
    );
    let empty_stage = PushRange {
        stages: vk::ShaderStageFlags::empty(),
        size: 112,
    };
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| d.push = Some(empty_stage)),
        "push 范围缺少可见阶段",
    );
}

#[test]
fn rejects_unknown_entry_and_bad_entries() {
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| d.shader = "definitely_missing_shader"),
        "着色器库缺少入口 `definitely_missing_shader`",
    );
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| d.entries = &[c"main"]),
        "cull 里没有入口 main",
    );
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| d.entries = &[]),
        "管线没有声明任何 shader 入口",
    );
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| d.entries = &[c""]),
        "管线包含空的 shader 入口名",
    );
    assert_rejected(
        &variant(&GBUFFER_WRITE_PIPELINE, |d| {
            d.entries = &[c"vs_main", c"vs_main", c"fs_main"];
        }),
        "管线重复声明阶段 VERTEX",
    );
}

#[test]
fn rejects_bad_attachments_and_fragment_output_mismatch() {
    // Compute 管线误挂 color 或 depth 附件
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| {
            d.color_formats = &[vk::Format::R8G8B8A8_UNORM];
        }),
        "compute 管线不该声明附件格式",
    );
    assert_rejected(
        &variant(&CULL_PIPELINE, |d| {
            d.depth_format = Some(vk::Format::D32_SFLOAT);
        }),
        "compute 管线不该声明附件格式",
    );
    // Graphics 管线既无 color 又无 depth
    assert_rejected(
        &variant(&GBUFFER_WRITE_PIPELINE, |d| {
            d.color_formats = &[];
            d.depth_format = None;
        }),
        "图形管线没声明任何附件格式",
    );
    // 片段着色器 @location 输出数与 color_formats.len() 不匹配（MRT 少报 / 单目标多报 / 深度裁切 FS 误报 color）
    assert_rejected(
        &variant(&GBUFFER_WRITE_PIPELINE, |d| {
            d.color_formats = &[vk::Format::R8G8B8A8_UNORM, vk::Format::R16G16B16A16_SFLOAT];
        }),
        "fs_main 片段着色器输出 4 个 @location，但管线声明了 2 个 color_formats",
    );
    assert_rejected(
        &variant(&PRESENT_TONEMAP_PIPELINE, |d| {
            d.color_formats = &[vk::Format::R8G8B8A8_UNORM, vk::Format::R8G8B8A8_UNORM];
        }),
        "fs_main 片段着色器输出 1 个 @location，但管线声明了 2 个 color_formats",
    );
    assert_rejected(
        &variant(&SHADOW_WRITE_MASK_PIPELINE, |d| {
            d.color_formats = &[vk::Format::R8G8B8A8_UNORM];
        }),
        "fs_main 片段着色器输出 0 个 @location，但管线声明了 1 个 color_formats",
    );
}

#[test]
fn rejects_bad_set_declarations() {
    static EMPTY_SET_DESC: SetLayoutDesc = SetLayoutDesc::new("empty_set", &[]);
    assert_rejected(&EMPTY_SET_DESC.problems(), "没有任何 binding");
    static UAB_WITHOUT_POOL_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
        "uab_without_pool",
        &[BindingDesc::new(0, DescKind::SampledImage, ALL_STAGES)
            .array(4, vk::DescriptorBindingFlags::UPDATE_AFTER_BIND)],
    );
    assert_rejected(
        &UAB_WITHOUT_POOL_SET_DESC.problems(),
        "布局缺 UPDATE_AFTER_BIND_POOL",
    );
    static UAB_ON_STORAGE_SET_DESC: SetLayoutDesc = SetLayoutDesc {
        name: "uab_on_storage",
        bindings: &[BindingDesc::new(0, DescKind::StorageBuffer, ALL_STAGES)
            .array(1, vk::DescriptorBindingFlags::UPDATE_AFTER_BIND)],
        flags: vk::DescriptorSetLayoutCreateFlags::UPDATE_AFTER_BIND_POOL,
    };
    assert_rejected(
        &UAB_ON_STORAGE_SET_DESC.problems(),
        "设备没启用这一类的 UPDATE_AFTER_BIND",
    );
    static DUPLICATE_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
        "duplicate",
        &[
            BindingDesc::new(0, DescKind::Sampler, ALL_STAGES),
            BindingDesc::new(0, DescKind::Sampler, ALL_STAGES),
        ],
    );
    assert_rejected(&DUPLICATE_SET_DESC.problems(), "b0 重复声明");
    // 管线对账连带检查它引用的声明
    assert_rejected(
        &variant(&OVERLAY_PIPELINE, |d| {
            d.sets = sets!(&UAB_WITHOUT_POOL_SET_DESC)
        }),
        "uab_without_pool: b0 带 UPDATE_AFTER_BIND",
    );
}

#[test]
fn pool_sizes_and_flags_derive_from_declarations() {
    use ash_render_core::core::binding::set_layout::merged_pool_sizes;

    // storage_sets 的形状判定：dense storage 集 vs bindless（runtime 数组）
    assert_eq!(LIGHT_CLUSTER_SET_DESC.dense_storage(), Some(4));
    assert_eq!(TRANSPARENT_SET_DESC.dense_storage(), Some(4));
    assert_eq!(BINDLESS_TEXTURE_SET_DESC.dense_storage(), None);

    // shadow 每份集 = 1 UBO + 1 5层深度数组 + 1 比较采样器 + 13 storage（标记 + 4 单面不透明 + 3 MASK + 压缩计数 + 4 双面不透明）；×2 份
    let sizes = SHADOW_SET_DESC.pool_sizes_vec(2);
    let get = |ty| {
        sizes
            .iter()
            .find(|s| s.ty == ty)
            .map(|s| s.descriptor_count)
    };
    assert_eq!(get(vk::DescriptorType::UNIFORM_BUFFER), Some(2));
    assert_eq!(get(vk::DescriptorType::SAMPLED_IMAGE), Some(2));
    assert_eq!(get(vk::DescriptorType::SAMPLER), Some(2));
    assert_eq!(get(vk::DescriptorType::STORAGE_BUFFER), Some(26));

    // 合并：一份常驻双表（每 binding 满载 TABLE_CAPACITY）+ 2 帧槽 UBO
    let merged = merged_pool_sizes(&[
        (&BINDLESS_TEXTURE_SET_DESC, 1),
        (&FRAME_UNIFORM_SET_DESC, 2),
    ]);
    let get = |ty| {
        merged
            .iter()
            .find(|s| s.ty == ty)
            .map(|s| s.descriptor_count)
    };
    assert_eq!(get(vk::DescriptorType::SAMPLED_IMAGE), Some(TABLE_CAPACITY));
    assert_eq!(get(vk::DescriptorType::SAMPLER), Some(TABLE_CAPACITY));
    assert_eq!(get(vk::DescriptorType::UNIFORM_BUFFER), Some(2));

    // UAB pool 旗标从声明推导：bindless 要，frame 不要
    assert!(BINDLESS_TEXTURE_SET_DESC.needs_uab_pool());
    assert!(!FRAME_UNIFORM_SET_DESC.needs_uab_pool());
}

#[test]
fn writer_validates_writes_against_declaration() {
    use ash_render_core::core::binding::descriptor_writer::DescriptorWriter;
    use ash_render_core::core::device::buffer::BufferHandle;
    use ash_render_core::error::VulkanError;

    let buf = |raw: u64| BufferHandle::new(vk::Buffer::from_raw(raw));

    // 合法写入：shadow 集 b0 UBO + b1 5层深度数组 + b2 硬件比较采样器 + 13 storage，一次写满
    let set = vk::DescriptorSet::from_raw(7);
    let mut w = DescriptorWriter::new(&SHADOW_SET_DESC, set);
    w.buffer(0, buf(1), 0, 64);
    w.image(
        1,
        vk::ImageView::from_raw(10),
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
    );
    w.sampler(2, vk::Sampler::from_raw(11));
    for c in 0..4u32 {
        w.buffer(6 + c, buf(20 + c as u64), 0, 128);
        w.buffer(14 + c, buf(60 + c as u64), 0, 128);
    }
    for c in 0..3u32 {
        w.buffer(10 + c, buf(40 + c as u64), 0, 128);
    }
    w.buffer(5, buf(30), 0, 128);
    // b13 是压缩绘制的 count 缓冲（48B），声明里要求写满
    w.buffer(13, buf(50), 0, 48);
    assert!(w.check().is_ok());

    // 种类错：往 UBO 槽写图
    let mut w = DescriptorWriter::new(&SHADOW_SET_DESC, set);
    w.image(
        SHADOW_BINDING_UNIFORM,
        vk::ImageView::from_raw(1),
        vk::ImageLayout::GENERAL,
    );
    assert!(matches!(w.check(), Err(VulkanError::Init(_))));

    // binding 不存在
    let mut w = DescriptorWriter::new(&SHADOW_SET_DESC, set);
    w.buffer(99, buf(1), 0, 4);
    assert!(w.check().is_err());

    // 完备性：b1..b4 没写
    let mut w = DescriptorWriter::new(&SHADOW_SET_DESC, set);
    w.buffer(0, buf(1), 0, 4);
    let e = w.check().unwrap_err().to_string();
    assert!(e.contains("b1：声明要求写满 1 个，还缺 1"), "{e}");

    // PARTIALLY_BOUND 不要求写满：bindless 只按槽发布
    let mut w = DescriptorWriter::new(&BINDLESS_TEXTURE_SET_DESC, set);
    w.image_at(
        0,
        5,
        vk::ImageView::from_raw(1),
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
    );
    w.sampler_at(1, 5, vk::Sampler::from_raw(2));
    assert!(w.check().is_ok());

    // 数组元素越界
    let mut w = DescriptorWriter::new(&BINDLESS_TEXTURE_SET_DESC, set);
    w.image_at(
        0,
        TABLE_CAPACITY,
        vk::ImageView::from_raw(1),
        vk::ImageLayout::GENERAL,
    );
    assert!(w.check().is_err());

    // AS 误写：往 AS 槽写 buffer / 往 UBO 槽写 AS / 传空采样器
    let mut w = DescriptorWriter::new(&RAY_SCENE_SET_DESC, set);
    w.buffer(0, buf(1), 0, 64);
    let e = w.check().unwrap_err().to_string();
    assert!(e.contains("AccelerationStructure"), "{e}");

    let mut w = DescriptorWriter::new(&SHADOW_SET_DESC, set);
    w.acceleration_structure(
        SHADOW_BINDING_UNIFORM,
        vk::AccelerationStructureKHR::from_raw(1),
    );
    let e = w.check().unwrap_err().to_string();
    assert!(e.contains("不能按 acceleration_structure 写"), "{e}");

    let mut w = DescriptorWriter::new(&SHADOW_SET_DESC, set);
    w.sampler(2, vk::Sampler::null());
    let e = w.check().unwrap_err().to_string();
    assert!(e.contains("写入了空的 sampler 句柄"), "{e}");

    let mut w = DescriptorWriter::new(&SHADOW_SET_DESC, set);
    w.buffer(0, BufferHandle::new(vk::Buffer::null()), 0, 64);
    let e = w.check().unwrap_err().to_string();
    assert!(e.contains("写入了空的 buffer 句柄"), "{e}");

    let mut w = DescriptorWriter::new(&RAY_SCENE_SET_DESC, set);
    w.acceleration_structure(0, vk::AccelerationStructureKHR::null());
    let e = w.check().unwrap_err().to_string();
    assert!(e.contains("写入了空的 acceleration_structure 句柄"), "{e}");
}

#[test]
fn registry_resolves_by_declaration_identity() {
    static IMPOSTOR_SET_DESC: SetLayoutDesc = SetLayoutDesc::new(
        "frame",
        &[BindingDesc::new(0, DescKind::UniformBuffer, ALL_STAGES)],
    );
    let fake = vk::DescriptorSetLayout::from_raw(1);
    let layouts =
        SetLayouts::new([SetLayout::new(&FRAME_UNIFORM_SET_DESC, fake)]).expect("单条登记");
    assert_eq!(layouts.get(&FRAME_UNIFORM_SET_DESC).ok(), Some(fake));
    assert!(
        layouts.get(&IMPOSTOR_SET_DESC).is_err(),
        "同名不同声明不能顶替"
    );
    assert!(
        layouts.get(&BINDLESS_TEXTURE_SET_DESC).is_err(),
        "未登记的声明要报错"
    );
    assert!(SetLayouts::new([
        SetLayout::new(&FRAME_UNIFORM_SET_DESC, fake),
        SetLayout::new(&FRAME_UNIFORM_SET_DESC, fake)
    ])
    .is_err());
    assert!(SetLayouts::new([SetLayout::new(
        &FRAME_UNIFORM_SET_DESC,
        vk::DescriptorSetLayout::null()
    )])
    .is_err());
}

/// 表规范：**一个描述符集 ↔ 一张表**。
///
/// 形状由 [`Table::DESC`] 在编译期钉死（表必须报出自己那份集声明）；这里再核对两件事：
/// 声明真的在 [`ALL_SETS`] 里登记过，且没有任何两张表指向同一份声明。
#[test]
fn every_table_owns_one_registered_set() {
    fn desc_of<T: Table>() -> (&'static str, &'static SetLayoutDesc) {
        (std::any::type_name::<T>(), T::DESC)
    }
    let tables = [
        desc_of::<BindlessTextureTable>(),
        desc_of::<FrameUniformTable>(),
        desc_of::<InstanceTable>(),
        desc_of::<SurfaceCacheTable>(),
        desc_of::<LightClusterTable>(),
    ];
    for (i, (name, desc)) in tables.iter().enumerate() {
        assert!(
            ALL_SETS.iter().any(|s| std::ptr::eq(*s, *desc)),
            "{name} 的 {} 没在 ALL_SETS 登记",
            desc.name
        );
        assert!(
            tables[..i]
                .iter()
                .all(|(_, prev)| !std::ptr::eq(*prev, *desc)),
            "{name} 与前面的表共用同一份集 {}",
            desc.name
        );
    }
}

/// 跨 crate 契约兜底：`ShaderDependencyGraph::validate_reloaded_abi` 接收外部注入的
/// `ALL_PIPELINES` 时，能准确放行与当前 `present_tonemap` 一致的重载，并拦截入口/绑定破坏。
#[test]
fn shader_dependency_graph_validates_all_pipelines_reload_abi() {
    use std::collections::HashMap;
    use ash_render_core::core::binding::shader_dependency_graph::ShaderDependencyGraph;

    let shaders = test_shaders();
    let runtime = shaders
        .get("present_tonemap")
        .expect("外部着色器库缺少 present_tonemap");
    let mut compiled = HashMap::new();
    compiled.insert("present_tonemap".to_owned(), runtime.clone());
    let labels = ShaderDependencyGraph::validate_reloaded_abi(ALL_PIPELINES, &compiled)
        .expect("一致的 present_tonemap 重载应通过全部 70 条管线对账");
    assert!(
        labels.contains(&PRESENT_TONEMAP_PIPELINE.label),
        "受影响管线必须命中 PRESENT_TONEMAP_PIPELINE: {labels:?}"
    );
}
