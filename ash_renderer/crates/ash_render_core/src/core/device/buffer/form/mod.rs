//! buffer 的物理形态：固定份数的帧环、奇偶双份乒乓与单份常驻表。

mod frame_parity;
mod frame_rings;
mod resident_buffer;
mod resident_usage;

pub use self::frame_parity::FrameParity;
pub use self::frame_rings::FrameRings;
pub use self::resident_buffer::ResidentBuffer;
pub use self::resident_usage::ResidentUsage;
