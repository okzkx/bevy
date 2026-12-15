//! Vulkan 实例、验证层/调试扩展探测、Win32 Surface 与初始化回滚护栏。

use std::ffi::c_char;
use std::num::NonZeroIsize;

use ash::{
    ext::debug_utils,
    khr::{surface, win32_surface},
    vk, Device, Entry, Instance,
};
use bevy::log::warn;
use raw_window_handle::RawWindowHandle;

use crate::common::error::{Result, VulkanError};

use super::debug::{debug_callback, VALIDATION_FEATURES_EXT, VALIDATION_LAYER};

#[cfg(windows)]
unsafe extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> isize;
}

/// `Context::new` 中途失败时的回滚护栏：析构时反序销毁已建成的对象；建成后置 `committed` 跳过。
pub(super) struct ContextInitGuard {
    pub(super) instance: Instance,
    pub(super) debug: Option<(debug_utils::Instance, vk::DebugUtilsMessengerEXT)>,
    pub(super) surface_fns: Option<surface::Instance>,
    pub(super) surface: vk::SurfaceKHR,
    pub(super) device: Option<Device>,
    pub(super) committed: bool,
}

impl Drop for ContextInitGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        unsafe {
            if let Some(device) = self.device.take() {
                let _ = device.device_wait_idle();
                device.destroy_device(None);
            }
            if self.surface != vk::SurfaceKHR::null()
                && let Some(surface_fns) = &self.surface_fns
            {
                surface_fns.destroy_surface(self.surface, None);
            }
            if let Some((loader, messenger)) = self.debug.take() {
                loader.destroy_debug_utils_messenger(messenger, None);
            }
            self.instance.destroy_instance(None);
        }
    }
}

/// 实例与表面阶段产出（含回滚护栏，供 `init` 续建逻辑设备）。
pub(super) struct InstanceBundle {
    pub(super) entry: Entry,
    pub(super) instance: Instance,
    pub(super) surface_fns: surface::Instance,
    pub(super) surface: vk::SurfaceKHR,
    pub(super) debug: Option<(debug_utils::Instance, vk::DebugUtilsMessengerEXT)>,
    pub(super) validation: bool,
    pub(super) has_debug_utils: bool,
    pub(super) guard: ContextInitGuard,
}

/// 加载 Vulkan loader、探测验证层与实例扩展、创建 Instance/Messenger/Win32 Surface。
pub(super) fn create_instance_and_surface(
    wrapper: &bevy::window::RawHandleWrapper,
) -> Result<InstanceBundle> {
    // ---- 窗口句柄（只支持 Win32；hinstance 为空时取本进程模块句柄）----
    let (hwnd, hinstance) = match wrapper.get_window_handle() {
        RawWindowHandle::Win32(w) => (
            w.hwnd.get(),
            w.hinstance.map_or_else(
                || unsafe { GetModuleHandleW(std::ptr::null()) },
                NonZeroIsize::get,
            ),
        ),
        other => {
            return Err(VulkanError::Init(format!(
                "宿主壳仅支持 Win32 窗口句柄，实际 {other:?}"
            )))
        }
    };

    // unsafe：动态加载 vulkan-1.dll（Windows 驱动自带），加载到的符号无法校验
    let entry = unsafe { Entry::load() }
        .map_err(|e| VulkanError::Init(format!("加载 Vulkan loader 失败: {e}")))?;

    // 有验证层就开，Vulkan 误用当场报出；找不到就记告警后照常运行
    let validation = unsafe { entry.enumerate_instance_layer_properties() }
        .unwrap_or_default()
        .iter()
        .any(|props| unsafe { std::ffi::CStr::from_ptr(props.layer_name.as_ptr()) } == VALIDATION_LAYER);
    if !validation {
        warn!("未找到 {VALIDATION_LAYER:?}，验证层未启用");
    }

    // ---- Instance ----
    // debug_utils 按可用性开启（先查全局扩展，再查验证层扩展）：对象命名与 messenger 依赖它；
    // 同步验证依赖 VK_EXT_validation_features：有验证层且该扩展可用才启，否则
    // 只启用核心检查（pNext 挂 VkValidationFeaturesEXT 而不启用扩展是 VUID-10243）。
    // 坑：层提供的扩展必须带层名查（`None` 只返回全局扩展，会把
    // VK_EXT_validation_features 误判为不可用）。
    let global_exts = unsafe { entry.enumerate_instance_extension_properties(None) }
        .unwrap_or_default();
    let layer_exts = if validation {
        unsafe { entry.enumerate_instance_extension_properties(Some(VALIDATION_LAYER)) }
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let has_inst_ext = |name: &std::ffi::CStr| {
        global_exts.iter().chain(layer_exts.iter()).any(|props| {
            let ext = unsafe { std::ffi::CStr::from_ptr(props.extension_name.as_ptr()) };
            ext == name
        })
    };
    let has_debug_utils = has_inst_ext(debug_utils::NAME);
    let has_validation_features = validation && has_inst_ext(VALIDATION_FEATURES_EXT);
    let mut ext_names: Vec<*const c_char> =
        vec![surface::NAME.as_ptr(), win32_surface::NAME.as_ptr()];
    if has_debug_utils {
        ext_names.push(debug_utils::NAME.as_ptr());
    } else {
        warn!("实例不支持 VK_EXT_debug_utils，跳过验证 messenger 与 Vulkan 对象命名");
    }
    if has_validation_features {
        ext_names.push(VALIDATION_FEATURES_EXT.as_ptr());
    }
    let layer_names: Vec<*const c_char> = if validation {
        vec![VALIDATION_LAYER.as_ptr()]
    } else {
        Vec::new()
    };

    let app_name = c"ash_renderer";
    let app_info = vk::ApplicationInfo::default()
        .application_name(app_name)
        .api_version(vk::API_VERSION_1_3);
    // 同步验证：额外检查信号量配对、present 复用、在飞销毁等跨对象时序，核心检查管不到这些。
    let sync_enables = if has_validation_features {
        Some([vk::ValidationFeatureEnableEXT::SYNCHRONIZATION_VALIDATION])
    } else {
        if validation {
            warn!(
                "{VALIDATION_LAYER:?} 可用但缺少 {VALIDATION_FEATURES_EXT:?}，同步验证未启用"
            );
        }
        None
    };
    let mut sync_validation = vk::ValidationFeaturesEXT::default();
    let mut instance_info = vk::InstanceCreateInfo::default()
        .application_info(&app_info)
        .enabled_extension_names(&ext_names)
        .enabled_layer_names(&layer_names);
    if let Some(enables) = &sync_enables {
        // 坑：enables 和 sync_validation 必须活到 create_instance 返回（pNext 只存指针）
        sync_validation = sync_validation.enabled_validation_features(enables);
        instance_info = instance_info.push_next(&mut sync_validation);
    }
    let instance = unsafe { entry.create_instance(&instance_info, None) }
        .map_err(|e| VulkanError::Init(format!("vkCreateInstance 失败: {e}")))?;
    let mut guard = ContextInitGuard {
        instance: instance.clone(),
        debug: None,
        surface_fns: None,
        surface: vk::SurfaceKHR::null(),
        device: None,
        committed: false,
    };

    // ---- 验证层 messenger（WARNING/ERROR 全接；需 debug_utils 扩展已启用）----
    let debug = if validation && has_debug_utils {
        let loader = debug_utils::Instance::new(&entry, &instance);
        let messenger_info = vk::DebugUtilsMessengerCreateInfoEXT::default()
            .message_severity(
                vk::DebugUtilsMessageSeverityFlagsEXT::WARNING
                    | vk::DebugUtilsMessageSeverityFlagsEXT::ERROR,
            )
            .message_type(
                vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                    | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                    | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
            )
            .pfn_user_callback(Some(debug_callback));
        let messenger = unsafe { loader.create_debug_utils_messenger(&messenger_info, None) }
            .map_err(|e| VulkanError::Init(format!("创建验证 messenger 失败: {e}")))?;
        let debug = (loader, messenger);
        guard.debug = Some((debug.0.clone(), debug.1));
        Some(debug)
    } else {
        None
    };

    // ---- Surface（Win32）----
    let surface_fns = surface::Instance::new(&entry, &instance);
    guard.surface_fns = Some(surface_fns.clone());
    let win32_fns = win32_surface::Instance::new(&entry, &instance);
    let surface = unsafe {
        win32_fns.create_win32_surface(
            &vk::Win32SurfaceCreateInfoKHR::default()
                .hinstance(hinstance)
                .hwnd(hwnd),
            None,
        )
    }
    .map_err(|e| VulkanError::Init(format!("vkCreateWin32SurfaceKHR 失败: {e}")))?;
    guard.surface = surface;

    Ok(InstanceBundle {
        entry,
        instance,
        surface_fns,
        surface,
        debug,
        validation,
        has_debug_utils,
        guard,
    })
}
