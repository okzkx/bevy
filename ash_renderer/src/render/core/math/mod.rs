//! 纯 CPU 渲染数学助手（零 Vulkan 与上层 pass 依赖）：供 `passes/ibl`、`passes/gi` 等模块共享。

pub(in crate::render) mod octahedral;
