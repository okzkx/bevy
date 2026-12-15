//! 进程级 Vulkan 上下文：Entry → Instance（+验证层）→ Win32 Surface → PhysicalDevice →
//! Device → 图形队列 + transfer 队列。
//!
//! 只管进程级对象和窗口 Surface；Swapchain 在 `swapchain` 模块，帧级命令缓冲、fence、
//! 信号量在 `frame::frame_pool`。各字段释义与生命周期分层见
//! `.agents/docs/开发步骤/2-宿主壳/材料/VulkanContext字段释义：从Entry到Swapchain.md` §12。
//!
//! 拆分：本文件放 `Context` 结构、访问器与 `Drop`；`instance` 管实例/调试扩展/Win32 Surface，
//! `physical_device` 管物理设备选型与特性探测，`init` 管逻辑设备与队列装配，`debug` 管验证回调。

mod debug;
mod init;
mod instance;
mod physical_device;

use ash::{ext::debug_utils, khr::surface, vk, Device, Entry, Instance};

use super::buffer::{BufferHandle, MemoryContract};
use super::ray_tracing_support::{RayTracingProperties, RayTracingSupport};

/// 一个内存堆的显存预算读数。
#[derive(Clone, Copy, Debug)]
pub struct HeapBudgetReading {
    /// 是否显存堆（DEVICE_LOCAL）；`false` 是系统内存堆。
    pub device_local: bool,
    /// 堆可用预算（字节）；驱动会留余量，小于堆的真实容量。
    pub budget: u64,
    /// 堆当前用量（字节）。坑：这是整堆的系统级用量，含其他进程，不是本进程占用。
    pub usage: u64,
}

/// CPU 领先 GPU 的最大帧数：第 N 帧要等第 N-2 帧的资源空出来才能重录。所有按帧槽
/// 轮转的资源（命令缓冲、UBO、各种环）都按它分配份数。
pub const MAX_FRAMES_IN_FLIGHT: usize = 2;

/// 进程级 Vulkan 上下文。ash 的 Instance/Device 没有自动 Drop，由本类型的 `Drop` 手动销毁。
#[derive(bevy::prelude::Resource)]
pub struct Context {
    /// 坑：持有 vulkan-1.dll 的加载句柄，提前丢掉会卸载 DLL。字段本身不被读，只为保活。
    #[expect(dead_code, reason = "entry 仅作生命周期锚：Library 在即 Vulkan 可用")]
    entry: Entry,
    pub instance: Instance,
    pub surface_fns: surface::Instance,
    pub surface: vk::SurfaceKHR,
    debug: Option<(debug_utils::Instance, vk::DebugUtilsMessengerEXT)>,
    pub physical_device: vk::PhysicalDevice,
    pub device: Device,
    /// 图形队列族：同时支持 GRAPHICS、COMPUTE 和 present。
    pub queue_family_index: u32,
    pub queue: vk::Queue,
    /// 拷贝提交走的队列，不和图形提交排队。没有专用 transfer 族时就是图形队列本身，
    /// 比较两个族号即可分辨。
    pub transfer_queue_family_index: u32,
    pub transfer_queue: vk::Queue,
    /// 内存类型/堆表与 nonCoherentAtomSize，建设备时查一次；内存选型都从这里取，不各自重查。
    memory_contract: MemoryContract,
    /// VK_EXT_debug_utils 的设备侧 loader（实例扩展可用时启用，不可用则对象命名静默跳过）。
    debug_device: Option<debug_utils::Device>,
    /// 是否启用了 VK_EXT_memory_budget（设备支持才启用）。
    budget_enabled: bool,
    /// 各向异性过滤的生效上限：设备支持时取 `maxSamplerAnisotropy`，不支持时 1.0（关闭）。
    /// 采样器创建统一从这里取值，避免各调用点重复查 properties/feature 状态。
    max_sampler_anisotropy: f32,
    /// 硬件光线求交能力门（建设备时查定；光线求交资源只在它开启时创建）。
    ray_tracing_support: RayTracingSupport,
    /// 加速结构属性（scratch 对齐、实例/图元上界）：光线求交支持时查一次。
    ray_tracing_properties: Option<RayTracingProperties>,
    /// `draw_indirect_count` 是否支持并已启用：决定 shadow 命令环压缩后能否用 GPU 计数绘制。
    draw_indirect_count_supported: bool,
    /// `depthClamp` 是否支持并已启用（阴影级联紧深度盒防近太阳侧投射体裁切）。
    depth_clamp_supported: bool,
    /// `depthBiasClamp` 是否支持并已启用（硬件斜率深度偏置钳位防掠射角漂移）。
    depth_bias_clamp_supported: bool,
    /// `D32_SFLOAT` 是否支持线性滤波（硬件 2×2 PCF 比较采样）。
    depth_d32_linear_filter: bool,
    /// `D16_UNORM` 是否支持作为深度附件与采样图。
    depth_d16_supported: bool,
    /// `D16_UNORM` 是否支持线性滤波（硬件 2×2 PCF 比较采样）。
    depth_d16_linear_filter: bool,
}

impl Context {
    /// 内存契约：内存类型选择和 atom 对齐都以它为准。
    #[must_use]
    pub fn memory_contract(&self) -> &MemoryContract {
        &self.memory_contract
    }

    /// `draw_indirect_count` 是否已启用：shadow 命令压缩据此选 GPU 计数绘制或全量回退。
    #[must_use]
    pub fn draw_indirect_count_supported(&self) -> bool {
        self.draw_indirect_count_supported
    }

    /// 硬件 `depthClamp` 是否已启用（不支持时级联光盒需向太阳侧拉长保投射体）。
    #[must_use]
    pub fn depth_clamp_supported(&self) -> bool {
        self.depth_clamp_supported
    }

    /// 硬件 `depthBiasClamp` 是否已启用（不支持时 `depth_bias_clamp` 须传 0.0）。
    #[must_use]
    pub fn depth_bias_clamp_supported(&self) -> bool {
        self.depth_bias_clamp_supported
    }

    /// `D16_UNORM` 是否可作阴影深度附件与采样图。
    #[must_use]
    pub fn depth_d16_supported(&self) -> bool {
        self.depth_d16_supported
    }

    /// 指定深度格式是否支持 `SAMPLED_IMAGE_FILTER_LINEAR`（硬件 2×2 PCF 比较采样）。
    #[must_use]
    pub fn depth_linear_filter_supported(&self, format: vk::Format) -> bool {
        match format {
            vk::Format::D16_UNORM => self.depth_d16_linear_filter,
            vk::Format::D32_SFLOAT => self.depth_d32_linear_filter,
            _ => false,
        }
    }

    /// 给 Vulkan 对象挂调试名（best-effort：扩展缺席或命名失败只影响报错可读性，不致命）。
    /// 对象类型从句柄类型推导（ash 的 Handle trait）。
    pub(crate) fn name_object<H: vk::Handle>(&self, handle: H, name: &str) {
        let Some(debug_device) = &self.debug_device else {
            return;
        };
        let Ok(c) = std::ffi::CString::new(name) else {
            return;
        };
        let info = vk::DebugUtilsObjectNameInfoEXT::default()
            .object_handle(handle)
            .object_name(c.as_c_str());
        let _ = unsafe { debug_device.set_debug_utils_object_name(&info) };
    }

    /// 读各内存堆的 budget/usage；未启用 VK_EXT_memory_budget 时返回 `None`。每次调用现查，开销可忽略。
    pub fn memory_budget(&self) -> Option<Vec<HeapBudgetReading>> {
        if !self.budget_enabled {
            return None;
        }
        let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
        let mut props = vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut budget);
        // Safety：同 new 里建 memory_contract 处
        unsafe {
            self.instance
                .get_physical_device_memory_properties2(self.physical_device, &mut props)
        };
        let heaps = &props.memory_properties;
        Some(
            heaps.memory_heaps[..heaps.memory_heap_count as usize]
                .iter()
                .zip(&budget.heap_budget)
                .zip(&budget.heap_usage)
                .map(|((heap, &budget), &usage)| HeapBudgetReading {
                    device_local: heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL),
                    budget,
                    usage,
                })
                .collect(),
        )
    }

    /// 各向异性过滤的生效上限（1.0 = 设备不支持，采样器保持关闭）。设备存活期内不变。
    #[must_use]
    pub fn max_sampler_anisotropy(&self) -> f32 {
        self.max_sampler_anisotropy
    }

    /// 硬件光线求交能力门（建设备时查定；光线求交关时下游一切 光线求交资源不创建）。
    #[must_use]
    pub fn ray_tracing_support(&self) -> RayTracingSupport {
        self.ray_tracing_support
    }

    /// 加速结构属性（光线求交支持时 Some）：scratch 对齐与实例/图元上界。
    #[must_use]
    pub fn ray_tracing_properties(&self) -> Option<RayTracingProperties> {
        self.ray_tracing_properties
    }

    /// 取 buffer 设备地址（BDA 未启用时是非法调用，调用方须先过 `ray_tracing_support`）。
    #[must_use]
    pub fn buffer_address(&self, buffer: BufferHandle) -> vk::DeviceAddress {
        // Safety：buffer 由调用方保证存活且创建时带 SHADER_DEVICE_ADDRESS；BDA 启用由能力门保证
        unsafe {
            self.device.get_buffer_device_address(
                &vk::BufferDeviceAddressInfo::default().buffer(buffer.raw()),
            )
        }
    }

    /// 物理设备 limits，设备存活期内不变。
    pub fn limits(&self) -> vk::PhysicalDeviceLimits {
        // Safety：同 new 里建 memory_contract 处
        unsafe {
            self.instance
                .get_physical_device_properties(self.physical_device)
        }
        .limits
    }

    /// transfer 写、graphics 读的资源（池 buffer、贴图）创建时用的共享族列表。
    /// 有专用 transfer 族时返回两个族号，资源按 CONCURRENT 创建，免去所有权转移；同族时返回空，按 EXCLUSIVE 创建。
    #[must_use]
    pub fn sharing_families(&self) -> Vec<u32> {
        if self.transfer_queue_family_index != self.queue_family_index {
            vec![self.transfer_queue_family_index, self.queue_family_index]
        } else {
            Vec::new()
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // 按依赖反序销毁：Surface 和 Messenger 不依赖 Device，先拆也合法；Instance 必须最后。
        // 坑：这里等 GPU 已经太晚，保护不了先拆掉的其他资源。正常退出靠 teardown_vulkan 先等
        // GPU 空闲；这里只兜 panic 清场这类没人等 GPU 的路径。
        unsafe {
            let _ = self.device.device_wait_idle();
            self.surface_fns.destroy_surface(self.surface, None);
            if let Some((loader, messenger)) = self.debug.take() {
                loader.destroy_debug_utils_messenger(messenger, None);
            }
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}
