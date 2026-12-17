//! BCn 烘焙缓存：解码后 RGBA8 内容哈希为键的磁盘缓存（`assets/bcn_cache/`）。
//!
//! 新版文件头自带各级 Mip 偏移表（`ASHBCN2\n`）：支持只读文件头或按 `base_mip`
//! 直接 `seek` 读取尾部低清 Mip，无需把整张 2K 块数据读进内存。
//! 另附轻量源文件指纹映射（`src_*.ref`），供流式加载器热启免解 PNG 直达缓存。
//! 文件损坏、截断或版本不符一律按缺席处理（重烤覆盖），不阻塞加载。

use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ash::vk;
use bevy::log::warn;

use super::bcn::{mip_extent, BakedBcn, TextureRole, BAKE_VERSION};
use crate::common::bytes::{read_i32_le, read_u32_le, read_u64_le};
use crate::render::image_abi::full_mip_chain;
use crate::render::transfer_abi::{block_bytes, level_bytes};

/// 缓存目录（相对运行目录；与资产根同侧，gitignore 挡住不入库）。
const CACHE_DIR: &str = "assets/bcn_cache";
/// 带 Mip 偏移表的缓存文件魔数：解析拒绝时按缓存缺失处理。
const MAGIC: &[u8; 8] = b"ASHBCN2\n";
/// 固定头部长度：magic(8) + 版本(4) + vk 格式(4) + 宽(4) + 高(4) + 级数(4)。
const FIXED_HEADER_LEN: usize = 28;
/// 单条 Mip 偏移表项长度：文件绝对偏移(u64) + 本级字节长(u64)。
const MIP_ENTRY_LEN: usize = 16;
/// 源文件指纹映射文件魔数与固定长度：magic(8) + 版本(4) + 内容键(8)。
#[allow(dead_code)]
const REF_MAGIC: &[u8; 8] = b"ASHREF1\n";
#[allow(dead_code)]
const REF_LEN: usize = 20;

/// 生成并发写盘时的唯一临时文件后缀，避免多线程写同一键撞名。
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// 缓存文件解析后的头部与各级 Mip 偏移表。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::driver) struct BcnCacheHeader {
    pub format: vk::Format,
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    /// 每级 Mip 在缓存文件中的 `(绝对偏移, 字节长度)`。
    pub mip_table: Vec<(u64, u64)>,
}

/// 缓存键：烘焙版本、角色、宽高、mip0 字节全进哈希域。
#[must_use]
pub(in crate::driver) fn cache_key(role: TextureRole, rgba: &[u8], width: u32, height: u32) -> u64 {
    let mut h = DefaultHasher::new();
    BAKE_VERSION.hash(&mut h);
    role.hash(&mut h);
    width.hash(&mut h);
    height.hash(&mut h);
    h.write(rgba);
    h.finish()
}

/// 源文件指纹键：供流式加载器热启直接查内容键（由路径/大小/修改时间/偏移等拼成）。
#[allow(dead_code)]
#[must_use]
pub(in crate::driver) fn source_key(role: TextureRole, fingerprint: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    BAKE_VERSION.hash(&mut h);
    role.hash(&mut h);
    h.write(fingerprint);
    h.finish()
}

/// BCn 烘焙缓存（目录懒建；只含路径，可廉价克隆跨线程使用）。
#[derive(Clone, Debug)]
pub(in crate::driver) struct BcnCache {
    dir: PathBuf,
}

impl Default for BcnCache {
    fn default() -> Self {
        Self::open()
    }
}

impl BcnCache {
    /// 打开默认缓存目录（不存在则建；建失败时读写各调用点按缺失处理）。
    #[must_use]
    pub(in crate::driver) fn open() -> Self {
        Self::open_dir(Path::new(CACHE_DIR).to_path_buf())
    }

    /// 打开指定缓存目录（测试与自定义目录入口）。
    #[must_use]
    pub(in crate::driver) fn open_dir(dir: PathBuf) -> Self {
        if let Err(e) = fs::create_dir_all(&dir) {
            warn!(
                "BCn 缓存目录 {} 创建失败({e}),本次全程现烤不落盘",
                dir.display()
            );
        }
        Self { dir }
    }

    fn file_path(&self, key: u64) -> PathBuf {
        self.dir.join(format!("{key:016x}.bcn"))
    }

    #[allow(dead_code)]
    fn ref_path(&self, src_key: u64) -> PathBuf {
        self.dir.join(format!("src_{src_key:016x}.ref"))
    }

    /// 仅读取文件头与 Mip 偏移表（几十至二百余字节），不读像素块体。
    pub(in crate::driver) fn load_header(&self, key: u64) -> Option<BcnCacheHeader> {
        let mut file = File::open(self.file_path(key)).ok()?;
        let file_len = file.metadata().ok()?.len();
        match read_header_from_file(&mut file, file_len) {
            Ok(hdr) => Some(hdr),
            Err(e) => {
                warn!("BCn 缓存 {key:016x} 头部无效({e}),按缺失重烤");
                None
            }
        }
    }

    /// 按需 `seek` 读取 `[base_mip..mip_levels]` 子链：只读取所需层级字节。
    pub(in crate::driver) fn load_range(&self, key: u64, base_mip: u32) -> Option<BakedBcn> {
        let mut file = File::open(self.file_path(key)).ok()?;
        let file_len = file.metadata().ok()?.len();
        let hdr = match read_header_from_file(&mut file, file_len) {
            Ok(hdr) => hdr,
            Err(e) => {
                warn!("BCn 缓存 {key:016x} 读取无效({e}),按缺失重烤");
                return None;
            }
        };
        let clamped_base = base_mip.min(hdr.mip_levels - 1);
        let start_idx = clamped_base as usize;
        let start_offset = hdr.mip_table[start_idx].0;
        let slice_len: u64 = hdr.mip_table[start_idx..].iter().map(|(_, len)| *len).sum();
        let slice_len_usize = usize::try_from(slice_len).ok()?;
        let mut data = vec![0u8; slice_len_usize];
        if let Err(e) = file
            .seek(SeekFrom::Start(start_offset))
            .and_then(|_| file.read_exact(&mut data))
        {
            warn!("BCn 缓存 {key:016x} 区间读取失败({e}),按缺失重烤");
            return None;
        }
        let (width, height) = mip_extent(hdr.width, hdr.height, clamped_base);
        Some(BakedBcn {
            format: hdr.format,
            base_mip: clamped_base,
            full_width: hdr.width,
            full_height: hdr.height,
            full_mip_levels: hdr.mip_levels,
            width,
            height,
            mip_levels: hdr.mip_levels - clamped_base,
            data,
        })
    }

    /// 读全链缓存（等价于 `load_range(key, 0)`）。
    #[cfg(test)]
    pub(in crate::driver) fn load(&self, key: u64) -> Option<BakedBcn> {
        self.load_range(key, 0)
    }

    /// 写全链缓存：唯一临时文件 + 重命名防半截文件与多线程撞名。
    /// 只接受完整链（`base_mip == 0`），避免把低清子链误写覆盖全链缓存。
    ///
    /// # Errors
    /// 非全链输入、目录写失败或重命名失败。
    pub(in crate::driver) fn store(&self, key: u64, baked: &BakedBcn) -> io::Result<()> {
        if baked.base_mip != 0 || baked.mip_levels != baked.full_mip_levels {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "只允许把完整 mip 链（base_mip=0）写入磁盘缓存",
            ));
        }
        atomic_write(&self.dir, &self.file_path(key), &cache_to_bytes(baked))
    }

    /// 查源文件指纹对应的内容键（未命中或损坏返回 `None`）。
    #[allow(dead_code)]
    pub(in crate::driver) fn lookup_source_content_key(&self, src_key: u64) -> Option<u64> {
        let bytes = fs::read(self.ref_path(src_key)).ok()?;
        if bytes.len() != REF_LEN || &bytes[..8] != REF_MAGIC {
            return None;
        }
        let version = read_u32_le(&bytes, 8)?;
        if version != BAKE_VERSION {
            return None;
        }
        read_u64_le(&bytes, 12)
    }

    /// 写源文件指纹 → 内容键映射（轻量 20 字节）。
    ///
    /// # Errors
    /// 写盘失败。
    #[allow(dead_code)]
    pub(in crate::driver) fn store_source_content_key(
        &self,
        src_key: u64,
        content_key: u64,
    ) -> io::Result<()> {
        let mut buf = [0u8; REF_LEN];
        buf[..8].copy_from_slice(REF_MAGIC);
        buf[8..12].copy_from_slice(&BAKE_VERSION.to_le_bytes());
        buf[12..20].copy_from_slice(&content_key.to_le_bytes());
        atomic_write(&self.dir, &self.ref_path(src_key), &buf)
    }
}

/// 唯一临时文件写入再覆盖目标路径，Windows 下目标已存在时先删再改名防 `AlreadyExists`。
fn atomic_write(dir: &Path, dst: &Path, data: &[u8]) -> io::Result<()> {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp = dir.join(format!("tmp_{pid}_{seq:016x}.tmp"));
    if let Err(err) = fs::write(&tmp, data) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, dst) {
        // 并发线程写同一键时目标可能已先落地；删旧重试一次再决定是否报错
        let _ = fs::remove_file(dst);
        if let Err(retry_err) = fs::rename(&tmp, dst) {
            let _ = fs::remove_file(&tmp);
            return Err(if dst.exists() { err } else { retry_err });
        }
    }
    Ok(())
}

/// 缓存文件布局：`magic(8) | 版本u32 | vk格式i32 | 宽u32 | 高u32 | 级数u32 | Mip表[级数×16B] | 各级块数据连排`。
fn cache_to_bytes(baked: &BakedBcn) -> Vec<u8> {
    let table_len = baked.mip_levels as usize * MIP_ENTRY_LEN;
    let payload_start = (FIXED_HEADER_LEN + table_len) as u64;
    let mut out = Vec::with_capacity(payload_start as usize + baked.data.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&BAKE_VERSION.to_le_bytes());
    out.extend_from_slice(&baked.format.as_raw().to_le_bytes());
    out.extend_from_slice(&baked.full_width.to_le_bytes());
    out.extend_from_slice(&baked.full_height.to_le_bytes());
    out.extend_from_slice(&baked.full_mip_levels.to_le_bytes());
    let mut offset = payload_start;
    for level in 0..baked.full_mip_levels {
        let len = baked.level_bytes(level);
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        offset += len;
    }
    out.extend_from_slice(&baked.data);
    out
}

/// 从已打开文件读取并校验固定头与 Mip 偏移表（不读像素块体）。
fn read_header_from_file(file: &mut File, file_len: u64) -> Result<BcnCacheHeader, String> {
    if file_len < FIXED_HEADER_LEN as u64 {
        return Err(format!("连 {FIXED_HEADER_LEN}B 都不够,实际 {file_len}B"));
    }
    let mut fixed = [0u8; FIXED_HEADER_LEN];
    file.read_exact(&mut fixed)
        .map_err(|e| format!("固定头读取失败: {e}"))?;
    let (format, width, height, mip_levels) = parse_fixed_header(&fixed)?;
    let table_bytes_len = (mip_levels as usize)
        .checked_mul(MIP_ENTRY_LEN)
        .ok_or_else(|| "Mip 偏移表长度溢出".to_string())?;
    let payload_start = FIXED_HEADER_LEN as u64 + table_bytes_len as u64;
    if file_len < payload_start {
        return Err(format!(
            "文件长度 {file_len}B 不足头部+偏移表 {payload_start}B"
        ));
    }
    let mut table_bytes = vec![0u8; table_bytes_len];
    file.read_exact(&mut table_bytes)
        .map_err(|e| format!("Mip 偏移表读取失败: {e}"))?;
    let mip_table = parse_mip_table(
        &table_bytes,
        format,
        width,
        height,
        mip_levels,
        payload_start,
        file_len,
    )?;
    Ok(BcnCacheHeader {
        format,
        width,
        height,
        mip_levels,
        mip_table,
    })
}

/// 解析固定 28 字节头部并校验语义（格式/尺寸/级数有界，防 shift 溢出或非法 VkImage）。
fn parse_fixed_header(bytes: &[u8]) -> Result<(vk::Format, u32, u32, u32), String> {
    if bytes.len() < FIXED_HEADER_LEN {
        return Err(format!(
            "连 {FIXED_HEADER_LEN}B 都不够,实际 {}B",
            bytes.len()
        ));
    }
    if &bytes[..8] != MAGIC {
        return Err("魔数不符".into());
    }
    let version = read_u32_le(bytes, 8).ok_or_else(|| "头部版本字段截断".to_string())?;
    if version != BAKE_VERSION {
        return Err(format!("烘焙版本 {version} ≠ 当前 {BAKE_VERSION}"));
    }
    let raw_format = read_i32_le(bytes, 12).ok_or_else(|| "头部格式字段截断".to_string())?;
    let format = vk::Format::from_raw(raw_format);
    let width = read_u32_le(bytes, 16).ok_or_else(|| "头部宽度字段截断".to_string())?;
    let height = read_u32_le(bytes, 20).ok_or_else(|| "头部高度字段截断".to_string())?;
    let mip_levels = read_u32_le(bytes, 24).ok_or_else(|| "头部级数字段截断".to_string())?;
    if block_bytes(format) == 0 {
        return Err(format!("非 BCn 格式 {format:?}"));
    }
    if width == 0
        || height == 0
        || !width.is_multiple_of(4)
        || !height.is_multiple_of(4)
        || mip_levels == 0
        || mip_levels > full_mip_chain(width, height)
    {
        return Err(format!(
            "头部尺寸非法: {width}×{height}（须非零且为 4 的倍数）, {mip_levels} 级（全链 {}）",
            if width > 0 && height > 0 {
                full_mip_chain(width, height)
            } else {
                0
            }
        ));
    }
    Ok((format, width, height, mip_levels))
}

/// 解析并校验各级 Mip 偏移表：每级偏移连续且字节数与块算术严格一致、总长对齐文件尾。
fn parse_mip_table(
    table_bytes: &[u8],
    format: vk::Format,
    width: u32,
    height: u32,
    mip_levels: u32,
    payload_start: u64,
    file_len: u64,
) -> Result<Vec<(u64, u64)>, String> {
    let mut mip_table = Vec::with_capacity(mip_levels as usize);
    let mut expected_offset = payload_start;
    for level in 0..mip_levels {
        let pos = level as usize * MIP_ENTRY_LEN;
        let offset = read_u64_le(table_bytes, pos).ok_or_else(|| "偏移表截断".to_string())?;
        let len = read_u64_le(table_bytes, pos + 8).ok_or_else(|| "偏移表截断".to_string())?;
        let (lw, lh) = mip_extent(width, height, level);
        let expect_len = level_bytes(format, lw, lh);
        if offset != expected_offset || len != expect_len {
            return Err(format!(
                "Mip {level} 表项异常: ({offset}, {len}) ≠ 期望 ({expected_offset}, {expect_len})"
            ));
        }
        expected_offset = expected_offset
            .checked_add(len)
            .ok_or_else(|| "Mip 偏移溢出".to_string())?;
        mip_table.push((offset, len));
    }
    if expected_offset != file_len {
        return Err(format!("文件总长 {file_len}B ≠ 期望 {expected_offset}B"));
    }
    Ok(mip_table)
}

/// 内存中直接解码完整缓存字节（用于无磁盘 I/O 的单元测试）。
#[cfg(test)]
fn cache_from_bytes(bytes: &[u8]) -> Result<BakedBcn, String> {
    let (format, width, height, mip_levels) = parse_fixed_header(bytes)?;
    let table_len = mip_levels as usize * MIP_ENTRY_LEN;
    let payload_start = FIXED_HEADER_LEN + table_len;
    if bytes.len() < payload_start {
        return Err(format!(
            "字节长度 {}B 不足偏移表 {payload_start}B",
            bytes.len()
        ));
    }
    let _table = parse_mip_table(
        &bytes[FIXED_HEADER_LEN..payload_start],
        format,
        width,
        height,
        mip_levels,
        payload_start as u64,
        bytes.len() as u64,
    )?;
    Ok(BakedBcn {
        format,
        base_mip: 0,
        full_width: width,
        full_height: height,
        full_mip_levels: mip_levels,
        width,
        height,
        mip_levels,
        data: bytes[payload_start..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::bcn;
    use super::*;

    fn solid(width: u32, height: u32) -> Vec<u8> {
        vec![10, 20, 30, 255]
            .into_iter()
            .cycle()
            .take((width * height * 4) as usize)
            .collect()
    }

    fn baked_4x4() -> BakedBcn {
        bcn::bake(TextureRole::BaseColor, &solid(4, 4), 4, 4).unwrap()
    }

    #[test]
    fn cache_round_trip() {
        let baked = baked_4x4();
        let back = cache_from_bytes(&cache_to_bytes(&baked)).unwrap();
        assert_eq!((back.width, back.height, back.mip_levels), (4, 4, 3));
        assert_eq!(back.base_mip, 0);
        assert_eq!(back.format, baked.format);
        assert_eq!(back.data, baked.data);
    }

    #[test]
    fn cache_range_seek_reads_tail_mips_exact() {
        let dir = std::env::temp_dir().join(format!(
            "ash_bcn_cache_test_{}_{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let cache = BcnCache::open_dir(dir.clone());
        let full = bcn::bake(TextureRole::BaseColor, &solid(32, 32), 32, 32).unwrap();
        let key = 0x1234_5678_9abc_def0;
        cache.store(key, &full).unwrap();

        let hdr = cache.load_header(key).expect("应可读出头部");
        assert_eq!((hdr.width, hdr.height, hdr.mip_levels), (32, 32, 6));
        assert_eq!(hdr.mip_table.len(), 6);

        let full_loaded = cache.load(key).expect("应可读出全链");
        assert_eq!(full_loaded.data, full.data);

        let tail = cache
            .load_range(key, 3)
            .expect("应可按偏移直读尾部 Mip 3..6");
        let expected_tail = full.slice_from(3).unwrap();
        assert_eq!(tail.base_mip, 3);
        assert_eq!((tail.width, tail.height), (4, 4));
        assert_eq!((tail.full_width, tail.full_height), (32, 32));
        assert_eq!(tail.mip_levels, 3);
        assert_eq!(tail.data, expected_tail.data);

        // 源文件指纹映射读写验证
        let sk = source_key(TextureRole::BaseColor, b"sponza/wall.jpg:1024:1700000");
        cache.store_source_content_key(sk, key).unwrap();
        assert_eq!(cache.lookup_source_content_key(sk), Some(key));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_rejects_truncated_and_foreign() {
        let bytes = cache_to_bytes(&baked_4x4());
        assert!(cache_from_bytes(&bytes[..bytes.len() - 1]).is_err());
        let mut foreign = bytes.clone();
        foreign[8] = 0xFF; // 版本字段改写 → 版本不符
        assert!(cache_from_bytes(&foreign).is_err());
        // 篡改偏移表项 → 拒绝
        let mut bad_table = bytes;
        bad_table[FIXED_HEADER_LEN] ^= 0x01;
        assert!(cache_from_bytes(&bad_table).is_err());
    }

    #[test]
    fn cache_rejects_corrupted_header_and_unaligned_dimensions_without_panic() {
        for len in 0..FIXED_HEADER_LEN {
            assert!(cache_from_bytes(&vec![0u8; len]).is_err());
        }
        let mut unaligned = cache_to_bytes(&baked_4x4());
        unaligned[16..20].copy_from_slice(&6u32.to_le_bytes());
        assert!(cache_from_bytes(&unaligned).is_err());

        let mut zero_dim = cache_to_bytes(&baked_4x4());
        zero_dim[20..24].copy_from_slice(&0u32.to_le_bytes());
        assert!(cache_from_bytes(&zero_dim).is_err());

        let mut bad_fmt = cache_to_bytes(&baked_4x4());
        bad_fmt[12..16].copy_from_slice(&vk::Format::R8G8B8A8_UNORM.as_raw().to_le_bytes());
        assert!(cache_from_bytes(&bad_fmt).is_err());
    }

    #[test]
    fn cache_key_separates_role_and_content() {
        let a = cache_key(TextureRole::BaseColor, &solid(4, 4), 4, 4);
        let b = cache_key(TextureRole::Normal, &solid(4, 4), 4, 4);
        let c = cache_key(TextureRole::BaseColor, &solid(4, 8), 4, 8);
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_eq!(a, cache_key(TextureRole::BaseColor, &solid(4, 4), 4, 4));
    }
}
