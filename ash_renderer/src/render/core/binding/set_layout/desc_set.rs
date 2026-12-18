use ash::vk;

use super::set_layout_desc::SetLayoutDesc;

/// 一个已分配的描述符集，带着它的声明身份。帧录制绑定时据此按管线配方校验
/// 绑定序（debug 断言；release 零成本）。
#[derive(Clone, Copy)]
pub struct DescSet {
    desc: &'static SetLayoutDesc,
    raw: vk::DescriptorSet,
}

impl std::fmt::Debug for DescSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DescSet")
            .field("desc", &self.desc.name)
            .field("raw", &self.raw)
            .finish()
    }
}

impl PartialEq for DescSet {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.desc, other.desc) && self.raw == other.raw
    }
}

impl Eq for DescSet {}

impl DescSet {
    /// `raw` 必须按 `desc` 的布局分配。
    pub(crate) fn new(desc: &'static SetLayoutDesc, raw: vk::DescriptorSet) -> Self {
        Self { desc, raw }
    }

    /// 裸句柄（vk 命令消费）。
    #[must_use]
    pub fn raw(self) -> vk::DescriptorSet {
        self.raw
    }

    pub(crate) fn desc(self) -> &'static SetLayoutDesc {
        self.desc
    }
}

/// 绑定序校验：第 i 个集的声明必须是 `expected[i]`，数量也一并核对。
/// 绑错顺序在 debug 构建当场 panic（声明名写进报错），release 零成本。
#[track_caller]
pub(crate) fn assert_set_sequence(expected: &[&'static SetLayoutDesc], sets: &[DescSet]) {
    debug_assert!(
        expected.len() == sets.len(),
        "绑定序不匹配：管线要 {} 个集，实际给了 {} 个",
        expected.len(),
        sets.len()
    );
    for (i, (want, got)) in expected.iter().zip(sets).enumerate() {
        debug_assert!(
            std::ptr::eq(*want, got.desc()),
            "绑定序错误：set{i} 应为 {}，实际是 {}",
            want.name,
            got.desc().name
        );
    }
}
