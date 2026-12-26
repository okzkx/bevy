//! BRP 场景编辑与查询方法族：场景直控（[`scene`]）、层级树查询（[`scene_tree_query`]）、
//! 实体属性与缩略图（[`entity_details`] / [`texture_thumbnail`]）、精确点选与选区（[`selection`]）、
//! 对象生命周期（[`objects`]）、测试实体（[`shapes`]）、大场景生成（[`generate`]）、
//! 资产内容变更与动态加载（[`assets`]）以及虚拟鼠标输入（[`mouse`]）。

pub(crate) mod assets;
pub(crate) mod entity_details;
pub(crate) mod generate;
pub(crate) mod mouse;
pub(crate) mod objects;
pub(crate) mod scene;
pub(crate) mod scene_tree_query;
pub(crate) mod selection;
pub(crate) mod shapes;
pub(crate) mod texture_thumbnail;
