//! 附件（图片等）导入与本地管理（R2「图片」场景 + R4「数据所有权」的落地部分）。
//!
//! 设计取舍：
//! - **图片跟着笔记走**：每篇笔记有自己的图片文件夹，与笔记**同目录、同名**，后缀
//!   `.assets`。`周报/50周.md` 的图片就放 `周报/50周.assets/`。
//!   这样在资源管理器里「笔记 + 它的图」永远挨着，删笔记顺手删文件夹不会漏，
//!   把整个子目录拷给别人也自带图，不需要再去库根翻 `attachments/`。
//! - **内容寻址命名**：文件落盘名是 `<cid16>-<原文件名>`，`cid16` = 内容 SHA-256 的前
//!   16 个十六进制字符。同内容重复粘贴直接命中已有文件（天然去重），不同内容即使
//!   同名也不会互相覆盖 —— 这就同时解决了「重名安全」和「同步冲突」两件事：附件是
//!   不可变的，永远不存在两端各改一半需要合并的情况。
//! - **正文里是相对路径**：写 `./50周.assets/<cid16>-<name>`，相对的是笔记自己所在
//!   的目录，跨设备、换盘符、整个库搬家都不需要改。
//! - **不引入侧车数据库**：图片文件夹本身是唯一真相，`cid` 直接编码在文件名里，
//!   不需要额外索引就能判断「这个文件对应哪份内容」。
//!
//! 兼容：早期版本把图片全放在库根 `attachments/`（相对路径 `./attachments/...`）。
//! 那批文件原样保留、原样可读可同步，只是新粘贴的图不再往里塞（见 `attachment_dir`）。
//!
//! 边界：不做图片压缩/转码（那会改变用户原始数据，违背 R4）；不删除孤儿附件
//! （正文里可能还有引用，删除权交给用户）。

use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;
use sha2::{Digest, Sha256};

use crate::vault::ATTACHMENTS_DIR;

/// 导入结果，直接交给前端拼 Markdown。
#[derive(Debug, Clone, serde::Serialize)]
pub struct Imported {
    /// 落盘文件名（不含目录）
    pub name: String,
    /// 相对库根路径，例如 `周报/50周.assets/3f2a...-图.png`
    pub rel_path: String,
    /// 可直接插入正文的 Markdown 片段（相对**笔记所在目录**的路径）
    pub markdown: String,
    /// 内容 id（SHA-256 前 16 位）
    pub cid: String,
    /// 字节数
    pub size: usize,
    /// 命中已有文件（同内容已存在，未重复写盘）
    pub deduped: bool,
}

/// 附件条目信息（列表 / 同步用）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AttachmentInfo {
    pub name: String,
    /// 相对库根路径（用 `/` 分隔），同步与删除都按它定位
    pub rel_path: String,
    pub cid: Option<String>,
    pub size: u64,
    /// 是否图片（前端决定用 `<img>` 预览还是文件链接）
    pub image: bool,
    /// 宿主笔记的库内相对路径（例如 `周报/50周.md`）；库根 `attachments/` 里的
    /// 历史附件为 `None`
    pub note_path: Option<String>,
    /// 宿主笔记的标题（列表里给人看，避免一屏 `cid-xxx.png`）
    pub note_title: Option<String>,
}

/// 图片文件夹的后缀：`50周.md` → `50周.assets`
pub const ASSETS_SUFFIX: &str = ".assets";

impl Imported {
    /// 写进正文的「相对笔记目录」路径，不带 `![]()` 外壳。
    ///
    /// 存量本地化（`localize.rs`）拿到的是 `rel_path`（库根相对），但正文里
    /// 必须写相对笔记目录的形式，这里统一给出，免得两处各算一遍算错。
    pub fn markdown_path(&self) -> String {
        let (dir, name) = self
            .rel_path
            .rsplit_once('/')
            .map(|(d, n)| (d, n))
            .unwrap_or(("", self.rel_path.as_str()));
        let last = dir.rsplit('/').next().unwrap_or(dir);
        if last.is_empty() {
            format!("./{name}")
        } else {
            format!("./{last}/{name}")
        }
    }
}

/// 由笔记路径推出它专属的图片文件夹名。
///
/// 取笔记文件名去 `.md` 再加 `.assets`，与笔记**同目录**。用文件名而不是标题：
/// 标题随时可能改（`# 周报` → `# 本周周报`），文件名是稳定的磁盘身份，改标题
/// 不会让文件夹与引用失联。
pub fn assets_name(note_rel_path: &str) -> String {
    let name = note_rel_path
        .rsplit('/')
        .next()
        .unwrap_or(note_rel_path);
    let stem = name.strip_suffix(".md").unwrap_or(name);
    let stem = if stem.is_empty() { "note" } else { stem };
    format!("{stem}{ASSETS_SUFFIX}")
}

/// 图片文件夹的库内相对路径：`周报/50周.md` → `周报/50周.assets`。
pub fn assets_rel(note_rel_path: &str) -> String {
    let dir = note_rel_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let name = assets_name(note_rel_path);
    if dir.is_empty() {
        name
    } else {
        format!("{dir}/{name}")
    }
}

/// 图片文件夹的绝对路径。
pub fn assets_dir_for(root: &Path, note_rel_path: &str) -> PathBuf {
    root.join(assets_rel(note_rel_path).replace('/', std::path::MAIN_SEPARATOR_STR))
}

/// 历史附件目录（库根 `attachments/`）。
///
/// 新版本不再往里写，但**必须继续读**：老笔记的正文里是 `./attachments/xxx.png`，
/// 那批文件就在这儿。删除/规范化/同步也都要覆盖它。
pub fn attachment_dir(root: &Path) -> PathBuf {
    root.join(ATTACHMENTS_DIR)
}

/// 解析「这篇笔记的图片应该放哪儿」：有笔记走同名 `.assets`，没有（例如从
/// 附件面板直接导入）退回历史 `attachments/`。
fn target_dir(root: &Path, note_rel_path: &str) -> PathBuf {
    if note_rel_path.trim().is_empty() {
        attachment_dir(root)
    } else {
        assets_dir_for(root, note_rel_path)
    }
}

/// 落盘目录的库内相对路径（`Imported.rel_path` 的前半段）。
fn target_dir_rel(note_rel_path: &str) -> String {
    if note_rel_path.trim().is_empty() {
        ATTACHMENTS_DIR.to_string()
    } else {
        assets_rel(note_rel_path)
    }
}

/// 正文里该写的相对路径前缀：与笔记同目录时是 `./50周.assets/`，
/// 历史目录则是 `./attachments/`。
fn markdown_prefix(note_rel_path: &str) -> String {
    let dir = target_dir_rel(note_rel_path);
    // 只有库根一层目录时写成 `./xxx/`，多种一层也仍是相对笔记目录的路径
    match dir.rsplit_once('/') {
        Some((_, last)) => format!("./{last}/"),
        None => format!("./{dir}/"),
    }
}

/// 内容哈希：SHA-256 十六进制小写，取前 16 位（64 bit，足够避免日常碰撞，
/// 又让文件名保持可读）。
fn content_id(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let full = hasher.finalize();
    let hex: String = full.iter().map(|b| format!("{b:02x}")).collect();
    hex[..16].to_string()
}

/// 从内容寻址文件名里取出 `cid`；不是该格式则返回 `None`。
pub fn cid_of(name: &str) -> Option<String> {
    if name.len() < 18 {
        return None;
    }
    let (head, rest) = name.split_at(16);
    if !rest.starts_with('-') {
        return None;
    }
    if !head.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(head.to_ascii_lowercase())
}

/// 只取用户给的最后一个路径段，防止 `../../evil` 之类借文件名穿越。
fn bare_file_name(raw: &str) -> String {
    raw.split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .next_back()
        .unwrap_or("")
        .to_string()
}

/// 拆出扩展名：只把「点后 1..=8 位字母数字」当作扩展名，其余（例如 `a.b.c` 里的
/// `b.c`、或中文标题里的点）都留在主名里，避免误伤。
fn split_ext(name: &str) -> (String, String) {
    match name.rfind('.') {
        Some(idx) if idx > 0 => {
            let ext = &name[idx + 1..];
            if !ext.is_empty() && ext.len() <= 8 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
                return (name[..idx].to_string(), ext.to_ascii_lowercase());
            }
            (name.to_string(), String::new())
        }
        _ => (name.to_string(), String::new()),
    }
}

/// 清理成安全的文件名：去掉路径分隔与 Windows 非法字符、空白折叠成 `-`
/// （Markdown 链接里有空格要转义，直接消掉最省事）、限制长度。
fn sanitize_file_name(raw: &str) -> String {
    let bare = bare_file_name(raw);
    let (stem, ext) = split_ext(&bare);
    let cleaned: String = stem
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_whitespace() => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    // 折叠连续的 '-'，去掉首尾的 '-' 与 '.'
    let mut folded = String::with_capacity(cleaned.len());
    let mut prev_dash = false;
    for c in cleaned.chars() {
        if c == '-' {
            if !prev_dash && !folded.is_empty() {
                folded.push(c);
            }
            prev_dash = true;
        } else {
            folded.push(c);
            prev_dash = false;
        }
    }
    let folded = folded.trim_end_matches('-').to_string();
    // 按字符（不是字节）截断，避免把 UTF-8 切断
    let mut stem: String = folded.chars().take(60).collect();
    if stem.is_empty() {
        stem = "attachment".to_string();
    }
    if ext.is_empty() {
        stem
    } else {
        format!("{stem}.{ext}")
    }
}

/// 内容寻址的最终文件名。
fn target_name(cid: &str, original: &str) -> String {
    format!("{cid}-{}", sanitize_file_name(original))
}

/// 在附件目录里找已有的、内容相同的文件。
///
/// 为什么必须按 `cid` 找而不是按完整文件名：`<cid>-<原名>` 里带着原文件名，
/// 同内容不同原名（`截图.png` 与 `image.png`）会算成两个文件名。只按 cid 前缀
/// 查找才能真正去重——内容是唯一身份，名字只是给人看的。
fn find_by_cid(dir: &Path, cid: &str) -> Option<String> {
    let entries = fs::read_dir(dir).ok()?;
    let prefix = format!("{cid}-");
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(&prefix) && entry.path().is_file() {
            return Some(name);
        }
    }
    None
}

fn ensure_dir(root: &Path, note_rel_path: &str) -> Result<PathBuf, String> {
    let dir = target_dir(root, note_rel_path);
    fs::create_dir_all(&dir).map_err(|e| format!("创建图片文件夹失败: {e}"))?;
    Ok(dir)
}

/// 校验附件名（只允许单层文件名），返回落盘绝对路径。
///
/// `rel_path` 可以是库根相对的完整路径（同步下载时用），也可以是单层文件名
/// （历史接口的写法）。任何含 `..`、绝对路径或反斜杠穿越的写法一律拒绝。
fn join_checked(root: &Path, rel_path: &str) -> Result<PathBuf, String> {
    let rel = rel_path.replace('\\', "/");
    if rel.is_empty() || rel.contains("..") || rel.starts_with('/') || rel.contains(':') {
        return Err(format!("非法的附件路径: {rel_path}"));
    }
    Ok(root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
}

/// 单个附件的大小上限（64 MiB）。
///
/// 为什么要有上限：附件会整份进内存（导入要算 SHA-256、同步要整份加解密），
/// 一个几 GB 的文件足以让应用内存爆掉；而笔记软件里的图片/PDF 远小于这个数。
/// 需求 R3 的「稳态内存 ≤80MB」只有在附件有界时才可能成立。
pub const MAX_ATTACHMENT_BYTES: usize = 64 * 1024 * 1024;

/// 导入一段字节（剪贴板图片走这里）。
///
/// `note_rel_path` 是「这篇图片属于哪篇笔记」，决定落到哪个 `.assets` 文件夹；
/// 传空串则退回历史 `attachments/`（附件面板直接导入、同步下载等场景）。
pub fn import_bytes(
    root: &str,
    note_rel_path: &str,
    original_name: &str,
    bytes: &[u8],
) -> Result<Imported, String> {
    if bytes.is_empty() {
        return Err("附件内容为空".to_string());
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(format!(
            "附件过大：{:.1} MB 超过上限 {} MB",
            bytes.len() as f64 / 1_048_576.0,
            MAX_ATTACHMENT_BYTES / 1_048_576
        ));
    }
    let root_path = PathBuf::from(root);
    let dir = ensure_dir(&root_path, note_rel_path)?;
    let cid = content_id(bytes);

    // 同内容已在**这个文件夹**里：直接复用，连名字都不改（避免两份同内容不同名）
    if let Some(existing) = find_by_cid(&dir, &cid) {
        return Ok(Imported {
            rel_path: format!("{}/{}", target_dir_rel(note_rel_path), existing),
            markdown: format!("![]({}{})", markdown_prefix(note_rel_path), existing),
            name: existing,
            cid,
            size: bytes.len(),
            deduped: true,
        });
    }

    let name = target_name(&cid, original_name);
    let path = dir.join(&name);
    // 先写临时文件再 rename：避免同步/预览读到写了一半的图片
    let tmp = dir.join(format!(".{name}.tmp"));
    fs::write(&tmp, bytes).map_err(|e| format!("写入附件失败: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("落盘附件失败: {e}"))?;
    Ok(Imported {
        rel_path: format!("{}/{}", target_dir_rel(note_rel_path), name),
        markdown: format!("![]({}{})", markdown_prefix(note_rel_path), name),
        name,
        cid,
        size: bytes.len(),
        deduped: false,
    })
}

/// 导入一个已存在的本地文件（拖拽文件、或从「插入图片」对话框选中的文件）。
pub fn import_file(root: &str, note_rel_path: &str, src: &str) -> Result<Imported, String> {
    let src_path = PathBuf::from(src);
    if !src_path.is_file() {
        return Err(format!("文件不存在: {src}"));
    }
    // 先看大小再整份读盘：超大文件不该先把内存吃满才报错
    if let Ok(meta) = fs::metadata(&src_path) {
        if meta.len() as usize > MAX_ATTACHMENT_BYTES {
            return Err(format!(
                "附件过大：{:.1} MB 超过上限 {} MB",
                meta.len() as f64 / 1_048_576.0,
                MAX_ATTACHMENT_BYTES / 1_048_576
            ));
        }
    }
    let bytes = fs::read(&src_path).map_err(|e| format!("读取文件失败: {e}"))?;
    let name = src_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "attachment".to_string());
    import_bytes(root, note_rel_path, &name, &bytes)
}

/// 列出库里全部附件，按「宿主笔记 → 文件名」排序。
///
/// 扫描对象是两种目录：每篇笔记的同名 `.assets/`（新规则），以及库根
/// `attachments/`（历史遗留）。前者要能对应回笔记，列表里才不至于只有
/// 一串 `cid-xxx.png`。
pub fn list(root: &str) -> Result<Vec<AttachmentInfo>, String> {
    let root_path = PathBuf::from(root);
    let mut out = Vec::new();

    // ① 每篇笔记自己的 `.assets/`：顺手把笔记标题也取出来（列表要显示）
    let mut notes = Vec::new();
    crate::vault::collect_md_files(&root_path, &root_path, &mut notes);
    for note in &notes {
        let rel = crate::vault::relative_display(note, &root_path);
        let dir = assets_dir_for(&root_path, &rel);
        if !dir.is_dir() {
            continue;
        }
        let title = fs::read_to_string(note)
            .map(|body| crate::vault::extract_title(&body, &assets_name(&rel)))
            .unwrap_or_else(|_| assets_name(&rel));
        let dir_rel = assets_rel(&rel);
        collect_dir(&dir, &dir_rel, Some((rel.clone(), title)), &mut out);
    }

    // ② 历史 `attachments/`：仍然列出、仍然可插入，只是不再往里写
    let legacy = attachment_dir(&root_path);
    if legacy.is_dir() {
        collect_dir(&legacy, ATTACHMENTS_DIR, None, &mut out);
    }

    out.sort_by(|a, b| {
        a.note_path
            .cmp(&b.note_path)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

/// 把一个目录里的文件收进 `out`，`dir_rel` 是它相对库根的路径。
fn collect_dir(
    dir: &Path,
    dir_rel: &str,
    owner: Option<(String, String)>,
    out: &mut Vec<AttachmentInfo>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        // 跳过导入过程中的临时文件
        if name.starts_with('.') {
            continue;
        }
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        out.push(AttachmentInfo {
            cid: cid_of(&name),
            image: is_image(&name),
            rel_path: format!("{dir_rel}/{name}"),
            name,
            size,
            note_path: owner.as_ref().map(|(p, _)| p.clone()),
            note_title: owner.as_ref().map(|(_, t)| t.clone()),
        });
    }
}

/// 把用户手工塞进 `attachments/` 的「随便命名」文件就地改名为内容寻址格式。
///
/// 为什么需要：同步与去重都依赖文件名里的 `cid`。用户直接拷贝文件进目录、或旧版本
/// 遗留的文件没有这个前缀，就必须补一次。幂等：已是内容寻址的直接跳过；
/// 目标已存在（同内容重复）则删掉冗余的那份。
pub fn normalize_names(root: &str) -> Result<usize, String> {
    let all = list(root)?;
    let mut renamed = 0usize;
    // 按目录分组：同一个文件夹里内容是唯一的，跨文件夹不合并（同名 `.assets`
    // 各管各的笔记，把 A 的图搬去 B 反而会破坏「图片跟着笔记走」）
    let mut by_dir: std::collections::BTreeMap<String, Vec<AttachmentInfo>> =
        std::collections::BTreeMap::new();
    for item in all {
        let dir = item
            .rel_path
            .rsplit_once('/')
            .map(|(d, _)| d.to_string())
            .unwrap_or_default();
        by_dir.entry(dir).or_default().push(item);
    }

    for (dir_rel, items) in by_dir {
        let dir = PathBuf::from(root).join(dir_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        for item in items {
            if item.cid.is_some() {
                continue;
            }
            let path = dir.join(&item.name);
            let Ok(bytes) = fs::read(&path) else { continue };
            let cid = content_id(&bytes);
            // 同内容的文件已在（可能叫别的名字）：删掉这份冗余，别留两份
            if let Some(existing) = find_by_cid(&dir, &cid) {
                if existing != item.name {
                    let _ = fs::remove_file(&path);
                }
                continue;
            }
            let target = dir.join(target_name(&cid, &item.name));
            if target == path || target.exists() {
                continue;
            }
            fs::rename(&path, &target).map_err(|e| format!("重命名附件失败: {e}"))?;
            renamed += 1;
        }
    }
    Ok(renamed)
}

/// 扫描「没人引用的附件」。
///
/// 判定方式：把库里所有 `.md` 正文读出来，附件文件名在正文里一次都没出现的
/// 就算孤儿。只读、不删——正文里可能有被用户临时删掉但还想找回的引用，
/// 删除权交给用户显式操作。
///
/// 注意文件名匹配是「只按文件名」而不是完整路径：图片跟着笔记走以后，同一份
/// 内容可能出现在多个 `.assets/` 里（各篇都贴了同一张图）。按文件名判断不会
/// 误报——只要有任何一篇还在引用，它就不是孤儿。
pub fn orphans(root: &str) -> Result<Vec<AttachmentInfo>, String> {
    let all = list(root)?;
    if all.is_empty() {
        return Ok(Vec::new());
    }
    let root_path = PathBuf::from(root);
    let mut files = Vec::new();
    crate::vault::collect_md_files(&root_path, &root_path, &mut files);

    // 把所有正文拼在一起做一次包含判断：附件数通常远小于笔记数，
    // 这样是 O(笔记总字节 + 附件名长度)，比每个附件扫一遍全库便宜得多。
    let mut corpus = String::new();
    for path in files {
        if let Ok(body) = fs::read_to_string(&path) {
            corpus.push_str(&body);
            corpus.push('\n');
        }
    }

    Ok(all
        .into_iter()
        .filter(|a| !corpus.contains(&a.name))
        .collect())
}

/// 删除一个孤儿附件（调用方应先确认它确实没被引用，比如来自 `orphans`）。
///
/// 接受相对库根的完整路径（`周报/50周.assets/xxx.png`），也接受历史接口传的
/// 单层文件名（此时按库根 `attachments/` 处理）。
pub fn remove_orphan(root: &str, rel_path: &str) -> Result<(), String> {
    let path = resolve_rel(root, rel_path)?;
    fs::remove_file(&path).map_err(|e| format!("删除附件 {rel_path} 失败: {e}"))
}

/// 附件路径归一化：单层文件名视为历史 `attachments/` 下的文件。
fn resolve_rel(root: &str, rel_path: &str) -> Result<PathBuf, String> {
    let rel = rel_path.replace('\\', "/");
    let rel = if rel.contains('/') {
        rel
    } else {
        format!("{ATTACHMENTS_DIR}/{rel}")
    };
    join_checked(&PathBuf::from(root), &rel)
}

/// 读某个附件（预览、同步上传用）。
pub fn read_bytes(root: &str, rel_path: &str) -> Result<Vec<u8>, String> {
    let path = resolve_rel(root, rel_path)?;
    fs::read(&path).map_err(|e| format!("读取附件 {rel_path} 失败: {e}"))
}

/// 这个附件是否已经存在于库里（同步下载前判重，省一次读写与一次解密）。
pub fn rel_exists(root: &str, rel_path: &str) -> bool {
    match resolve_rel(root, rel_path) {
        Ok(path) => path.is_file(),
        Err(_) => false,
    }
}

/// 按「库根相对路径」读一个附件——**只给读取展示用**（局域网网页端看图）。
///
/// 和 `read_bytes` 的区别：这个函数把范围收得更死。`read_bytes` 的入参来自我们
/// 自己（同步、预览），而这里的入参来自**网络请求的查询字符串**，必须假设它是
/// 恶意的：
/// - 只认 `<某目录>/<名字>.assets/<文件名>` 和 `attachments/<文件名>` 两种形态，
///   也就是「附件区」里的文件；笔记正文、`.note-app` 侧车、配置一律读不到；
/// - canonicalize 之后再比一次前缀，堵住符号链接指到库外的路子；
/// - 单文件仍受 `MAX_ATTACHMENT_BYTES` 限制。
pub fn read_asset(root: &str, rel_path: &str) -> Result<Vec<u8>, String> {
    let rel = rel_path.replace('\\', "/");
    if rel.is_empty() || rel.contains("..") || rel.starts_with('/') || rel.contains(':') {
        return Err("非法的图片路径".to_string());
    }
    // 形态校验：最后两段必须是 `<xxx.assets>/<file>` 或 `attachments/<file>`
    let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 {
        return Err("非法的图片路径".to_string());
    }
    let dir = parts[parts.len() - 2];
    let in_assets = dir.ends_with(ASSETS_SUFFIX);
    let in_legacy = dir == ATTACHMENTS_DIR;
    if !in_assets && !in_legacy {
        return Err("只能读取附件目录里的文件".to_string());
    }
    // `.assets` 必须与某篇笔记同名（避免有人拿它当任意目录读取的口子）
    if in_assets {
        let stem = &dir[..dir.len() - ASSETS_SUFFIX.len()];
        if stem.is_empty() || stem.starts_with('.') {
            return Err("非法的图片路径".to_string());
        }
    }

    let root_path = PathBuf::from(root);
    let path = join_checked(&root_path, &rel)?;
    if !path.is_file() {
        return Err(format!("图片不存在: {rel}"));
    }
    let size = path.metadata().map(|m| m.len()).unwrap_or(0);
    if size > MAX_ATTACHMENT_BYTES as u64 {
        return Err("图片过大".to_string());
    }
    // 防符号链接逃逸：真实路径必须仍在库内
    let canon_root = root_path
        .canonicalize()
        .map_err(|e| format!("笔记库路径不可用: {e}"))?;
    let canon = path
        .canonicalize()
        .map_err(|e| format!("图片路径不可用: {e}"))?;
    if !canon.starts_with(&canon_root) {
        return Err("非法的图片路径".to_string());
    }
    fs::read(&canon).map_err(|e| format!("读取图片 {rel} 失败: {e}"))
}

/// 写某个附件（同步下载用）。`rel_path` 必须是库根相对路径，不允许穿越。
pub fn write_bytes(root: &str, rel_path: &str, bytes: &[u8]) -> Result<(), String> {
    let path = resolve_rel(root, rel_path)?;
    let Some(dir) = path.parent() else {
        return Err(format!("非法的附件路径: {rel_path}"));
    };
    fs::create_dir_all(dir).map_err(|e| format!("创建图片文件夹失败: {e}"))?;
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.tmp"));
    fs::write(&tmp, bytes).map_err(|e| format!("写入附件失败: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("落盘附件失败: {e}"))
}

/// 从网页/微信/Word 粘贴进来时，图片常常只是一个远程链接或 `data:` 内联串。
///
/// 这类引用有两个致命问题：① 断网就看不到；② 原站删图后永久丢失。需求
/// 「图片自动存到文件夹、用本地链接」要求把它们也收进 `attachments/`。
///
/// 只接受两种来源：`data:` 内联（直接解码）与 `http(s)://`（下载后落盘）。
/// 其余（相对路径、`file:` 等）由调用方自己判断，这里直接报错，避免误把
/// 本机任意路径读成附件。
pub fn localize_source(
    root: &str,
    note_rel_path: &str,
    source: &str,
    hint_name: &str,
) -> Result<Imported, String> {
    let src = source.trim();
    if src.is_empty() {
        return Err("图片地址为空".to_string());
    }
    if let Some(rest) = src.strip_prefix("data:") {
        let (meta, payload) = rest
            .split_once(',')
            .ok_or_else(|| "内联图片格式不正确".to_string())?;
        if !meta.contains("base64") {
            return Err("内联图片不是 base64 编码，暂不支持".to_string());
        }
        let mime = meta.split(';').next().unwrap_or("").trim();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload.trim().as_bytes())
            .map_err(|e| format!("内联图片解码失败: {e}"))?;
        let name = if hint_name.is_empty() {
            format!("image.{}", ext_for_mime(mime))
        } else {
            hint_name.to_string()
        };
        return import_bytes(root, note_rel_path, &name, &bytes);
    }
    if !(src.starts_with("http://") || src.starts_with("https://")) {
        return Err(format!("不支持的图片地址: {src}"));
    }
    let bytes = download(src)?;
    let name = if hint_name.is_empty() {
        let stem = url_file_stem(src);
        format!("{stem}.{}", ext_for_bytes(&bytes))
    } else {
        hint_name.to_string()
    };
    import_bytes(root, note_rel_path, &name, &bytes)
}

/// 下载远程图片。带上限、超时与 UA（不少站点对无 UA 的请求直接 403）。
fn download(url: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;

    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .connect_timeout(std::time::Duration::from_secs(8))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) NoteApp/0.1")
        .build()
        .map_err(|e| format!("构建下载客户端失败: {e}"))?;
    let resp = client
        .get(url)
        .send()
        .map_err(|e| format!("下载图片失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("下载图片失败: HTTP {}", resp.status().as_u16()));
    }
    // 声明长度超限就别开始了；没有声明长度时靠 take 兜底
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_ATTACHMENT_BYTES {
            return Err("图片过大，超过 64 MB 上限".to_string());
        }
    }
    let mut buf = Vec::new();
    resp.take(MAX_ATTACHMENT_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取图片数据失败: {e}"))?;
    if buf.len() > MAX_ATTACHMENT_BYTES {
        return Err("图片过大，超过 64 MB 上限".to_string());
    }
    if buf.is_empty() {
        return Err("下载到的图片是空的".to_string());
    }
    Ok(buf)
}

/// 由 MIME 猜扩展名（`data:` 内联图用）。
fn ext_for_mime(mime: &str) -> &'static str {
    match mime.to_ascii_lowercase().as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        _ => "png",
    }
}

/// 由文件头猜扩展名（远程下载没有可信 MIME 时用）。猜不出就按 png 存——
/// 名字只是给人看的，真正身份是 `cid`，扩展名错只影响外部编辑器里的预览。
fn ext_for_bytes(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "jpg"
    } else if bytes.starts_with(b"GIF8") {
        "gif"
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.starts_with(b"BM") {
        "bmp"
    } else if bytes.len() > 4 && (&bytes[0..4] == b"II*\x00" || &bytes[0..4] == b"MM\x00*") {
        "tiff"
    } else {
        "png"
    }
}

/// 从 URL 取一个可读的文件名词干（去掉查询串与扩展名）。
fn url_file_stem(url: &str) -> String {
    let no_query = url.split(['?', '#']).next().unwrap_or(url);
    // 以 `/` 结尾的是目录式地址（CDN 常见），路径段不算文件名
    if no_query.ends_with('/') {
        return "image".to_string();
    }
    let last = no_query.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
    let (stem, ext) = split_ext(last);
    // 很多图床的路径是纯哈希、没有扩展名，此时 `split_ext` 返回整串
    let candidate = if ext.is_empty() { stem } else { last.to_string() };
    let cleaned = sanitize_file_name(&candidate);
    if cleaned.is_empty() || cleaned == "attachment" {
        "image".to_string()
    } else {
        cleaned
    }
}

/// 是否为本应用认定为「图片」的扩展名（仅用于前端提示，不影响导入）。
pub fn is_image(name: &str) -> bool {
    let (_, ext) = split_ext(name);
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "avif" | "ico"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempRoot {
        dir: PathBuf,
    }

    impl TempRoot {
        fn new(tag: &str) -> Self {
            // 走 test_support：%TEMP% 不可写时自动退到 target/test-tmp
            let dir = crate::test_support::temp_root(&format!("attach-{tag}"));
            Self { dir }
        }
        fn root_str(&self) -> String {
            self.dir.display().to_string()
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn localize_data_url_decodes_and_lands_in_attachments_dir() {
        let t = TempRoot::new("dataurl");
        // "hello" 的 base64
        let imported = localize_source(&t.root_str(), "", "data:image/x-blob;base64,aGVsbG8=", "")
            .unwrap();
        assert_eq!(imported.size, 5);
        assert!(imported.name.ends_with(".png"), "未知 MIME 应退回 png: {}", imported.name);
        assert_eq!(fs::read(attachment_dir(&t.dir).join(&imported.name)).unwrap(), b"hello");
    }

    #[test]
    fn localize_rejects_non_http_and_plain_paths() {
        let t = TempRoot::new("rejects");
        // 相对路径/本机路径不该被当成可下载地址
        assert!(localize_source(&t.root_str(), "", "./attachments/a.png", "").is_err());
        assert!(localize_source(&t.root_str(), "", "C:\\tmp\\a.png", "").is_err());
        assert!(localize_source(&t.root_str(), "", "data:image/png;base64", "").is_err());
    }

    #[test]
    fn url_file_stem_keeps_readable_name_and_drops_query() {
        assert_eq!(url_file_stem("https://a.com/x/shot-1.png?token=abc"), "shot-1.png");
        assert_eq!(url_file_stem("https://a.com/p/"), "image");
        assert_eq!(url_file_stem("https://a.com/abcdef123456"), "abcdef123456");
    }

    #[test]
    fn ext_for_bytes_sniffs_common_headers() {
        assert_eq!(ext_for_bytes(b"\x89PNG\r\n\x1a\nrest"), "png");
        assert_eq!(ext_for_bytes(b"\xff\xd8\xff\xe0"), "jpg");
        assert_eq!(ext_for_bytes(b"GIF89a"), "gif");
        assert_eq!(ext_for_bytes(b"RIFF????WEBPVP8 "), "webp");
        assert_eq!(ext_for_bytes(b"??"), "png");
    }

    #[test]
    fn import_bytes_creates_content_addressed_file() {
        let t = TempRoot::new("import");
        let imported = import_bytes(&t.root_str(), "", "图片 1.png", b"\x89PNG-fake").unwrap();
        assert!(imported.cid.len() == 16);
        assert_eq!(imported.name, format!("{}-图片-1.png", imported.cid));
        assert_eq!(imported.rel_path, format!("attachments/{}", imported.name));
        assert_eq!(imported.markdown, format!("![](./attachments/{})", imported.name));
        assert!(!imported.deduped);
        let path = attachment_dir(&t.dir).join(&imported.name);
        assert!(path.is_file());
        assert_eq!(fs::read(&path).unwrap(), b"\x89PNG-fake");
    }

    #[test]
    fn same_content_dedupes_and_different_content_with_same_name_does_not_clobber() {
        let t = TempRoot::new("dedupe");
        let a = import_bytes(&t.root_str(), "", "shot.png", b"AAA").unwrap();
        let b = import_bytes(&t.root_str(), "", "shot.png", b"AAA").unwrap();
        assert!(b.deduped, "同内容必须命中已有文件");
        assert_eq!(a.name, b.name);

        let c = import_bytes(&t.root_str(), "", "shot.png", b"BBB").unwrap();
        assert_ne!(a.name, c.name, "内容不同则文件名必须不同");
        assert!(!c.deduped);
        // 两份都在，谁都没被覆盖
        let listed = list(&t.root_str()).unwrap();
        assert_eq!(listed.len(), 2);
    }

    #[test]
    fn file_name_is_sanitized_and_cannot_escape_attachments_dir() {
        let t = TempRoot::new("traversal");
        let imported = import_bytes(&t.root_str(), "", "../../evil name.png", b"X").unwrap();
        assert!(!imported.name.contains('/'));
        assert!(!imported.name.contains(".."));
        assert!(imported.name.ends_with("-evil-name.png"));
        // 落盘确实只在 attachments/ 内
        assert!(attachment_dir(&t.dir).join(&imported.name).is_file());
        // 名单层的写接口也要拒绝穿越
        assert!(write_bytes(&t.root_str(), "../escape.bin", b"X").is_err());
        assert!(read_bytes(&t.root_str(), "../escape.bin").is_err());
    }

    #[test]
    fn import_file_reads_from_disk_and_keeps_extension() {
        let t = TempRoot::new("importfile");
        let src = t.dir.join("原始 图.PNG");
        fs::write(&src, b"PNGDATA").unwrap();
        let imported = import_file(&t.root_str(), "", src.to_str().unwrap()).unwrap();
        assert!(imported.name.ends_with("-原始-图.png"), "实际: {}", imported.name);
        assert!(is_image(&imported.name));
        assert_eq!(imported.size, 7);
    }

    #[test]
    fn normalize_names_renames_legacy_files_and_is_idempotent() {
        let t = TempRoot::new("normalize");
        let dir = ensure_dir(&t.dir, "").unwrap();
        fs::write(dir.join("旧图片.png"), b"LEGACY").unwrap();
        let first = normalize_names(&t.root_str()).unwrap();
        assert_eq!(first, 1);
        let listed = list(&t.root_str()).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].cid.is_some());
        assert!(listed[0].name.ends_with("-旧图片.png"));
        // 再跑一次不该有任何改动
        assert_eq!(normalize_names(&t.root_str()).unwrap(), 0);
    }

    #[test]
    fn normalize_names_drops_duplicate_content() {
        let t = TempRoot::new("normalize-dup");
        let dir = ensure_dir(&t.dir, "").unwrap();
        let imported = import_bytes(&t.root_str(), "", "a.png", b"SAME").unwrap();
        fs::write(dir.join("复制品.png"), b"SAME").unwrap();
        normalize_names(&t.root_str()).unwrap();
        let listed = list(&t.root_str()).unwrap();
        assert_eq!(listed.len(), 1, "同内容的两份应合并成一份: {listed:?}");
        assert_eq!(listed[0].name, imported.name);
    }

    #[test]
    fn write_bytes_roundtrip() {
        let t = TempRoot::new("write");
        write_bytes(&t.root_str(), "abc.png", b"HELLO").unwrap();
        assert_eq!(read_bytes(&t.root_str(), "abc.png").unwrap(), b"HELLO");
        let listed = list(&t.root_str()).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].size, 5);
    }

    #[test]
    fn empty_content_is_rejected() {
        let t = TempRoot::new("empty");
        assert!(import_bytes(&t.root_str(), "", "x.png", b"").is_err());
    }

    #[test]
    fn cid_of_only_accepts_content_addressed_names() {
        assert_eq!(cid_of("0123456789abcdef-x.png").as_deref(), Some("0123456789abcdef"));
        assert_eq!(cid_of("x.png"), None);
        assert_eq!(cid_of("0123456789abcdef"), None);
        assert_eq!(cid_of("zzzzzzzzzzzzzzzz-x.png"), None);
    }

    #[test]
    fn split_ext_keeps_dotted_chinese_titles() {
        assert_eq!(split_ext("图.表.png"), ("图.表".to_string(), "png".to_string()));
        assert_eq!(split_ext("noext"), ("noext".to_string(), String::new()));
    }

    #[test]
    fn orphans_reports_only_unreferenced_files() {
        let t = TempRoot::new("orphans");
        let root = t.root_str();
        let used = import_bytes(&root, "", "用到.png", b"USED-BYTES").unwrap();
        let unused = import_bytes(&root, "", "没人用.png", b"ORPHAN-BYTES").unwrap();

        crate::vault::write_note(
            &root,
            "笔记.md",
            &format!("# 带图\n\n![]({})\n", used.rel_path),
        )
        .unwrap();

        let found = orphans(&root).unwrap();
        assert_eq!(found.len(), 1, "只有未被引用的那个应被报出来");
        assert_eq!(found[0].name, unused.name);

        // 正文里出现文件名即算引用（不只是完整的 Markdown 图片语法）
        let md = format!("# 引用\n\n{} 见附件\n", used.rel_path);
        crate::vault::write_note(&root, "笔记.md", &md).unwrap();
        assert_eq!(orphans(&root).unwrap().len(), 1);

        remove_orphan(&root, &found[0].name).unwrap();
        assert!(read_bytes(&root, &found[0].name).is_err());
        assert_eq!(list(&root).unwrap().len(), 1);
    }

    #[test]
    fn oversized_attachment_is_rejected_before_reading_from_disk() {
        let t = TempRoot::new("toobig");
        let root = t.root_str();
        // 不真的写 64MiB 文件：造一个稀疏长度正确的文件头即可，import_file 只看 metadata
        let big = t.dir.join("big.bin");
        let f = fs::File::create(&big).unwrap();
        f.set_len(MAX_ATTACHMENT_BYTES as u64 + 1).unwrap();
        drop(f);

        let err = import_file(&root, "", &big.display().to_string()).unwrap_err();
        assert!(err.contains("附件过大"), "错误应说明超过上限，实际: {err}");
        assert!(list(&root).unwrap().is_empty());
    }
}

