//! 把正文里的「网络图片 / 内联 base64 图片」搬进笔记自己的图片文件夹，并改写为相对路径。
//!
//! 为什么单独做：需求是「插进来的图片一定要落在库里、用库内地址引用」——只有落盘
//! 才能随库一起打包搬走，也才不会因为原站删图、断网、剪贴板残留失效。粘贴路径在
//! 前端即时处理；这个模块负责**存量笔记**：用户早期粘进来的 `![](https://...)` 或
//! `![](data:image/png;base64,...)` 一键改写。
//!
//! 落点：图片进 `笔记名.assets/`（与笔记同目录），正文里写成 `./笔记名.assets/xxx`
//! ——相对的是笔记自己所在目录，换设备、搬库都不用改。
//!
//! 边界：只在用户显式调用时跑（要联网、可能很慢），不做后台定时任务；单张失败
//! 不阻断整篇，逐条回报失败原因，让用户自己决定要不要手工处理。

use std::fs;

use crate::attachments;

/// 单篇本地化的结果。
#[derive(Debug, Clone, serde::Serialize)]
pub struct LocalizeReport {
    /// 成功改写的图片数
    pub replaced: usize,
    /// 已经是库内相对路径、无需处理的图片数
    pub skipped: usize,
    /// 失败但保留原样（网络错误、超限等），附原始地址便于排查
    pub failed: Vec<Failure>,
    /// 正文是否被改动（决定前端要不要重新载入编辑器）
    pub changed: bool,
    /// 改写后的完整正文（前端可直接拿来替换编辑器内容）
    pub body: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Failure {
    pub source: String,
    pub error: String,
}

/// 图片地址是否属于「该搬进库里」的类型。
fn needs_localize(src: &str) -> bool {
    let s = src.trim();
    s.starts_with("http://") || s.starts_with("https://") || s.starts_with("data:")
}

/// 在一段 Markdown 里找出所有图片地址的位置区间（只看地址本身，不含 `![](` ）。
///
/// 手写扫描而不是正则：`data:` 地址可能长达数百 KB，正则引擎在这上面回溯会把
/// 内存和 CPU 拖死；线性扫描对两种写法都够用。
///
/// 支持的写法：`![alt](src)`、`![alt](<src>)`、`![alt](src "title")`、
/// `<img src="src">` / `<img src='src'>`（Typora 里常见的 HTML 图片）。
fn find_image_sources(body: &str) -> Vec<(usize, usize)> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        // ---- Markdown 语法：![alt](src) ----
        if bytes[i] == b'!' && bytes[i + 1] == b'[' {
            // 先跳过 alt 文本，找到配对的 `]`
            let mut j = i + 2;
            let mut depth = 1usize;
            while j < bytes.len() {
                match bytes[j] {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            if j + 1 < bytes.len() && bytes[j + 1] == b'(' {
                if let Some((start, end)) = parse_link_target(body, j + 2) {
                    out.push((start, end));
                    i = end;
                    continue;
                }
            }
            i += 2;
            continue;
        }
        // ---- HTML 语法：<img src="..."> ----
        if bytes[i] == b'<' && body[i..].starts_with("<img") {
            if let Some((start, end)) = parse_html_img_src(body, i) {
                out.push((start, end));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// 解析 `( ... )` 里的目标地址，返回地址在原文中的字节区间。
/// 已跳过尖括号包裹与 `"title"` 尾巴。
fn parse_link_target(body: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = body.as_bytes();
    let mut i = from;
    while i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'<' {
        let start = i + 1;
        let mut j = start;
        while j < bytes.len() && bytes[j] != b'>' {
            j += 1;
        }
        if j < bytes.len() {
            return Some((start, j));
        }
        return None;
    }
    let start = i;
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    // 地址在 `)` 或空白（title 之前）结束
                    let mut end = i;
                    while end > start && (bytes[end - 1] as char).is_whitespace() {
                        end -= 1;
                    }
                    return if end > start { Some((start, end)) } else { None };
                }
                depth -= 1;
            }
            b' ' | b'\t' | b'\n' if depth == 0 => {
                return Some((start, i));
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 解析 `<img ... src="...">`，返回地址区间。
fn parse_html_img_src(body: &str, at: usize) -> Option<(usize, usize)> {
    let rest = &body[at..];
    let close = rest.find('>')?;
    let tag = &rest[..close];
    let lower = tag.to_ascii_lowercase();
    let idx = lower.find("src=")?;
    let after = &tag[idx + 4..];
    let after_trim = after.trim_start();
    let offset = after.len() - after_trim.len();
    let bytes = after_trim.as_bytes();
    let (q, start_off) = match bytes.first() {
        Some(b'"') => (b'"', 1),
        Some(b'\'') => (b'\'', 1),
        _ => (0u8, 0),
    };
    let value = &after_trim[start_off..];
    let end_rel = if q == 0 {
        value
            .find(|c: char| c.is_whitespace())
            .unwrap_or(value.len())
    } else {
        value.find(q as char)?
    };
    let start = at + idx + 4 + offset + start_off;
    Some((start, start + end_rel))
}

/// 把一篇笔记里所有远程/内联图片搬进它的 `.assets/` 并改写为相对路径。
///
/// 返回改写后的正文与统计；**不落盘**，由调用方（命令层）决定何时写回，
/// 方便前端先给用户看结果再保存。
pub fn localize_body(root: &str, note_rel_path: &str, body: &str) -> LocalizeReport {
    let ranges = find_image_sources(body);
    let mut replaced = 0usize;
    let mut skipped = 0usize;
    let mut failed = Vec::new();
    // 从后往前替换：前面的区间下标不受影响
    let mut out = body.to_string();
    for (start, end) in ranges.into_iter().rev() {
        let src = &out[start..end];
        if !needs_localize(src) {
            skipped += 1;
            continue;
        }
        match attachments::localize_source(root, note_rel_path, src, "") {
            Ok(imported) => {
                // rel_path 是库根相对的；正文里要的是相对**笔记目录**的写法
                out.replace_range(start..end, &imported.markdown_path());
                replaced += 1;
            }
            Err(e) => failed.push(Failure {
                source: shorten(src),
                error: e,
            }),
        }
    }
    LocalizeReport {
        replaced,
        skipped,
        failed,
        changed: replaced > 0,
        body: out,
    }
}

/// `data:` 地址可能几十万字符，塞进错误信息里没法看。
fn shorten(src: &str) -> String {
    let s = src.trim();
    if s.len() <= 120 {
        return s.to_string();
    }
    format!("{}…（共 {} 字符）", &s[..120.min(s.len())], s.len())
}

/// 直接对一个笔记文件做本地化并写回磁盘（命令层用）。
pub fn localize_note(root: &str, rel_path: &str) -> Result<LocalizeReport, String> {
    let body = crate::vault::read_note(root, rel_path)?;
    let report = localize_body(root, rel_path, &body);
    if report.changed {
        // 走统一写入链路：快照历史 + 更新索引/FTS/标签/双链 + CRDT
        crate::write_note_at(root, rel_path, &report.body)?;
    }
    Ok(report)
}

/// 扫描整个库，找到所有「正文里还有远程图片」的笔记（只读，供前端提示）。
pub fn scan_notes_with_remote_images(root: &str) -> Result<Vec<String>, String> {
    let root_path = std::path::PathBuf::from(root);
    let mut files = Vec::new();
    crate::vault::collect_md_files(&root_path, &root_path, &mut files);
    let mut hits = Vec::new();
    for path in files {
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        let has = find_image_sources(&body)
            .into_iter()
            .any(|(s, e)| needs_localize(&body[s..e]));
        if !has {
            continue;
        }
        let rel = path
            .strip_prefix(&root_path)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if !rel.is_empty() {
            hits.push(rel);
        }
    }
    hits.sort();
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempRoot {
        dir: PathBuf,
    }

    impl TempRoot {
        fn new(tag: &str) -> Self {
            Self {
                dir: crate::test_support::temp_root(&format!("localize-{tag}")),
            }
        }
        fn root(&self) -> String {
            self.dir.display().to_string()
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn finds_markdown_and_html_image_sources() {
        let body = "a ![](./attachments/x.png) b ![图](https://e.com/y.png \"标题\") \
                    c <img src=\"https://e.com/z.png\" width=20> d ![](<https://e.com/w.png>)";
        let found: Vec<&str> = find_image_sources(body)
            .into_iter()
            .map(|(s, e)| &body[s..e])
            .collect();
        assert_eq!(
            found,
            vec![
                "./attachments/x.png",
                "https://e.com/y.png",
                "https://e.com/z.png",
                "https://e.com/w.png"
            ]
        );
    }

    #[test]
    fn rewrites_inline_data_url_and_keeps_local_links() {
        let t = TempRoot::new("data");
        crate::vault::create_vault(&t.root()).unwrap();
        let body = "![a](./attachments/keep.png)\n\n![b](data:image/png;base64,aGVsbG8=)\n";
        crate::vault::write_note(&t.root(), "笔记.md", body).unwrap();
        let report = localize_body(&t.root(), "笔记.md", body);
        assert_eq!(report.replaced, 1);
        assert_eq!(report.skipped, 1);
        assert!(report.failed.is_empty());
        assert!(report.changed);
        assert!(report.body.contains("./attachments/keep.png"), "本地链接不该被动");
        assert!(!report.body.contains("data:image"), "内联地址应被替换掉");
        // 图片落在**笔记自己**的文件夹里，正文写相对笔记目录的路径
        assert!(
            report.body.contains("./笔记.assets/"),
            "应写进笔记同名文件夹，实际: {}",
            report.body
        );
        let listed = attachments::list(&t.root()).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].note_path.as_deref(), Some("笔记.md"));
    }

    #[test]
    fn failure_is_reported_without_breaking_rest_of_document() {
        let t = TempRoot::new("fail");
        // 非 http/data 之外的远程地址会失败（这里用一个必然失败的 http 地址端口）
        let body = "![x](data:image/png;base64,bm90LWJhc2U2NA==) ![y](https://127.0.0.1:1/none.png)";
        let report = localize_body(&t.root(), "笔记.md", body);
        assert_eq!(report.replaced, 1, "第一张应成功");
        assert_eq!(report.failed.len(), 1, "第二张应记入失败");
        assert!(report.body.contains("127.0.0.1"), "失败的地址必须原样保留");
    }

    #[test]
    fn scan_finds_notes_still_pointing_at_the_network() {
        let t = TempRoot::new("scan");
        let root = t.root();
        crate::vault::create_vault(&root).unwrap();
        fs::write(t.dir.join("a.md"), "# A\n\n![](https://e.com/a.png)\n").unwrap();
        fs::write(t.dir.join("b.md"), "# B\n\n![](./attachments/b.png)\n").unwrap();
        let hits = scan_notes_with_remote_images(&root).unwrap();
        assert_eq!(hits, vec!["a.md".to_string()]);
    }
}
