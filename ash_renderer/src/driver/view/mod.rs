//! 帧侧场景取值：从 ECS/场景资源取相机、灯光与光照开关，组装本帧视图、光照输入与
//! 帧 UBO。`render_loop` 与 `prepare` 各单元从这里取共用输入。

mod grade;
mod lighting;
mod scene;

pub(in crate::driver) use self::grade::{
    refresh_color_scope_snapshot, update_auto_wb, update_tod_grade,
};
pub(in crate::driver) use self::lighting::{FrameLight, LightQuery};
pub(in crate::driver) use self::scene::{
    write_frame_ubo, FrameUboWriteArgs, FrameView, SceneAabbCache, SceneAabbUpdate, SceneInput,
};
