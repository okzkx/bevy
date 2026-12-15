//! `Context` 初始化编排：实例/表面 → 物理设备选型 → 逻辑设备与队列装配。

use ash::{ext::debug_utils, vk};
use bevy::log::info;

use crate::common::error::{Result, VulkanError};

use super::super::buffer::MemoryContract;
use super::super::ray_tracing_support::RayTracingProperties;
use super::instance::create_instance_and_surface;
use super::physical_device::select_and_probe;
use super::Context;

impl Context {
    /// 依次建好全部进程级对象；任一步失败返回错误，已建成的由回滚护栏反序销毁。
    pub fn new(wrapper: &bevy::window::RawHandleWrapper) -> Result<Self> {
        let mut inst = create_instance_and_surface(wrapper)?;
        let dev = select_and_probe(&inst.instance, &inst.surface_fns, inst.surface)?;
        let ray_tracing_enabled = dev.ray_tracing_support.enabled();

        let mut vulkan12 = vk::PhysicalDeviceVulkan12Features::default()
            .timeline_semaphore(true)
            .descriptor_indexing(true)
            .runtime_descriptor_array(true)
            .shader_sampled_image_array_non_uniform_indexing(true)
            .descriptor_binding_sampled_image_update_after_bind(true)
            .descriptor_binding_partially_bound(true)
            .draw_indirect_count(dev.draw_indirect_count_supported)
            .buffer_device_address(ray_tracing_enabled);
        let mut vulkan13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true);
        let mut as_features = vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default()
            .acceleration_structure(ray_tracing_enabled);
        let mut rq_features =
            vk::PhysicalDeviceRayQueryFeaturesKHR::default().ray_query(ray_tracing_enabled);
        let base_features = vk::PhysicalDeviceFeatures::default()
            .multi_draw_indirect(true)
            .draw_indirect_first_instance(true)
            .texture_compression_bc(true)
            .sampler_anisotropy(dev.sampler_anisotropy_supported)
            .depth_clamp(dev.depth_clamp_supported)
            .depth_bias_clamp(dev.depth_bias_clamp_supported);

        let queue_priority = [1.0f32];
        let mut queue_infos = vec![vk::DeviceQueueCreateInfo::default()
            .queue_family_index(dev.queue_family_index)
            .queue_priorities(&queue_priority)];
        if dev.transfer_queue_family_index != dev.queue_family_index {
            queue_infos.push(
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(dev.transfer_queue_family_index)
                    .queue_priorities(&queue_priority),
            );
        }

        let mut dev_exts = vec![
            ash::khr::swapchain::NAME.as_ptr(),
            ash::khr::swapchain_mutable_format::NAME.as_ptr(),
        ];
        if dev.budget_enabled {
            dev_exts.push(ash::ext::memory_budget::NAME.as_ptr());
        }
        if ray_tracing_enabled {
            dev_exts.push(ash::khr::acceleration_structure::NAME.as_ptr());
            dev_exts.push(ash::khr::ray_query::NAME.as_ptr());
            // AS 扩展的 vk.xml depends 项：漏启用它 VK_KHR_acceleration_structure 不合法
            dev_exts.push(ash::khr::deferred_host_operations::NAME.as_ptr());
        }

        let mut device_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_infos)
            .enabled_extension_names(&dev_exts)
            .enabled_features(&base_features)
            .push_next(&mut vulkan12)
            .push_next(&mut vulkan13);
        if ray_tracing_enabled {
            device_info = device_info
                .push_next(&mut as_features)
                .push_next(&mut rq_features);
        }

        let device = unsafe { inst.instance.create_device(dev.physical_device, &device_info, None) }
            .map_err(|e| VulkanError::Init(format!("vkCreateDevice 失败: {e}")))?;
        inst.guard.device = Some(device.clone());
        let queue = unsafe { device.get_device_queue(dev.queue_family_index, 0) };
        let transfer_queue = if dev.transfer_queue_family_index == dev.queue_family_index {
            queue
        } else {
            unsafe { device.get_device_queue(dev.transfer_queue_family_index, 0) }
        };

        let dev_props = unsafe { inst.instance.get_physical_device_properties(dev.physical_device) };
        let ray_tracing_properties = if ray_tracing_enabled {
            let mut props = vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default();
            let mut properties2 = vk::PhysicalDeviceProperties2::default().push_next(&mut props);
            unsafe {
                inst.instance
                    .get_physical_device_properties2(dev.physical_device, &mut properties2)
            };
            let owned = RayTracingProperties::from_vk(&props);
            info!(
                "加速结构属性: maxInstanceCount {} maxPrimitiveCount {} maxGeometryCount {} minScratchOffsetAlignment {}B",
                owned.max_instance_count,
                owned.max_primitive_count,
                owned.max_geometry_count,
                owned.min_acceleration_structure_scratch_offset_alignment,
            );
            Some(owned)
        } else {
            None
        };

        let max_sampler_anisotropy = if dev.sampler_anisotropy_supported {
            dev_props.limits.max_sampler_anisotropy.max(1.0)
        } else {
            1.0
        };
        let dev_name =
            unsafe { std::ffi::CStr::from_ptr(dev_props.device_name.as_ptr()).to_string_lossy() };
        let transfer_note = if dev.transfer_queue_family_index == dev.queue_family_index {
            "与 graphics 同族（无专用 transfer 族，合批退回）"
        } else {
            "专用 transfer 族（无 GRAPHICS）"
        };
        let memory_contract = unsafe { MemoryContract::new(&inst.instance, dev.physical_device) };
        info!(
            "[startup] Vulkan 进程级上下文就绪: API v{}.{}.{}  设备 {dev_name} ({:?})  图形队列族 {}（GRAPHICS+COMPUTE+PRESENT 同族）  transfer: 族 {}（{transfer_note}）  features[支持→已启用]: timelineSemaphore {}→on  dynamicRendering {}→on  descriptorIndexing+4 位 {}→on  multiDrawIndirect {}→on  maxDrawIndirectCount {}  drawIndirectCount {}→{}  swapchain_mutable_format on  synchronization2 off（屏障走传统形状）  验证层 {}",
            vk::api_version_major(dev_props.api_version),
            vk::api_version_minor(dev_props.api_version),
            vk::api_version_patch(dev_props.api_version),
            dev_props.device_type,
            dev.queue_family_index,
            dev.transfer_queue_family_index,
            dev.timeline_semaphore_supported,
            dev.dynamic_rendering_supported,
            dev.descriptor_indexing_supported,
            dev.multi_draw_indirect_supported,
            dev_props.limits.max_draw_indirect_count,
            dev.draw_indirect_count_supported,
            if dev.draw_indirect_count_supported { "on" } else { "off（shadow 走全量命令回退）" },
            if inst.validation { "on" } else { "未找到" },
        );
        info!(
            "采样器各向异性: feature 支持 {} → 生效上限 {}×（材质采样器目标 8×，最近邻过滤保持关闭）；阴影硬件特性: depthClamp={} depthBiasClamp={} D32_LINEAR={} D16_SUP={} D16_LINEAR={}",
            dev.sampler_anisotropy_supported,
            max_sampler_anisotropy,
            dev.depth_clamp_supported,
            dev.depth_bias_clamp_supported,
            dev.depth_d32_linear_filter,
            dev.depth_d16_supported,
            dev.depth_d16_linear_filter,
        );

        let debug_device = inst
            .has_debug_utils
            .then(|| debug_utils::Device::new(&inst.instance, &device));
        let context = Self {
            entry: inst.entry,
            instance: inst.instance,
            surface_fns: inst.surface_fns,
            surface: inst.surface,
            debug: inst.debug,
            physical_device: dev.physical_device,
            device,
            queue_family_index: dev.queue_family_index,
            queue,
            transfer_queue_family_index: dev.transfer_queue_family_index,
            transfer_queue,
            memory_contract,
            debug_device,
            budget_enabled: dev.budget_enabled,
            max_sampler_anisotropy,
            ray_tracing_support: dev.ray_tracing_support,
            ray_tracing_properties,
            draw_indirect_count_supported: dev.draw_indirect_count_supported,
            depth_clamp_supported: dev.depth_clamp_supported,
            depth_bias_clamp_supported: dev.depth_bias_clamp_supported,
            depth_d32_linear_filter: dev.depth_d32_linear_filter,
            depth_d16_supported: dev.depth_d16_supported,
            depth_d16_linear_filter: dev.depth_d16_linear_filter,
        };
        inst.guard.committed = true;
        Ok(context)
    }
}
