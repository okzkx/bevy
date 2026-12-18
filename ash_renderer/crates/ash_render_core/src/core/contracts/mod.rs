//! 跨层纯数据契约与轻桥接钩子：让 `scene`、骨架通道、皮肤通道与远程协议各自只依赖底座，
//! 彼此彻底解耦，修改任一具体渲染通道包不再波及场景层或平级通道重编。

pub mod exposure;
pub mod light_gizmo_markers;
pub mod lod;
pub mod scene_bridge;
