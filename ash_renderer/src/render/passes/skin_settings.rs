//! 皮肤层纯数据设置资源统一注册入口（供 `ash_render_skin` 独立暴露，零骨架通道依赖）。

use bevy::prelude::*;

use super::{
    gi::GiSettings, ibl::IblSettings, reflection::ReflectionSettings, shadow::ShadowSettings,
    sky::SkySettings, ssao::SsaoSettings,
};

/// 注册全部 5 个核心皮肤与程序化天空的纯数据设置资源（零 Vulkan 调用）。
pub fn register_skin_settings(app: &mut App) {
    app.init_resource::<ShadowSettings>()
        .init_resource::<SkySettings>()
        .init_resource::<IblSettings>()
        .init_resource::<GiSettings>()
        .init_resource::<SsaoSettings>()
        .init_resource::<ReflectionSettings>();
}
