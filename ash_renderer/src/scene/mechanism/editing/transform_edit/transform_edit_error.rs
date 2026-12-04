/// 编辑被拒的原因：目标实体不在 World，或实体上没有 Transform。
#[derive(Debug)]
pub enum TransformEditError {
    EntityMissing,
    TransformMissing,
}
