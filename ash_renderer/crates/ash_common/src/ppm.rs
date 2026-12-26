//! 零 `expect` 的二进制 PPM (P6) 编码与落盘助手：供 BRP 帧转储与光线求交调试图复用。

use std::io;
use std::path::Path;

/// 将紧密排列的 RGB8 像素（长 `width * height * 3`）编码为二进制 PPM (P6) 字节流。
///
/// # Errors
/// 尺寸为零、字节数溢出或输入像素长度与尺寸不匹配。
pub fn encode_rgb8_ppm(width: u32, height: u32, rgb: &[u8]) -> io::Result<Vec<u8>> {
    let expected = checked_pixel_bytes(width, height, 3)?;
    if rgb.len() != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("RGB8 PPM 像素长度不匹配：期望 {expected}B，实际 {}B", rgb.len()),
        ));
    }
    let header = format!("P6\n{width} {height}\n255\n");
    let mut out = Vec::with_capacity(header.len() + rgb.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(rgb);
    Ok(out)
}

/// 将紧密排列的 RGBA8 像素（长 `width * height * 4`，丢弃 A 通道）编码为 PPM (P6) 字节流。
///
/// # Errors
/// 尺寸为零、字节数溢出或输入像素长度与尺寸不匹配。
pub fn encode_rgba8_ppm(width: u32, height: u32, rgba: &[u8]) -> io::Result<Vec<u8>> {
    let expected = checked_pixel_bytes(width, height, 4)?;
    if rgba.len() != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("RGBA8 PPM 像素长度不匹配：期望 {expected}B，实际 {}B", rgba.len()),
        ));
    }
    let header = format!("P6\n{width} {height}\n255\n");
    let rgb_len = checked_pixel_bytes(width, height, 3)?;
    let mut out = Vec::with_capacity(header.len() + rgb_len);
    out.extend_from_slice(header.as_bytes());
    for px in rgba.as_chunks::<4>().0 {
        out.extend_from_slice(&px[..3]);
    }
    Ok(out)
}

/// 编码 RGB8 并写入目标路径（必要时自动建父目录），返回写入字节数。
///
/// # Errors
/// 编码校验失败、父目录创建失败或写文件失败。
pub fn write_rgb8_ppm(path: &Path, width: u32, height: u32, rgb: &[u8]) -> io::Result<usize> {
    let bytes = encode_rgb8_ppm(width, height, rgb)?;
    write_ppm_bytes(path, &bytes)?;
    Ok(bytes.len())
}

/// 编码 RGBA8（去 alpha）并写入目标路径（必要时自动建父目录），返回写入字节数。
///
/// # Errors
/// 编码校验失败、父目录创建失败或写文件失败。
pub fn write_rgba8_ppm(path: &Path, width: u32, height: u32, rgba: &[u8]) -> io::Result<usize> {
    let bytes = encode_rgba8_ppm(width, height, rgba)?;
    write_ppm_bytes(path, &bytes)?;
    Ok(bytes.len())
}

fn write_ppm_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)
}

fn checked_pixel_bytes(width: u32, height: u32, channels: usize) -> io::Result<usize> {
    if width == 0 || height == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("PPM 尺寸不得为零：{width}x{height}"),
        ));
    }
    usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .and_then(|px| px.checked_mul(channels))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "PPM 像素字节数溢出"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_rgb8_and_rgba8_ppm_match_p6_spec() {
        let rgb = [10u8, 20, 30, 40, 50, 60];
        let encoded = encode_rgb8_ppm(2, 1, &rgb).unwrap();
        assert_eq!(&encoded, b"P6\n2 1\n255\n\x0a\x14\x1e\x28\x32\x3c");

        let rgba = [10u8, 20, 30, 255, 40, 50, 60, 128];
        let encoded_rgba = encode_rgba8_ppm(2, 1, &rgba).unwrap();
        assert_eq!(encoded_rgba, encoded);
    }

    #[test]
    fn encode_ppm_rejects_bad_dimensions_and_length() {
        assert!(encode_rgb8_ppm(0, 1, &[]).is_err());
        assert!(encode_rgb8_ppm(2, 1, &[0; 3]).is_err());
        assert!(encode_rgba8_ppm(2, 1, &[0; 6]).is_err());
    }

    #[test]
    fn write_ppm_creates_missing_parent_dirs_and_returns_written_len() {
        let dir = std::env::temp_dir().join(format!("ash_ppm_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rgb_path = dir.join("nested/a.ppm");
        let rgba_path = dir.join("nested/b.ppm");

        let rgb = [10u8, 20, 30, 40, 50, 60];
        let rgba = [10u8, 20, 30, 255, 40, 50, 60, 128];
        let n1 = write_rgb8_ppm(&rgb_path, 2, 1, &rgb).unwrap();
        let n2 = write_rgba8_ppm(&rgba_path, 2, 1, &rgba).unwrap();
        assert_eq!(n1, n2);
        assert_eq!(std::fs::read(&rgb_path).unwrap(), std::fs::read(&rgba_path).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
