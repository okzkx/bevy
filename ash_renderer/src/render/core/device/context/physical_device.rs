//! 物理设备选型、队列族探测、必需/可选 feature 校验与扩展检查。

use ash::{khr::surface, vk, Instance};
use bevy::log::{debug, info};

use crate::common::error::{Result, VulkanError};

use super::super::ray_tracing_support::{RayTracingCaps, RayTracingSupport};

/// 物理设备选型与能力探测结果，供 `init` 装配逻辑设备。
pub(super) struct SelectedDevice {
    pub(super) physical_device: vk::PhysicalDevice,
    pub(super) queue_family_index: u32,
    pub(super) transfer_queue_family_index: u32,
    pub(super) ray_tracing_support: RayTracingSupport,
    pub(super) budget_enabled: bool,
    pub(super) multi_draw_indirect_supported: bool,
    pub(super) draw_indirect_count_supported: bool,
    pub(super) sampler_anisotropy_supported: bool,
    pub(super) depth_clamp_supported: bool,
    pub(super) depth_bias_clamp_supported: bool,
    pub(super) depth_d32_linear_filter: bool,
    pub(super) depth_d16_supported: bool,
    pub(super) depth_d16_linear_filter: bool,
    pub(super) timeline_semaphore_supported: bool,
    pub(super) dynamic_rendering_supported: bool,
    pub(super) descriptor_indexing_supported: bool,
}

/// 枚举并打分选择最优物理设备（要求 Vulkan 1.3 + graphics/compute/present 同族），
/// 随后检查必需 feature/扩展并收集可选硬件特性。
pub(super) fn select_and_probe(
    instance: &Instance,
    surface_fns: &surface::Instance,
    surface: vk::SurfaceKHR,
) -> Result<SelectedDevice> {
    let (physical_device, queue_family_index) = pick_physical_device(instance, surface_fns, surface)?;

    // ---- transfer 专用队列族：有 TRANSFER、无 GRAPHICS 的独立拷贝引擎 ----
    // 很多桌面 GPU 没有，此时退回图形族；不为它改变上面选定的设备。
    let families =
        unsafe { instance.get_physical_device_queue_family_properties(physical_device) };
    let transfer_queue_family_index = families
        .iter()
        .enumerate()
        .find(|(_, f)| {
            f.queue_flags.contains(vk::QueueFlags::TRANSFER)
                && !f.queue_flags.contains(vk::QueueFlags::GRAPHICS)
        })
        .map(|(i, _)| i as u32)
        .unwrap_or(queue_family_index);

    // ---- Feature 探测 ----
    // 坑：Vulkan 1.2 起 bufferDeviceAddress 位于 Vulkan12Features 内，禁止同时在 pNext
    // 挂 PhysicalDeviceBufferDeviceAddressFeatures（VUID-VkPhysicalDeviceFeatures2-pNext-02830）。
    let mut vk12_query = vk::PhysicalDeviceVulkan12Features::default();
    let mut vk13_query = vk::PhysicalDeviceVulkan13Features::default();
    let mut as_query = vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default();
    let mut rq_query = vk::PhysicalDeviceRayQueryFeaturesKHR::default();
    let mut features2 = vk::PhysicalDeviceFeatures2::default()
        .push_next(&mut vk12_query)
        .push_next(&mut vk13_query)
        .push_next(&mut as_query)
        .push_next(&mut rq_query);
    unsafe { instance.get_physical_device_features2(physical_device, &mut features2) };
    let multi_draw_indirect_supported = features2.features.multi_draw_indirect != 0;
    let draw_indirect_first_instance_supported =
        features2.features.draw_indirect_first_instance != 0;
    let texture_compression_bc_supported = features2.features.texture_compression_bc != 0;
    let sampler_anisotropy_supported = features2.features.sampler_anisotropy != 0;
    let depth_clamp_supported = features2.features.depth_clamp != 0;
    let depth_bias_clamp_supported = features2.features.depth_bias_clamp != 0;
    let draw_indirect_count_supported = vk12_query.draw_indirect_count != 0;

    let (depth_d32_linear_filter, depth_d16_supported, depth_d16_linear_filter) =
        probe_depth_format_features(instance, physical_device);

    // 要用的 feature 不支持就报错退出，不建缺能力的设备
    if vk12_query.timeline_semaphore == 0 || vk13_query.dynamic_rendering == 0 {
        return Err(VulkanError::Init(format!(
            "物理设备 feature 不足：timelineSemaphore 支持={} dynamicRendering 支持={}（1.3 实现必须为 1）",
            vk12_query.timeline_semaphore, vk13_query.dynamic_rendering
        )));
    }
    // bindless 必需的五个位，缺一个就报错退出；不提供传统绑定的回退路径
    let required_di: [(&str, u32); 5] = [
        ("descriptor_indexing", vk12_query.descriptor_indexing),
        (
            "runtime_descriptor_array",
            vk12_query.runtime_descriptor_array,
        ),
        (
            "shader_sampled_image_array_non_uniform_indexing",
            vk12_query.shader_sampled_image_array_non_uniform_indexing,
        ),
        (
            "descriptor_binding_sampled_image_update_after_bind",
            vk12_query.descriptor_binding_sampled_image_update_after_bind,
        ),
        (
            "descriptor_binding_partially_bound",
            vk12_query.descriptor_binding_partially_bound,
        ),
    ];
    if let Some((name, _)) = required_di.iter().find(|(_, v)| *v == 0) {
        return Err(VulkanError::Init(format!(
            "物理设备 descriptor indexing 特性不足：{name} 不支持（bindless 路线无传统回退，该设备不可用）"
        )));
    }
    if !multi_draw_indirect_supported {
        return Err(VulkanError::Init(
            "物理设备 feature 不足：multi_draw_indirect 不支持（indirect 绘制无逐 draw 回退路径，该设备不可用）".into(),
        ));
    }
    if !draw_indirect_first_instance_supported {
        return Err(VulkanError::Init(
            "物理设备 feature 不足：drawIndirectFirstInstance 不支持（实例槽号经 firstInstance 传入，无回退路径，该设备不可用）".into(),
        ));
    }
    if !texture_compression_bc_supported {
        return Err(VulkanError::Init(
            "物理设备 feature 不足：textureCompressionBC 不支持（BCn 贴图上传管线依赖硬件 BC 解码，该设备不可用）".into(),
        ));
    }
    log_descriptor_indexing_support(&vk12_query);

    // ---- 设备扩展探测 ----
    let device_ext_props =
        unsafe { instance.enumerate_device_extension_properties(physical_device) }
            .map_err(|e| VulkanError::Init(format!("枚举设备扩展失败: {e}")))?;
    let has_device_ext = |name: &std::ffi::CStr| {
        device_ext_props.iter().any(|p| {
            let ext = unsafe { std::ffi::CStr::from_ptr(p.extension_name.as_ptr()) };
            ext == name
        })
    };
    if !has_device_ext(ash::khr::swapchain_mutable_format::NAME) {
        return Err(VulkanError::Init(
            "设备不支持 VK_KHR_swapchain_mutable_format——输出编码方案（UNORM 底板 + SRGB view 别名）无法落地，该设备不可用".into(),
        ));
    }
    let budget_enabled = has_device_ext(ash::ext::memory_budget::NAME);
    if !budget_enabled {
        debug!("VK_EXT_memory_budget 设备不支持：显存 budget/usage 读数不可用（监控面板隐藏该行）");
    }

    // ---- 光线求交能力门：三项 feature + 三个扩展齐备才启用 ----
    let ray_tracing_caps = RayTracingCaps {
        buffer_device_address: vk12_query.buffer_device_address != 0,
        acceleration_structure: as_query.acceleration_structure != 0,
        ray_query: rq_query.ray_query != 0,
        ext_acceleration_structure: has_device_ext(ash::khr::acceleration_structure::NAME),
        ext_ray_query: has_device_ext(ash::khr::ray_query::NAME),
        ext_deferred_host_operations: has_device_ext(ash::khr::deferred_host_operations::NAME),
    };
    let ray_tracing_support = RayTracingSupport::resolve(ray_tracing_caps);
    if ray_tracing_support.enabled() {
        info!(
            "硬件光线求交门: 三项 feature(BDA/AS/rayQuery) + 三个扩展齐备 → 启用（VK_KHR_acceleration_structure / ray_query / deferred_host_operations）"
        );
    } else {
        info!(
            "硬件光线求交门: 缺 {} → 不启用（光线求交关：不建设备扩展、不创建加速结构，画面回退为无光线求交基线）",
            ray_tracing_support.missing()
        );
    }

    Ok(SelectedDevice {
        physical_device,
        queue_family_index,
        transfer_queue_family_index,
        ray_tracing_support,
        budget_enabled,
        multi_draw_indirect_supported,
        draw_indirect_count_supported,
        sampler_anisotropy_supported,
        depth_clamp_supported,
        depth_bias_clamp_supported,
        depth_d32_linear_filter,
        depth_d16_supported,
        depth_d16_linear_filter,
        timeline_semaphore_supported: vk12_query.timeline_semaphore != 0,
        dynamic_rendering_supported: vk13_query.dynamic_rendering != 0,
        descriptor_indexing_supported: vk12_query.descriptor_indexing != 0,
    })
}

fn pick_physical_device(
    instance: &Instance,
    surface_fns: &surface::Instance,
    surface: vk::SurfaceKHR,
) -> Result<(vk::PhysicalDevice, u32)> {
    let physical_devices = unsafe { instance.enumerate_physical_devices() }
        .map_err(|e| VulkanError::Init(format!("枚举物理设备失败: {e}")))?;
    let mut best: Option<(u32, u32, vk::PhysicalDevice)> = None;
    for pd in physical_devices {
        let props = unsafe { instance.get_physical_device_properties(pd) };
        if props.api_version < vk::API_VERSION_1_3 {
            let name = unsafe { std::ffi::CStr::from_ptr(props.device_name.as_ptr()) }
                .to_string_lossy();
            info!(
                "跳过物理设备 {name}：报 API v{}.{}.{}，低于本项目 1.3 基线",
                vk::api_version_major(props.api_version),
                vk::api_version_minor(props.api_version),
                vk::api_version_patch(props.api_version),
            );
            continue;
        }
        let families = unsafe { instance.get_physical_device_queue_family_properties(pd) };
        let Some(family) = families
            .iter()
            .enumerate()
            .find(|(i, f)| {
                f.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                    && f.queue_flags.contains(vk::QueueFlags::COMPUTE)
                    && unsafe {
                        surface_fns.get_physical_device_surface_support(pd, *i as u32, surface)
                    }
                    .unwrap_or(false)
            })
            .map(|(i, _)| i as u32)
        else {
            continue;
        };
        let score = match props.device_type {
            vk::PhysicalDeviceType::DISCRETE_GPU => 1000,
            vk::PhysicalDeviceType::INTEGRATED_GPU => 100,
            _ => 1,
        };
        if best.is_none_or(|(s, _, _)| score > s) {
            best = Some((score, family, pd));
        }
    }
    best.map(|(_, family, pd)| (pd, family)).ok_or_else(|| {
        VulkanError::Init(
            "没有报支持 Vulkan 1.3 且 graphics+present+compute 同支持的物理设备".into(),
        )
    })
}

fn probe_depth_format_features(
    instance: &Instance,
    physical_device: vk::PhysicalDevice,
) -> (bool, bool, bool) {
    let d32 = unsafe {
        instance.get_physical_device_format_properties(physical_device, vk::Format::D32_SFLOAT)
    }
    .optimal_tiling_features;
    let d16 = unsafe {
        instance.get_physical_device_format_properties(physical_device, vk::Format::D16_UNORM)
    }
    .optimal_tiling_features;
    let d32_linear = d32.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR);
    let d16_supported = d16.contains(
        vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT | vk::FormatFeatureFlags::SAMPLED_IMAGE,
    );
    let d16_linear =
        d16_supported && d16.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR);
    (d32_linear, d16_supported, d16_linear)
}

fn log_descriptor_indexing_support(vk12: &vk::PhysicalDeviceVulkan12Features<'_>) {
    let di_all: [(&str, u32); 20] = [
        (
            "inAttArrDynIdx",
            vk12.shader_input_attachment_array_dynamic_indexing,
        ),
        (
            "uniTexelArrDynIdx",
            vk12.shader_uniform_texel_buffer_array_dynamic_indexing,
        ),
        (
            "stoTexelArrDynIdx",
            vk12.shader_storage_texel_buffer_array_dynamic_indexing,
        ),
        (
            "uniBufArrNonUni",
            vk12.shader_uniform_buffer_array_non_uniform_indexing,
        ),
        (
            "smpImgArrNonUni",
            vk12.shader_sampled_image_array_non_uniform_indexing,
        ),
        (
            "stoBufArrNonUni",
            vk12.shader_storage_buffer_array_non_uniform_indexing,
        ),
        (
            "stoImgArrNonUni",
            vk12.shader_storage_image_array_non_uniform_indexing,
        ),
        (
            "inAttArrNonUni",
            vk12.shader_input_attachment_array_non_uniform_indexing,
        ),
        (
            "uniTexelArrNonUni",
            vk12.shader_uniform_texel_buffer_array_non_uniform_indexing,
        ),
        (
            "stoTexelArrNonUni",
            vk12.shader_storage_texel_buffer_array_non_uniform_indexing,
        ),
        (
            "uniBufUAB",
            vk12.descriptor_binding_uniform_buffer_update_after_bind,
        ),
        (
            "smpImgUAB",
            vk12.descriptor_binding_sampled_image_update_after_bind,
        ),
        (
            "stoImgUAB",
            vk12.descriptor_binding_storage_image_update_after_bind,
        ),
        (
            "stoBufUAB",
            vk12.descriptor_binding_storage_buffer_update_after_bind,
        ),
        (
            "uniTexelUAB",
            vk12.descriptor_binding_uniform_texel_buffer_update_after_bind,
        ),
        (
            "stoTexelUAB",
            vk12.descriptor_binding_storage_texel_buffer_update_after_bind,
        ),
        (
            "updUnusedPending",
            vk12.descriptor_binding_update_unused_while_pending,
        ),
        ("partiallyBound", vk12.descriptor_binding_partially_bound),
        (
            "varDescCount",
            vk12.descriptor_binding_variable_descriptor_count,
        ),
        ("runtimeDescArray", vk12.runtime_descriptor_array),
    ];
    info!(
        "descriptor indexing 分位支持(20/20): {}",
        di_all
            .iter()
            .map(|(n, v)| format!("{n}={}", *v != 0))
            .collect::<Vec<_>>()
            .join(" ")
    );
}
