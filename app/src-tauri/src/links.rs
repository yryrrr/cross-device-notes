//! R8 轻量知识组织：`#tag` 标签与 `[[wiki-link]]` 双链的**纯本地解析**。
//!
//! 设计底线（对齐需求 R8「可验证的边界」）：
//! - 标签与双链**全部从 Markdown 正文解析**，不引入必须维护的侧车数据库作为真相。
//!   这里产出的只是可随时丢弃重建的索引（`.note-app/index.sqlite` 里的两张表）。
//! - 不做块级引用、不做可视化图谱（需求明确「不要求」）。
//!
//! 解析规则（刻意保守，宁可漏判也不要错判）：
//! - `#tag` 必须是**词首**：前面只能是行首、空白或标点；因此 `example.com/a#b`、
//!   `# 标题`、`## 二级标题`、`C#` 都不会被误判成标签。
//! - 代码块（``` / ~~~ 围栏）与行内代码（`` ` ``）里的内容一律不解析——
//!   否则贴一段 shell 脚本就会冒出一堆假标签。
//! - 标签字符集 = 字母 / 数字 / CJK / `_` / `-` / `/`；遇到其他字符即终止。
//! - `[[目标]]` 与 `[[目标|别名]]` 都算链接；`![[目标]]`（嵌入）同样计入。

use serde::{Deserialize, Serialize};

/// 一条解析出来的双链引用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WikiLink {
    /// 原始目标文本（未归一化，用于展示与兜底匹配）
    pub target: String,
    /// 归一化目标（小写、去 `.md`、`\`→`/`、压缩空白），用于索引匹配
    pub slug: String,
}

/// 把一段 Markdown 正文切成「代码区」与「正文区」的掩码。
///
/// 返回与 `content` 等长的 bool 向量，`true` 表示该字节落在代码区内，
/// 解析标签/双链时应跳过。逐字节掩码比「先切块再拼回」更不容易出错。
///
/// 注意：全程按**字节**推进，只在确认是字符边界时才做字符串切片——
/// 中文正文里按字节随意切片会 panic（`byte index is not a char boundary`）。
fn code_mask(content: &str) -> Vec<bool> {
    let bytes = content.as_bytes();
    let mut mask = vec![false; bytes.len()];

    let mut i = 0usize;
    let mut fence: Option<(u8, usize)> = None; // (围栏字符, 围栏长度)

    while i < bytes.len() {
        if fence.is_some() {
            // 已在围栏内：逐行找闭合围栏
            let (fch, flen) = fence.unwrap();
            mask[i] = true;
            if is_line_start(bytes, i) {
                let (indent, ch, run) = fence_run(bytes, i);
                if ch == fch && run >= flen && indent <= 3 {
                    // 闭合行整行标记
                    let end = line_end(bytes, i);
                    mask[i..end].fill(true);
                    fence = None;
                    i = end;
                    continue;
                }
            }
            i += 1;
            continue;
        }

        // 不在围栏内：行首且缩进 ≤3 处出现 ``` / ~~~ 则开启围栏
        if is_line_start(bytes, i) {
            let (indent, ch, run) = fence_run(bytes, i);
            if (ch == b'`' || ch == b'~') && run >= 3 && indent <= 3 {
                fence = Some((ch, run));
                let end = line_end(bytes, i);
                mask[i..end].fill(true);
                i = end;
                continue;
            }
        }

        // 行内代码：成对等长反引号串，不跨行
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|b| **b == b'`').count();
            if let Some(close) = find_closing_backticks(bytes, i + run, run) {
                mask[i..close + run].fill(true);
                i = close + run;
                continue;
            }
            // 没有闭合：整段当普通文本处理
            i += run;
            continue;
        }

        i += 1;
    }

    mask
}

/// 行首判定：`i` 是 0，或前一个字节是换行。
fn is_line_start(bytes: &[u8], i: usize) -> bool {
    i == 0 || bytes[i - 1] == b'\n'
}

/// 在行首 `i` 处读出（缩进空格数, 围栏字符, 连续字符数）。
fn fence_run(bytes: &[u8], i: usize) -> (usize, u8, usize) {
    let mut indent = 0usize;
    let mut j = i;
    while j < bytes.len() && bytes[j] == b' ' {
        indent += 1;
        j += 1;
    }
    let ch = bytes.get(j).copied().unwrap_or(0);
    if ch != b'`' && ch != b'~' {
        return (indent, ch, 0);
    }
    let run = bytes[j..].iter().take_while(|b| **b == ch).count();
    (indent, ch, run)
}

/// 从行首 `i` 到该行结束（含换行符）的字节偏移。
fn line_end(bytes: &[u8], i: usize) -> usize {
    bytes[i..]
        .iter()
        .position(|b| *b == b'\n')
        .map(|off| i + off + 1)
        .unwrap_or(bytes.len())
}

/// 从 `from` 开始找长度恰为 `run` 的反引号串（不跨行），返回其起始字节偏移。
fn find_closing_backticks(bytes: &[u8], from: usize, run: usize) -> Option<usize> {
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            return None;
        }
        if bytes[i] == b'`' {
            let r = bytes[i..].iter().take_while(|b| **b == b'`').count();
            if r == run {
                return Some(i);
            }
            i += r;
            continue;
        }
        i += 1;
    }
    None
}

/// 判断字符是否可作为标签的一部分。
fn is_tag_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-' || c == '/'
}

/// 标签前一个字符是否允许开启一个标签（词首判定）。
fn allowed_before_tag(c: Option<char>) -> bool {
    match c {
        None => true,
        Some(ch) => ch.is_whitespace() || is_punct_boundary(ch),
    }
}

/// 标点边界：这些字符后面可以起一个新标签。
fn is_punct_boundary(c: char) -> bool {
    matches!(
        c,
        '(' | '（'
            | '['
            | '【'
            | '{'
            | '"'
            | '\''
            | '“'
            | '‘'
            | '<'
            | '《'
            | '、'
            | '，'
            | '。'
            | '；'
            | '：'
            | '！'
            | '？'
            | ','
            | ';'
            | ':'
            | '!'
            | '?'
            | '|'
            | '='
            | '+'
            | '*'
            | '/'
    )
}

/// 从正文中解析全部标签（已去重，保持出现顺序）。
pub fn extract_tags(content: &str) -> Vec<String> {
    let mask = code_mask(content);
    let chars: Vec<(usize, char)> = content.char_indices().collect();
    let mut out: Vec<String> = Vec::new();

    let mut idx = 0usize;
    while idx < chars.len() {
        let (byte_pos, c) = chars[idx];

        // 跳过代码区
        if mask.get(byte_pos).copied().unwrap_or(false) {
            idx += 1;
            continue;
        }

        if c != '#' {
            idx += 1;
            continue;
        }

        // 词首判定：看前一个非掩码字符
        let prev = if idx == 0 {
            None
        } else {
            Some(chars[idx - 1].1)
        };
        // 行首特判：`#` 后紧跟空格/行尾 → 是标题标记，不是标签
        let next = chars.get(idx + 1).map(|(_, ch)| *ch);
        if matches!(next, None | Some(' ' | '\t' | '\n' | '\r' | '#')) {
            idx += 1;
            continue;
        }
        if !allowed_before_tag(prev) {
            idx += 1;
            continue;
        }

        // 收集标签字符
        let mut j = idx + 1;
        let mut tag = String::new();
        while j < chars.len() {
            let (bp, ch) = chars[j];
            if mask.get(bp).copied().unwrap_or(false) || !is_tag_char(ch) {
                break;
            }
            tag.push(ch);
            j += 1;
        }

        // 纯数字（如 `#123`）不算标签，避免把编号/issue 号当标签
        let has_alpha = tag.chars().any(|ch| ch.is_alphabetic());
        if !tag.is_empty() && has_alpha && !out.iter().any(|t| t == &tag) {
            out.push(tag);
        }
        idx = j.max(idx + 1);
    }

    out
}

/// 归一化双链目标：小写、`\`→`/`、去 `.md` 后缀、压缩空白。
///
/// 先去后缀还是先小写很关键：`.MD` / `.Md` 也必须被去掉，
/// 所以先统一小写再剥后缀。
pub fn normalize_target(target: &str) -> String {
    let lowered = target.trim().replace('\\', "/").to_lowercase();
    let lowered = lowered.strip_suffix(".md").unwrap_or(&lowered).to_string();
    let t = lowered.trim();
    // 压缩连续空白
    let mut out = String::with_capacity(t.len());
    let mut last_space = false;
    for ch in t.chars() {
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out
}

/// 从正文中解析全部 `[[wiki-link]]`（去重，保持出现顺序）。
pub fn extract_wikilinks(content: &str) -> Vec<WikiLink> {
    let mask = code_mask(content);
    let bytes = content.as_bytes();
    let mut out: Vec<WikiLink> = Vec::new();
    let mut i = 0usize;

    while i + 1 < bytes.len() {
        if mask.get(i).copied().unwrap_or(false) {
            i += 1;
            continue;
        }
        if bytes[i] == b'[' && bytes[i + 1] == b'[' {
            // 找闭合的 ]]
            let start = i + 2;
            let mut j = start;
            let mut close = None;
            while j + 1 < bytes.len() {
                if mask.get(j).copied().unwrap_or(false) {
                    break;
                }
                if bytes[j] == b'[' || bytes[j] == b'\n' {
                    break;
                }
                if bytes[j] == b']' && bytes[j + 1] == b']' {
                    close = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(cj) = close {
                let raw = &content[start..cj];
                // `[[目标|别名]]` 只取目标
                let target = raw.split('|').next().unwrap_or(raw).trim().to_string();
                if !target.is_empty() {
                    let slug = normalize_target(&target);
                    if !slug.is_empty() && !out.iter().any(|l| l.slug == slug) {
                        out.push(WikiLink { target, slug });
                    }
                }
                i = cj + 2;
                continue;
            }
        }
        i += 1;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_basic_tags() {
        let body = "# 标题\n\n今天 #工作 和 #生活-琐事 ，还有 #项目/子项目。";
        let tags = extract_tags(body);
        assert_eq!(tags, vec!["工作", "生活-琐事", "项目/子项目"]);
    }

    #[test]
    fn ignores_headings_and_code() {
        let body = "## 二级标题\n\n```bash\n# 这是注释不是标签\necho #foo\n```\n\n行内 `#bar` 也不算。\n最后 #真标签";
        let tags = extract_tags(body);
        assert_eq!(tags, vec!["真标签"]);
    }

    #[test]
    fn ignores_url_fragments_and_csharp() {
        let body = "见 https://example.com/page#section 以及 C# 语言，还有 #123 编号。真标签 #rust";
        let tags = extract_tags(body);
        assert_eq!(tags, vec!["rust"]);
    }

    #[test]
    fn tag_dedup_preserves_order() {
        let body = "#b #a #b #a";
        assert_eq!(extract_tags(body), vec!["b", "a"]);
    }

    #[test]
    fn extract_wikilinks_with_alias() {
        let body = "参见 [[会议记录]] 与 [[项目计划|计划]]，还有 ![[图片.png]]。";
        let links = extract_wikilinks(body);
        assert_eq!(links.len(), 3);
        assert_eq!(links[0].target, "会议记录");
        assert_eq!(links[1].slug, "项目计划");
        assert_eq!(links[2].target, "图片.png");
    }

    #[test]
    fn wikilinks_skip_code() {
        let body = "```\n[[不该解析]]\n```\n\n`[[也不该]]` 和 [[该解析]]";
        let links = extract_wikilinks(body);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target, "该解析");
    }

    #[test]
    fn normalize_target_rules() {
        assert_eq!(normalize_target("  会议记录.MD "), "会议记录");
        assert_eq!(normalize_target("Dir\\Sub\\Note"), "dir/sub/note");
        assert_eq!(normalize_target("A   B"), "a b");
    }
}
