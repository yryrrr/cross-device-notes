//! R6 全局快速捕捉：一步把灵感写入笔记库。
//!
//! 设计要点（对齐需求 R6「Cmd/Ctrl+Shift+Space 浮层，一步完成」）：
//! - 捕捉不弹文件选择、不要求先选库，直接落到**当日速记文件** `速记/YYYY-MM-DD.md`。
//! - 以时间戳列表项追加，保证同一天多次捕捉聚合在一处，且天然是纯 Markdown。
//! - 浮层由前端渲染；这里只负责「写入」这一确定性的落盘逻辑（可单测）。

use std::fs;
use std::path::{Path, PathBuf};


/// 速记子目录名（相对库根）。
pub const CAPTURE_DIR: &str = "速记";

/// 捕捉结果的落盘信息。
#[derive(Debug, Clone, serde::Serialize)]
pub struct CaptureResult {
    /// 写入的相对路径（如 `速记/2026-11-30.md`）
    pub path: String,
    /// 追加到的行号（从 1 开始）
    pub line: usize,
}

fn now_parts() -> (String, String) {
    // 不引入 chrono：用 SystemTime 换算 UTC+8 的日期与时间
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let local = secs + 8 * 3600; // Asia/Shanghai，无夏令时
    let days = local.div_euclid(86_400);
    let secs_of_day = local.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hh = secs_of_day / 3600;
    let mm = (secs_of_day % 3600) / 60;
    (
        format!("{y:04}-{m:02}-{d:02}"),
        format!("{hh:02}:{mm:02}"),
    )
}

/// Howard Hinnant 的 days→civil 算法（1970-01-01 起的天数转年月日）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn capture_path(root: &Path, date: &str) -> PathBuf {
    root.join(CAPTURE_DIR).join(format!("{date}.md"))
}

/// 把一段文本追加到当日速记文件。
///
/// 行为：
/// - 文件不存在时创建，并写 `# YYYY-MM-DD` 标题。
/// - 每条捕捉写成 `- HH:MM 内容`，多行内容按续行缩进保留。
/// - 返回写入的相对路径与行号，供前端做「已保存」反馈。
pub fn capture(root: &str, text: &str) -> Result<CaptureResult, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("捕捉内容为空".to_string());
    }
    let root_path = PathBuf::from(root);
    let (date, time) = now_parts();
    let path = capture_path(&root_path, &date);

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建速记目录失败: {e}"))?;
    }

    let mut body = if path.exists() {
        fs::read_to_string(&path).map_err(|e| format!("读取速记文件失败: {e}"))?
    } else {
        format!("# {date}\n\n")
    };
    if !body.ends_with('\n') {
        body.push('\n');
    }

    // 单行 -> `- HH:MM text`；多行 -> 首行带 bullet，后续行缩进两空格保持同一列表项
    let mut lines = trimmed.lines();
    let mut entry = format!("- {time} {}", lines.next().unwrap_or(""));
    for line in lines {
        entry.push_str("\n  ");
        entry.push_str(line);
    }
    body.push_str(&entry);
    body.push('\n');

    let line = body.lines().count();
    fs::write(&path, &body).map_err(|e| format!("写入速记文件失败: {e}"))?;

    Ok(CaptureResult {
        path: format!("{CAPTURE_DIR}/{date}.md"),
        line,
    })
}

/// 列出可浏览的速记文件（按文件名倒序 = 日期倒序）。
pub fn list_captures(root: &str) -> Result<Vec<String>, String> {
    let dir = PathBuf::from(root).join(CAPTURE_DIR);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let entries = fs::read_dir(&dir).map_err(|e| format!("读取速记目录失败: {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("md") {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                out.push(format!("{CAPTURE_DIR}/{name}"));
            }
        }
    }
    out.sort();
    out.reverse();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempVault {
        root: PathBuf,
    }

    impl TempVault {
        fn new(tag: &str) -> Self {
            // 走 test_support：%TEMP% 不可写时自动退到 target/test-tmp
            let dir = crate::test_support::temp_root(&format!("cap-{tag}"));
            Self { root: dir }
        }
        fn root_str(&self) -> String {
            self.root.to_string_lossy().to_string()
        }
    }

    impl Drop for TempVault {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn capture_creates_daily_file_with_header() {
        let t = TempVault::new("create");
        let r = t.root_str();
        let res = capture(&r, "第一条灵感").unwrap();
        assert!(res.path.starts_with(CAPTURE_DIR));
        assert!(res.path.ends_with(".md"));
        let body = fs::read_to_string(t.root.join(&res.path)).unwrap();
        assert!(body.starts_with("# "), "缺少日期标题: {body}");
        assert!(body.contains("第一条灵感"));
    }

    #[test]
    fn capture_appends_multiple_entries() {
        let t = TempVault::new("append");
        let r = t.root_str();
        capture(&r, "第一条").unwrap();
        let second = capture(&r, "第二条").unwrap();
        let body = fs::read_to_string(t.root.join(&second.path)).unwrap();
        assert!(body.contains("第一条"));
        assert!(body.contains("第二条"));
        // 第二条的行号更大
        assert!(second.line >= 4);
    }

    #[test]
    fn capture_rejects_empty_text() {
        let t = TempVault::new("empty");
        assert!(capture(&t.root_str(), "   ").is_err());
    }

    #[test]
    fn capture_preserves_multiline_as_single_item() {
        let t = TempVault::new("multi");
        let r = t.root_str();
        let res = capture(&r, "第一行\n第二行").unwrap();
        let body = fs::read_to_string(t.root.join(&res.path)).unwrap();
        // 续行缩进两空格，不产生新的 bullet
        assert!(body.contains("\n  第二行"));
        assert_eq!(body.matches("- ").count(), 1, "多行内容被拆成了多个列表项");
    }

    #[test]
    fn list_captures_returns_newest_first() {
        let t = TempVault::new("list");
        let r = t.root_str();
        // 造两个不同日期的速记文件
        fs::create_dir_all(t.root.join(CAPTURE_DIR)).unwrap();
        fs::write(t.root.join(CAPTURE_DIR).join("2026-01-01.md"), "# old\n").unwrap();
        fs::write(t.root.join(CAPTURE_DIR).join("2026-02-01.md"), "# new\n").unwrap();
        let list = list_captures(&r).unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[0].ends_with("2026-02-01.md"), "未按日期倒序: {list:?}");
    }

    #[test]
    fn civil_from_days_matches_known_dates() {
        // 1970-01-01 = day 0
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        // 2026-11-30 = 20787 天（1970-01-01 起算）
        assert_eq!(civil_from_days(20_787), (2026, 11, 30));
        // 闰年边界：2024-02-29
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }
}
