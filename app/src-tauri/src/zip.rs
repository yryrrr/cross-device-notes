//! 零依赖的 ZIP 打包器（store 方式，不压缩）。
//!
//! 为什么不用 `zip` crate：Android 目标只允许用离线 vendor 里已有的依赖，
//! 而 store 方式（method 0）的 ZIP 就是「文件头 + 原始字节 + 中央目录」，
//! 几十行就能写对，换来的是不必为移动端引入新的编译依赖。
//!
//! 用途：移动端「导出到手机」。Android 上用户选的是 SAF 的 `content://` 目录，
//! 不能逐个文件写，只能一次性交出一个字节流；打成 zip 正好。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// 打包结果：条目数与产物大小。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ZipReport {
    pub entries: usize,
    pub bytes: u64,
    pub path: String,
}

const CRC_TABLE: [u32; 256] = build_crc_table();

const fn build_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        let idx = ((crc ^ (*byte as u32)) & 0xFF) as usize;
        crc = CRC_TABLE[idx] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// 把 unix 秒换成 DOS 的 (time, date) 双 16 位字段。
///
/// 只用 UTC 近似：ZIP 里的时间戳是「本地时间」，差几个时区对解压毫无影响，
/// 但必须是个合法值（1980 年之前会被某些解压器判为坏包）。
fn dos_datetime(unix: u64) -> (u16, u16) {
    let days = (unix / 86_400) as i64;
    let secs_of_day = unix % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    let year = year.clamp(1980, 2107);
    let date = (((year - 1980) as u16) << 9) | ((month as u16) << 5) | (day as u16);
    let time = ((hour as u16) << 11) | ((minute as u16) << 5) | ((second / 2) as u16);
    (time, date)
}

/// Howard Hinnant 的 days→(y, m, d) 算法，避免引入 chrono。
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 递归收集目录下所有普通文件，返回 (zip 内名称, 绝对路径)，按名称排序。
fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        // 跳掉隐藏文件与点开头的临时产物
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let meta = entry.metadata()?;
        if meta.is_dir() {
            collect_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
            let zip_name = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("/");
            out.push((zip_name, path.clone()));
        }
    }
    Ok(())
}

/// 把一个目录打成 zip。`out` 若已存在会被覆盖。
pub fn zip_dir(dir: &Path, out: &Path) -> Result<ZipReport, String> {
    if !dir.is_dir() {
        return Err(format!("待打包目录不存在: {}", dir.display()));
    }
    let mut files = Vec::new();
    collect_files(dir, dir, &mut files).map_err(|e| format!("读取待打包目录失败: {e}"))?;

    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败: {e}"))?;
    }
    let file = fs::File::create(out).map_err(|e| format!("创建压缩包失败: {e}"))?;
    let mut writer = io::BufWriter::new(file);

    let (dos_time, dos_date) = dos_datetime(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    );

    // 中央目录条目：(name, crc, size, offset)
    let mut central: Vec<(String, u32, u32, u32)> = Vec::new();
    let mut offset: u64 = 0;

    for (name, path) in &files {
        let data = fs::read(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
        // ZIP 单文件上限 4GiB（store + 无 zip64）；笔记库实际远小于此。
        if data.len() > u32::MAX as usize {
            return Err(format!("文件过大，暂不支持打包: {name}"));
        }
        let crc = crc32(&data);
        let size = data.len() as u32;
        let name_bytes = name.as_bytes();

        let mut header = Vec::with_capacity(30 + name_bytes.len());
        header.extend_from_slice(&0x0403_4B50u32.to_le_bytes()); // 本地文件头签名
        header.extend_from_slice(&20u16.to_le_bytes()); // 需要版本 2.0
        header.extend_from_slice(&0x0800u16.to_le_bytes()); // 标志：UTF-8 文件名
        header.extend_from_slice(&0u16.to_le_bytes()); // 压缩方式：store
        header.extend_from_slice(&dos_time.to_le_bytes());
        header.extend_from_slice(&dos_date.to_le_bytes());
        header.extend_from_slice(&crc.to_le_bytes());
        header.extend_from_slice(&size.to_le_bytes()); // 压缩后大小
        header.extend_from_slice(&size.to_le_bytes()); // 原始大小
        header.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        header.extend_from_slice(&0u16.to_le_bytes()); // extra 长度
        header.extend_from_slice(name_bytes);

        writer
            .write_all(&header)
            .and_then(|_| writer.write_all(&data))
            .map_err(|e| format!("写入压缩包失败: {e}"))?;

        central.push((name.clone(), crc, size, offset as u32));
        offset += header.len() as u64 + size as u64;
    }

    let cd_offset = offset;
    let mut cd_size: u64 = 0;
    for (name, crc, size, off) in &central {
        let name_bytes = name.as_bytes();
        let mut rec = Vec::with_capacity(46 + name_bytes.len());
        rec.extend_from_slice(&0x0201_4B50u32.to_le_bytes()); // 中央目录签名
        rec.extend_from_slice(&20u16.to_le_bytes()); // 制作版本
        rec.extend_from_slice(&20u16.to_le_bytes()); // 需要版本
        rec.extend_from_slice(&0x0800u16.to_le_bytes());
        rec.extend_from_slice(&0u16.to_le_bytes());
        rec.extend_from_slice(&dos_time.to_le_bytes());
        rec.extend_from_slice(&dos_date.to_le_bytes());
        rec.extend_from_slice(&crc.to_le_bytes());
        rec.extend_from_slice(&size.to_le_bytes());
        rec.extend_from_slice(&size.to_le_bytes());
        rec.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        rec.extend_from_slice(&0u16.to_le_bytes()); // extra
        rec.extend_from_slice(&0u16.to_le_bytes()); // comment
        rec.extend_from_slice(&0u16.to_le_bytes()); // 起始磁盘号
        rec.extend_from_slice(&0u16.to_le_bytes()); // 内部属性
        // 外部属性：-rw-r--r--，让解压后权限正常
        rec.extend_from_slice(&0o100644u32.to_le_bytes());
        rec.extend_from_slice(&off.to_le_bytes());
        rec.extend_from_slice(name_bytes);
        writer
            .write_all(&rec)
            .map_err(|e| format!("写入中央目录失败: {e}"))?;
        cd_size += rec.len() as u64;
    }

    let count = central.len() as u16;
    let mut eocd = Vec::with_capacity(22);
    eocd.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&count.to_le_bytes());
    eocd.extend_from_slice(&count.to_le_bytes());
    eocd.extend_from_slice(&(cd_size as u32).to_le_bytes());
    eocd.extend_from_slice(&(cd_offset as u32).to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    writer
        .write_all(&eocd)
        .and_then(|_| writer.flush())
        .map_err(|e| format!("写入压缩包尾失败: {e}"))?;
    drop(writer);

    let bytes = fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    Ok(ZipReport {
        entries: central.len(),
        bytes,
        path: out.display().to_string(),
    })
}

/// 从压缩包里解出全部条目（仅测试与校验用，store 方式解析很简单）。
#[cfg(test)]
pub fn read_zip_entries(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let data = fs::read(path).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 30 <= data.len() {
        let sig = u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
        if sig != 0x0403_4B50 {
            break;
        }
        let method = u16::from_le_bytes(data[i + 8..i + 10].try_into().unwrap());
        let crc = u32::from_le_bytes(data[i + 14..i + 18].try_into().unwrap());
        let csize = u32::from_le_bytes(data[i + 18..i + 22].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes(data[i + 26..i + 28].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(data[i + 28..i + 30].try_into().unwrap()) as usize;
        let name_start = i + 30;
        let name = String::from_utf8_lossy(&data[name_start..name_start + name_len]).to_string();
        let body_start = name_start + name_len + extra_len;
        let body = data[body_start..body_start + csize].to_vec();
        if method != 0 {
            return Err(format!("测试只支持 store 方式，遇到 {method}"));
        }
        if crc32(&body) != crc {
            return Err(format!("CRC 校验失败: {name}"));
        }
        out.push((name, body));
        i = body_start + csize;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        // 走统一的临时目录工厂：受限沙箱里 %TEMP% 可能不可写，
        // 工厂会退到 target/test-tmp/（跟随工作区）。
        crate::test_support::temp_root(tag)
    }

    #[test]
    fn crc32_matches_known_value() {
        // "123456789" 的 CRC-32 是业界标准测例
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn dos_datetime_is_legal() {
        let (t, d) = dos_datetime(1_700_000_000);
        assert!(t > 0 && d > 0);
        // 年份字段在 1980..=2107 之间
        let year = 1980 + (d >> 9);
        assert!(year >= 1980 && year <= 2107);
    }

    #[test]
    fn zip_roundtrip_keeps_content_and_nested_paths() {
        let dir = temp_dir("roundtrip");
        fs::create_dir_all(dir.join("sub/deep")).unwrap();
        fs::write(dir.join("a.md"), "# 标题\n中文内容\n").unwrap();
        fs::write(dir.join("sub/b.md"), "bbb").unwrap();
        fs::write(dir.join("sub/deep/c.txt"), "ccc").unwrap();
        // 点开头文件应被跳过
        fs::write(dir.join(".hidden"), "nope").unwrap();

        let out = dir.join("out.zip");
        let report = zip_dir(&dir, &out).unwrap();
        assert_eq!(report.entries, 3);
        assert!(report.bytes > 0);

        let entries = read_zip_entries(&out).unwrap();
        assert_eq!(entries.len(), 3);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"a.md"));
        assert!(names.contains(&"sub/b.md"));
        assert!(names.contains(&"sub/deep/c.txt"));
        let md = entries.iter().find(|(n, _)| n == "a.md").unwrap();
        assert_eq!(md.1, "# 标题\n中文内容\n".as_bytes());

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn zip_rejects_missing_dir() {
        let report = zip_dir(Path::new("不存在的目录-xyz"), Path::new("x.zip"));
        assert!(report.is_err());
    }

    #[test]
    fn civil_from_days_handles_epoch() {
        // 1970-01-01
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        // 2000-01-01 + 60 天 = 2000-03-01（闰年，2 月有 29 天）
        assert_eq!(civil_from_days(11_017), (2000, 3, 1));
    }
}
