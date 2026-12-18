//! 纯 CPU 渲染数学助手（零 Vulkan 与上层 pass 依赖）：供 `passes/ibl`、`passes/gi`、`passes/shadow` 与 `scene` 共用。

pub(in crate::render) mod frustum;
pub(in crate::render) mod octahedral;
