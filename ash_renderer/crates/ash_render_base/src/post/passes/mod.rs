//! 后处理录制层：Bloom / Exposure / ColorScope / SMAA 子录制束与整链 `PostChainDraw`。

pub(crate) mod bloom_pass;
pub(crate) mod chain_draw;
pub(crate) mod color_scope_pass;
pub(crate) mod exposure_pass;
pub(crate) mod smaa_pass;

pub(crate) use self::bloom_pass::BloomFrameDraw;
pub use self::chain_draw::PostChainDraw;
pub(crate) use self::color_scope_pass::{ColorScopeDraw, ColorScopePushParams};
pub(crate) use self::exposure_pass::ExposureDraw;
pub(crate) use self::smaa_pass::{SmaaEdgeBlendDraw, SmaaNbDraw};
