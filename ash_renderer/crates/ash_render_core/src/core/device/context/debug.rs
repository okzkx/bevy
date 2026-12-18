//! 验证层配置：要启用的层/扩展名与 WARNING/ERROR 回调。

use std::ffi::c_void;

use ash::vk;

/// 验证层名。
pub(super) const VALIDATION_LAYER: &std::ffi::CStr = c"VK_LAYER_KHRONOS_validation";
/// 同步验证的载体扩展：`VkValidationFeaturesEXT` 进了 pNext 就必须同时启用它
/// （VUID-VkInstanceCreateInfo-pNext-10243）。
pub(super) const VALIDATION_FEATURES_EXT: &std::ffi::CStr = c"VK_EXT_validation_features";

/// 验证层回调：WARNING/ERROR 打到 stderr。返回 FALSE 表示不中断触发报告的那次 Vulkan 调用。
///
/// # Safety
/// 只由 Vulkan 按回调约定调用，`p_callback_data` 为合法指针或空。
pub(super) unsafe extern "system" fn debug_callback(
    severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    _message_types: vk::DebugUtilsMessageTypeFlagsEXT,
    p_callback_data: *const vk::DebugUtilsMessengerCallbackDataEXT,
    _user_data: *mut c_void,
) -> vk::Bool32 {
    let msg = if p_callback_data.is_null() {
        "(no data)".into()
    } else {
        unsafe { std::ffi::CStr::from_ptr((*p_callback_data).p_message) }.to_string_lossy()
    };
    let tag = if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR) {
        "VK-ERROR"
    } else {
        "VK-warn "
    };
    eprintln!("[{tag}] {msg}");
    vk::FALSE
}
