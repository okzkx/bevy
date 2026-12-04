use bevy::prelude::*;

/// `PointerCapture` 发布者使用的系统集；输入读方应排在该集合之后。
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct PointerCaptureSet;
