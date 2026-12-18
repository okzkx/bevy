//! 特性层纯数据设置资源统一注册入口（供 `ash_render_features` 独立暴露，零基础通道依赖）。

use bevy::prelude::*;

use crate::{
    gi::GiSettings, ibl::IblSettings, reflection::ReflectionSettings, shadow::ShadowSettings,
    sky::SkySettings, ssao::SsaoSettings,
};

/// 注册全部 5 个核心特性与程序化天空的纯数据设置资源（零 Vulkan 调用）。
pub fn register_feature_settings(app: &mut App) {
    app.init_resource::<ShadowSettings>()
        .init_resource::<SkySettings>()
        .init_resource::<IblSettings>()
        .init_resource::<GiSettings>()
        .init_resource::<SsaoSettings>()
        .init_resource::<ReflectionSettings>();
}
