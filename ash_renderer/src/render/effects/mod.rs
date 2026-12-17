//! 炫技与自然环境视觉效果层（「衣服」层）：松耦合、好拔插、好看为主。
//!
//! 定位与双轨约束：
//! - **单向依赖红线**：本层只通过只读 [`EffectFrameView`] 消费骨架核心与皮肤的标准输出资源；
//!   骨架核心、皮肤与调试工具壳严禁反向引用本层（由 `architecture_tests` 自动硬锁）。
//! - **四挂点一行拔插**：每件效果实现 [`VisualEffect`] 并指定所属 [`EffectSlot`]，通过
//!   [`EffectRegistry::register`] 一行挂入主链即可自动接入窗口缩放、着色器热重载与整帧录制；
//!   注释掉一行或关闭总开关即刻退回纯净「骨架 + 皮肤」基线。
//! - **双轨体检宽松区**：本层显式豁免核心单文件 700 行体量限制，允许以视觉表现为优先，
//!   但强制守住三条底线——单向不反向污染、缩窗与退出零显存泄漏、Vulkan 验证层与同步验证 0 报错。

mod effect_frame_view;
mod effect_registry;
mod effect_slot;
mod visual_effect;

pub use self::effect_frame_view::EffectFrameView;
pub use self::effect_registry::{EffectRegistry, EffectSummary};
pub use self::effect_slot::EffectSlot;
pub use self::visual_effect::VisualEffect;
