//! 同步传输层（R1，仅 WebDAV / 第三方同步目录）。
//!
//! 职责：
//! - 定义一个可插拔的远端存储抽象 `RemoteStore`
//! - 提供两个实现：`LocalDirRemote`（本地目录，用于单测与本地目录同步）与
//!   `WebDavRemote`（真正 WebDAV 服务器）
//! - `sync_with_remote`：把本地全部笔记的 CRDT 快照与远端对拍合并
//!
//! 同步模型（M1）：
//! - 远端只存放每篇笔记的完整 CRDT 快照（`<note-id>.crdt`），无逻辑、不渲染。
//! - 对拍方向：①拉取远端存在但本地缺失的笔记（adopt）②远端有、本地也有的笔记做
//!   CRDT 合并 ③本地有、远端没有的笔记上传。合并后把远端也写回合并结果。
//! - 墓碑：`sync.rs` 的 `deleted` 字段随快照一起传输；合并后墓碑防复活语义由
//!   `merge_remote` 保证。删除的笔记其快照仍保留在远端（含墓碑），不物理删除远端文件。
//!
//! 附件（M4）：
//! - 附件是**内容寻址**的不可变对象（文件名含 SHA-256 前缀，见 `attachments.rs`），
//!   因此不存在合并问题：同步只需「远端有本地没有 → 下载；本地有远端没有 → 上传」。
//! - 开启 E2EE 时附件同样加密后再出本机（需求 R9「加密层不绑定传输方式」），
//!   远端只见密文；本地 `attachments/` 始终是明文原件。
//!
//! 边界：
//! - 传输单元 = 整份 `.crdt` 快照（`save()` 完整文档）。增量 changes 分块传输 M2 再做。
//! - 不做秒级实时推送（需求允许「上线后合并」）。
//! - 认证用 Basic Auth（用户名/密码），TLS 由 reqwest rustls + webpki-roots 承载。

use std::fs;
use std::path::{Path, PathBuf};

use crate::store;
use crate::sync;
use crate::sync_state;

/// 同步结果统计
#[derive(Debug, Clone, serde::Serialize)]
pub struct SyncReport {
    /// 从远端采纳的笔记数（本地缺失）
    pub adopted: usize,
    /// 与远端合并的笔记数（双端都有）
    pub merged: usize,
    /// 上传到远端的笔记数（远端缺失）
    pub uploaded: usize,
    /// 未变更跳过数
    pub unchanged: usize,
    /// 本次实际下载并解密的远端快照数（增量对拍生效时会远小于笔记总数）
    pub probed: usize,
    /// 本次同步是否启用了 E2EE（远端只见密文）
    pub encrypted: bool,
    /// 从远端补下来的附件数
    pub attachments_pulled: usize,
    /// 上传到远端的附件数
    pub attachments_pushed: usize,
    /// 因文件名不含内容哈希而未参与同步的本地附件数（需先「规范化附件」）
    pub attachments_skipped: usize,
    /// 本次因源文件变化而真正重建索引的笔记数（M5：稳态下应为 0）
    pub reindexed: usize,
}

impl SyncReport {
    fn empty() -> Self {
        Self {
            adopted: 0,
            merged: 0,
            uploaded: 0,
            unchanged: 0,
            probed: 0,
            encrypted: false,
            attachments_pulled: 0,
            attachments_pushed: 0,
            attachments_skipped: 0,
            reindexed: 0,
        }
    }
}

/// 同步用的加密上下文（R9 开启时才有）。
///
/// 密钥由口令 + 库盐派生，只活在本次会话内存里；盐存在 `.note-app/meta.json`。
/// 加密只作用于**出本机的 CRDT 快照**，本地 `.md` 始终是明文。
pub struct SyncCipher {
    key: [u8; 32],
    salt: Vec<u8>,
}

impl SyncCipher {
    /// 用口令与库盐派生密钥。
    pub fn new(password: &str, salt: &[u8]) -> Result<Self, String> {
        let key = crate::crypto::derive_key(password, salt)?;
        Ok(Self {
            key,
            salt: salt.to_vec(),
        })
    }

    /// 加密一份要上传的快照。
    fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, String> {
        crate::crypto::encrypt_with_key(&self.key, plain, &self.salt)
    }

    /// 解密一份从远端拉下来的快照；明文（未加密）原样返回，保证兼容旧数据。
    fn open(&self, data: &[u8]) -> Result<Vec<u8>, String> {
        if crate::crypto::is_encrypted(data) {
            crate::crypto::decrypt_with_key(&self.key, data)
        } else {
            Ok(data.to_vec())
        }
    }
}

/// 远端一条记录的身份信息。`etag` 为远端给出的版本标记（WebDAV 的 getetag、
/// 本地目录的 size+mtime 摘要）；不可得时为 `None`，此时退化为每次全量比对。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RemoteEntry {
    pub id: String,
    pub etag: Option<String>,
}

/// 远端存储抽象：列出已存在的 note-id，读/写某篇笔记的完整 CRDT 快照。
pub trait RemoteStore {
    /// 列出远端已有的 note-id 集合。
    fn list_ids(&self) -> Result<Vec<String>, String>;
    /// 列出远端记录及其版本标记。默认实现退化为「只有 id、无 etag」。
    fn list_entries(&self) -> Result<Vec<RemoteEntry>, String> {
        Ok(self
            .list_ids()?
            .into_iter()
            .map(|id| RemoteEntry { id, etag: None })
            .collect())
    }
    /// 读取远端某篇笔记的 CRDT 快照；不存在返回 `None`。
    fn read(&self, note_id: &str) -> Result<Option<Vec<u8>>, String>;
    /// 写某篇笔记的 CRDT 快照到远端。
    fn write(&self, note_id: &str, bytes: &[u8]) -> Result<(), String>;
    /// 用于在本地同步状态文件里区分「哪个远端」的键（不同远端不能共用进度）。
    fn state_key(&self) -> String {
        "default".to_string()
    }
    /// 列出远端已有的附件文件名。
    ///
    /// 默认返回空集：不支持附件的老实现（例如给单测用的计数包装）会退化为
    /// 「不传附件」，而不会让同步整体失败。
    fn list_attachments(&self) -> Result<Vec<RemoteEntry>, String> {
        Ok(Vec::new())
    }
    /// 读远端某个附件；不存在返回 `None`。
    fn read_attachment(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        let _ = name;
        Ok(None)
    }
    /// 写某个附件到远端。
    fn write_attachment(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let _ = (name, bytes);
        Ok(())
    }
}

/// 远端存附件的子目录名（附件与 CRDT 快照分开放，避免 PROPFIND 混淆）。
///
/// 附件是**内容寻址**的（文件名含内容哈希，见 `attachments.rs`），因此它们不可变、
/// 天生无冲突：同步只需要「缺什么补什么」，不存在合并问题。
const ATTACHMENTS_SUBDIR: &str = "attachments";

/// 把「库根相对的附件路径」压成远端的单层文件名（「云端键」）。
///
/// 本地附件现在跟着笔记分文件夹（`周报/50周.assets/<cid>-图.png`），但 WebDAV
/// 各家服务器对嵌套目录的 MKCOL/PROPFIND 支持参差不齐，逐层建目录既慢又容易在
/// 某些盘（坚果云、群晖）上失败。所以远端仍然是一层平铺，用 `~1` 代表 `/`、
/// `~0` 代表本身的 `~` —— 解码是单向确定的，任何含裸 `~` 的名字都不是我们的
/// 文件名（见 `cloud_rel`），天然起到过滤外来文件的作用。
///
/// 为什么不用百分号编码：`%` 在 URL 里还要再编码一次，两层转义很容易出错，
/// 而且 `~` 在 Windows/macOS/Linux 的文件名和 URL 里都是安全字符。
pub fn cloud_key(rel_path: &str) -> String {
    rel_path.replace('~', "~0").replace('/', "~1")
}

/// `cloud_key` 的逆运算；不是本应用的命名则返回 `None`。
pub fn cloud_rel(key: &str) -> Option<String> {
    let mut out = String::with_capacity(key.len());
    let mut chars = key.chars();
    while let Some(c) = chars.next() {
        if c != '~' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('0') => out.push('~'),
            Some('1') => out.push('/'),
            // 裸 `~` 或未知转义：不是我们写的键，拒绝
            _ => return None,
        }
    }
    if out.is_empty() || out.contains("..") || out.starts_with('/') {
        return None;
    }
    Some(out)
}

/// 单层文件名对应的库根相对路径（历史平铺时期的名字）。
///
/// 早期版本把附件直接放在库根 `attachments/` 下，远端也用同样的名字。为了让
/// 老用户升级后仍能拉到旧图，没有 `~1` 的名字一律按 `attachments/<name>` 解释。
pub fn legacy_rel(key: &str) -> String {
    format!("{ATTACHMENTS_SUBDIR}/{key}")
}

/// 本地目录远端（用于单测、以及「第三方同步目录」=本地文件夹/iCloud/坚果云映射盘的场景）。
pub struct LocalDirRemote {
    dir: PathBuf,
}

impl LocalDirRemote {
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self {
            dir: dir.as_ref().to_path_buf(),
        }
    }
}

impl RemoteStore for LocalDirRemote {
    fn list_ids(&self) -> Result<Vec<String>, String> {
        Ok(self
            .list_entries()?
            .into_iter()
            .map(|e| e.id)
            .collect())
    }

    fn list_entries(&self) -> Result<Vec<RemoteEntry>, String> {
        if !self.dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        let dir = fs::read_dir(&self.dir).map_err(|e| format!("读取同步目录失败: {e}"))?;
        for entry in dir.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("crdt") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            // 用 size + mtime 组装出一个便宜的版本标记，避免每次读全量字节。
            let etag = fs::metadata(&path).ok().and_then(|m| {
                let size = m.len();
                let mtime = m
                    .modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_nanos();
                Some(format!("{size}-{mtime}"))
            });
            entries.push(RemoteEntry {
                id: stem.to_string(),
                etag,
            });
        }
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(entries)
    }

    fn state_key(&self) -> String {
        format!("dir:{}", self.dir.display())
    }

    fn read(&self, note_id: &str) -> Result<Option<Vec<u8>>, String> {
        let path = self.dir.join(format!("{note_id}.crdt"));
        if !path.exists() {
            return Ok(None);
        }
        fs::read(&path).map(Some).map_err(|e| format!("读取远端 CRDT 失败: {e}"))
    }

    fn write(&self, note_id: &str, bytes: &[u8]) -> Result<(), String> {
        fs::create_dir_all(&self.dir).map_err(|e| format!("创建同步目录失败: {e}"))?;
        let path = self.dir.join(format!("{note_id}.crdt"));
        fs::write(&path, bytes).map_err(|e| format!("写远端 CRDT 失败: {e}"))
    }

    fn list_attachments(&self) -> Result<Vec<RemoteEntry>, String> {
        let dir = self.dir.join(ATTACHMENTS_SUBDIR);
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let entries = fs::read_dir(&dir).map_err(|e| format!("读取远端附件目录失败: {e}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let etag = fs::metadata(&path).ok().and_then(|m| {
                let size = m.len();
                let mtime = m
                    .modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_nanos();
                Some(format!("{size}-{mtime}"))
            });
            out.push(RemoteEntry { id: name, etag });
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    fn read_attachment(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        let path = self.dir.join(ATTACHMENTS_SUBDIR).join(name);
        if !path.is_file() {
            return Ok(None);
        }
        fs::read(&path).map(Some).map_err(|e| format!("读取远端附件失败: {e}"))
    }

    fn write_attachment(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let dir = self.dir.join(ATTACHMENTS_SUBDIR);
        fs::create_dir_all(&dir).map_err(|e| format!("创建远端附件目录失败: {e}"))?;
        let path = dir.join(name);
        // 附件不可变，已存在且大小一致即视为同一份，跳过重写
        if let Ok(meta) = fs::metadata(&path) {
            if meta.len() == bytes.len() as u64 {
                return Ok(());
            }
        }
        fs::write(&path, bytes).map_err(|e| format!("写远端附件失败: {e}"))
    }
}

/// WebDAV 远端（Basic Auth）。路径约定：`base_url` 为目录 URL（以 `/` 结尾），
/// 每篇笔记存为 `<base_url><note-id>.crdt`。
pub struct WebDavRemote {
    base_url: String,
    client: reqwest::blocking::Client,
    username: String,
    password: String,
}

impl WebDavRemote {
    pub fn new(base_url: &str, username: &str, password: &str) -> Result<Self, String> {
        let base = if base_url.ends_with('/') {
            base_url.to_string()
        } else {
            format!("{base_url}/")
        };
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| format!("构建 HTTP 客户端失败: {e}"))?;
        Ok(Self {
            base_url: base,
            client,
            username: username.to_string(),
            password: password.to_string(),
        })
    }

    fn url(&self, note_id: &str) -> String {
        format!("{}{}.crdt", self.base_url, note_id)
    }

    fn attachment_dir_url(&self) -> String {
        format!("{}{}/", self.base_url, ATTACHMENTS_SUBDIR)
    }

    fn attachment_url(&self, name: &str) -> String {
        format!("{}{}/{}", self.base_url, ATTACHMENTS_SUBDIR, name)
    }

    /// 确保远端附件目录存在（MKCOL）。目录已存在时服务器通常返回 405，
    /// 这不算错误——我们只关心「之后能不能 PUT 进去」。
    fn ensure_attachment_dir(&self) -> Result<(), String> {
        let resp = self
            .client
            .request(reqwest::Method::from_bytes(b"MKCOL").unwrap(), self.attachment_dir_url())
            .basic_auth(&self.username, Some(&self.password))
            .send()
            .map_err(|e| format!("MKCOL 请求失败: {e}"))?;
        let status = resp.status();
        if status.is_success() || status == reqwest::StatusCode::METHOD_NOT_ALLOWED {
            return Ok(());
        }
        Err(format!("创建远端附件目录失败: HTTP {status}"))
    }
}

impl RemoteStore for WebDavRemote {
    fn list_ids(&self) -> Result<Vec<String>, String> {
        Ok(self
            .list_entries()?
            .into_iter()
            .map(|e| e.id)
            .collect())
    }

    fn list_entries(&self) -> Result<Vec<RemoteEntry>, String> {
        // PROPFIND 列出目录内文件；解析返回的 XML 中 .crdt 文件名与 getetag。
        let resp = self
            .client
            .request(reqwest::Method::from_bytes(b"PROPFIND").unwrap(), &self.base_url)
            .basic_auth(&self.username, Some(&self.password))
            .header("Depth", "1")
            .send()
            .map_err(|e| format!("PROPFIND 请求失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("PROPFIND 失败: HTTP {}", resp.status()));
        }
        let body = resp.text().map_err(|e| format!("读取 PROPFIND 响应失败: {e}"))?;
        Ok(parse_crdt_entries(&body))
    }

    fn state_key(&self) -> String {
        format!("webdav:{}", self.base_url)
    }

    fn read(&self, note_id: &str) -> Result<Option<Vec<u8>>, String> {
        let resp = self
            .client
            .get(self.url(note_id))
            .basic_auth(&self.username, Some(&self.password))
            .send()
            .map_err(|e| format!("GET 失败: {e}"))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(format!("GET 失败: HTTP {}", resp.status()));
        }
        resp.bytes()
            .map(|b| b.to_vec())
            .map(Some)
            .map_err(|e| format!("读取 GET 响应失败: {e}"))
    }

    fn write(&self, note_id: &str, bytes: &[u8]) -> Result<(), String> {
        let resp = self
            .client
            .put(self.url(note_id))
            .basic_auth(&self.username, Some(&self.password))
            .body(bytes.to_vec())
            .send()
            .map_err(|e| format!("PUT 失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("PUT 失败: HTTP {}", resp.status()));
        }
        Ok(())
    }

    fn list_attachments(&self) -> Result<Vec<RemoteEntry>, String> {
        let resp = self
            .client
            .request(
                reqwest::Method::from_bytes(b"PROPFIND").unwrap(),
                self.attachment_dir_url(),
            )
            .basic_auth(&self.username, Some(&self.password))
            .header("Depth", "1")
            .send()
            .map_err(|e| format!("PROPFIND(附件) 请求失败: {e}"))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            // 远端还没有附件目录：不算错误，等价于「一个附件都没有」
            return Ok(Vec::new());
        }
        if !resp.status().is_success() {
            return Err(format!("PROPFIND(附件) 失败: HTTP {}", resp.status()));
        }
        let body = resp.text().map_err(|e| format!("读取附件 PROPFIND 响应失败: {e}"))?;
        Ok(parse_attachment_entries(&body))
    }

    fn read_attachment(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        let resp = self
            .client
            .get(self.attachment_url(name))
            .basic_auth(&self.username, Some(&self.password))
            .send()
            .map_err(|e| format!("GET(附件) 失败: {e}"))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(format!("GET(附件) 失败: HTTP {}", resp.status()));
        }
        resp.bytes()
            .map(|b| Some(b.to_vec()))
            .map_err(|e| format!("读取附件响应失败: {e}"))
    }

    fn write_attachment(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        self.ensure_attachment_dir()?;
        let resp = self
            .client
            .put(self.attachment_url(name))
            .basic_auth(&self.username, Some(&self.password))
            .body(bytes.to_vec())
            .send()
            .map_err(|e| format!("PUT(附件) 失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("PUT(附件) 失败: HTTP {}", resp.status()));
        }
        Ok(())
    }
}

/// 从 PROPFIND 响应体里解析出所有 `.crdt` 文件的 stem（note-id）。
/// 简单实现：匹配 `<D:href>` 或任意 `<href>` 里以 `.crdt` 结尾的段。
#[allow(dead_code)] // 保留给只需 id 的调用方与单测
fn parse_crdt_ids(xml: &str) -> Vec<String> {
    parse_crdt_entries(xml).into_iter().map(|e| e.id).collect()
}

/// 从 PROPFIND 响应体里解析出 `.crdt` 的 note-id 与 getetag。
///
/// 响应按 `<D:response>`（或 `<response>`）分块，每块内找 `<...:href>` 与
/// `<...:getetag>`。不同服务器前缀不同（`D:`、`d:`、无前缀），所以只按标签尾部匹配。
fn parse_crdt_entries(xml: &str) -> Vec<RemoteEntry> {
    let mut out: Vec<RemoteEntry> = Vec::new();

    for block in response_blocks(xml) {
        let Some(href) = extract_tag_text(block, "href") else {
            continue;
        };
        let href = href.trim();
        let cleaned = href.trim_end_matches('/');
        if !cleaned.ends_with(".crdt") {
            continue;
        }
        let stem = cleaned.rsplit('/').next().unwrap_or(cleaned);
        let id = stem.trim_end_matches(".crdt");
        if id.is_empty() {
            continue;
        }
        let etag = extract_tag_text(block, "getetag")
            .map(|t| t.trim().trim_matches('"').to_string())
            .filter(|t| !t.is_empty());
        if let Some(slot) = out.iter_mut().find(|e| e.id == id) {
            if slot.etag.is_none() {
                slot.etag = etag;
            }
        } else {
            out.push(RemoteEntry {
                id: id.to_string(),
                etag,
            });
        }
    }

    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// 把 PROPFIND 响应切成 `<response>` 块。
fn response_blocks(xml: &str) -> Vec<&str> {
    let mut blocks: Vec<&str> = Vec::new();
    let mut rest = xml;
    while let Some(pos) = find_tag(rest, "response") {
        rest = &rest[pos..];
        let Some(close) = after_closing_tag(rest, "response") else {
            blocks.push(rest);
            break;
        };
        blocks.push(&rest[..close]);
        rest = &rest[close..];
    }
    if blocks.is_empty() {
        blocks.push(xml);
    }
    blocks
}

/// 从 PROPFIND 响应里解析附件文件（任意非目录文件，取完整文件名）。
fn parse_attachment_entries(xml: &str) -> Vec<RemoteEntry> {
    let mut out: Vec<RemoteEntry> = Vec::new();
    for block in response_blocks(xml) {
        let Some(href) = extract_tag_text(block, "href") else {
            continue;
        };
        let href = href.trim();
        if href.ends_with('/') {
            continue; // 目录条目，跳过
        }
        let name = href.rsplit('/').next().unwrap_or(href);
        // 只保留本应用认得的附件命名（`<cid>-<name>`），避免把服务器上的
        // 其他文件（例如别人放的 README）同步进来。云端键把目录压进了名字
        // （`周报~150周.assets~1<cid>-图.png`），所以取最后一段再判。
        let bare = name.rsplit("~1").next().unwrap_or(name);
        if crate::attachments::cid_of(bare).is_none() {
            continue;
        }
        let etag = extract_tag_text(block, "getetag")
            .map(|t| t.trim().trim_matches('"').to_string())
            .filter(|t| !t.is_empty());
        if !out.iter().any(|e| e.id == name) {
            out.push(RemoteEntry {
                id: name.to_string(),
                etag,
            });
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// 找到 `<...response>` 起始标签，返回其 `<` 的位置。
fn find_tag(hay: &str, name: &str) -> Option<usize> {
    let bytes = hay.as_bytes();
    let mut i = 0;
    while let Some(rel) = hay[i..].find('<') {
        let start = i + rel;
        let mut j = start + 1;
        // 跳过命名空间前缀
        while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b':') {
            j += 1;
        }
        let tail = &hay[start + 1..j];
        let local = tail.rsplit(':').next().unwrap_or(tail);
        if local.eq_ignore_ascii_case(name) {
            return Some(start);
        }
        i = start + 1;
    }
    None
}

/// 找到 `</...name>` 结束标签的**起始**位置（即 `<` 处的下标）。
///
/// 返回起始位置而不是结束位置，是因为取标签文本时要用它当作切片的上界；
/// 需要「结束标签之后」的位置时自行加 `2 + 名字长度 + 1`。
fn find_closing_tag(hay: &str, name: &str) -> Option<usize> {
    let bytes = hay.as_bytes();
    let mut i = 0;
    while let Some(rel) = hay[i..].find("</") {
        let start = i + rel;
        let mut j = start + 2;
        while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b':') {
            j += 1;
        }
        let tail = &hay[start + 2..j];
        let local = tail.rsplit(':').next().unwrap_or(tail);
        if local.eq_ignore_ascii_case(name) {
            return Some(start);
        }
        i = start + 2;
    }
    None
}

/// 结束标签之后的位置（用于切块时把整段 `</...response>` 包含进当前块）。
fn after_closing_tag(hay: &str, name: &str) -> Option<usize> {
    let start = find_closing_tag(hay, name)?;
    let end = hay[start..].find('>')? + start + 1;
    Some(end)
}

/// 取出某个标签的文本内容（自动匹配命名空间前缀，取第一个命中）。
fn extract_tag_text(hay: &str, name: &str) -> Option<String> {
    let start = find_tag(hay, name)?;
    let open_end = hay[start..].find('>')? + start + 1;
    let close = find_closing_tag(&hay[start..], name)? + start;
    if close <= open_end {
        return None;
    }
    Some(hay[open_end..close].to_string())
}

/// 把本地笔记库与远端做一次全量对拍同步（未启用 E2EE）。
#[cfg(test)] // 命令层统一走 sync_with_remote_cipher；此薄包装仅供单测
pub fn sync_with_remote(
    root: &str,
    remote: &dyn RemoteStore,
) -> Result<SyncReport, String> {
    sync_with_remote_cipher(root, remote, None)
}

/// 把本地笔记库与远端做一次全量对拍同步，可选 E2EE。
///
/// 本地身份（note_id）来自 `store` 层的 `notes` 表；合并前会 `ensure_note` 建立映射，
/// 合并后把结果写回本地 `.md` 与 FTS 索引（墓碑笔记跳过正文写回）。
///
/// E2EE 语义（R9）：`cipher` 为 `Some` 时，**所有上传都加密、所有下载都解密**。
/// 远端看到的一律是密文；本地 `.md` 仍是明文。解密失败会中止同步并报错，
/// 而不是把密文当正文写进 `.md`（那会毁掉用户数据）。
pub fn sync_with_remote_cipher(
    root: &str,
    remote: &dyn RemoteStore,
    cipher: Option<&SyncCipher>,
) -> Result<SyncReport, String> {
    let mut report = SyncReport::empty();
    report.encrypted = cipher.is_some();

    let root_path = PathBuf::from(root);
    let state_key = remote.state_key();
    let mut state = sync_state::load(&root_path, &state_key);

    // 上传端：先加密再写
    let put = |id: &str, plain: &[u8]| -> Result<(), String> {
        match cipher {
            Some(c) => remote.write(id, &c.seal(plain)?),
            None => remote.write(id, plain),
        }
    };
    // 本端写过远端的 note-id：末尾重新取一次 etag，供下次同步跳过
    let mut written: Vec<String> = Vec::new();
    // 下载端：先解密再用
    let get = |id: &str| -> Result<Option<Vec<u8>>, String> {
        match remote.read(id)? {
            None => Ok(None),
            Some(bytes) => match cipher {
                Some(c) => c.open(&bytes).map(Some),
                None => Ok(Some(bytes)),
            },
        }
    };

    // 1. 确保本地所有 .md 已建立 note_id 映射 + FTS 索引 + CRDT 状态（幂等）
    //
    // M5 性能改造：原实现是「逐篇读正文 + bind_note 重建 FTS/标签/双链」，
    // 复杂度 O(笔记数 × 正文长度)，万级库上每次同步都要把整库重新解析一遍。
    // 现在先扫目录拿到每篇的源文件指纹（只有 stat，不读正文），再与索引里
    // 记录的指纹比对：一致且 CRDT 快照在 → 直接跳过，连正文都不读。
    // 稳态（没人改过任何笔记）下这一步的磁盘读量降到「一次目录遍历」。
    let mut conn = store::open(root)?;
    let with_snapshot = sync::snapshot_ids(root);
    let indexed: std::collections::HashMap<String, (Option<String>, bool)> = {
        let mut map = std::collections::HashMap::new();
        for (path, id, src_fp) in store::note_index_state(&conn)? {
            let has_snap = with_snapshot.contains(&id);
            map.insert(path, (src_fp, has_snap));
        }
        map
    };

    let metas = crate::vault::scan_notes(root)?;
    // 索引写入放进一个大事务：万级库首轮建索引时，逐条提交的开销远大于解析本身。
    let mut inited: std::collections::HashSet<String> = with_snapshot;
    store::bulk(&mut conn, |conn| {
        for meta in &metas {
            // 索引与磁盘指纹一致、且 CRDT 快照还在 → 无需任何重建
            if let Some((Some(cached_fp), true)) = indexed.get(&meta.path) {
                if Some(cached_fp.as_str()) == meta.src_fp.as_deref() {
                    continue;
                }
            }
            let body = crate::vault::read_note(root, &meta.path)?;
            // scan_notes 为了不读正文，标题是空的；只有真需要重建索引时才从正文提取
            let title = crate::vault::extract_title(&body, &meta.path);
            let (note_id, rebuilt) = store::bind_note_cached(
                conn,
                &meta.path,
                &title,
                &body,
                meta.src_fp.as_deref(),
            )?;
            if rebuilt {
                report.reindexed += 1;
            }
            // 无 CRDT 状态的本地笔记（例如历史遗留或直接拷入的 .md）在此初始化，
            // 保证后续有快照可上传。（inited 是本次已确认存在的集合，避免重复 stat）
            if !inited.contains(&note_id) {
                sync::init_note(root, &note_id, &body)?;
                inited.insert(note_id.clone());
            }
        }
        Ok(())
    })?;

    // 2. 本地已知 note-id 全集（含墓碑）
    let local_ids = store::all_note_ids(&conn)?;

    // 3. 远端记录（含 etag；服务器不给 etag 时为 None → 退化为每次全量比对）
    let remote_entries = remote.list_entries()?;

    // 4. 远端有、本地没有 → adopt（本地从未见过，必须下载）
    for entry in &remote_entries {
        let id = &entry.id;
        if local_ids.iter().any(|(lid, _, _)| lid == id) {
            continue;
        }
        if let Some(bytes) = get(id)? {
            report.probed += 1;
            let text = sync::merge_remote(root, id, &bytes)?;
            let rel_path = format!("{}.md", sanitize_note_file_name(id));
            if !sync::is_deleted(root, id)? {
                // 采纳远端新笔记：保留跨设备稳定 id，落地 .md + 索引
                crate::vault::write_note(root, &rel_path, &text)?;
                let title = crate::vault::extract_title(&text, id);
                store::insert_note_with_id(&conn, id, &rel_path)?;
                store::upsert_fts(&conn, id, &title, &text)?;
            } else {
                // 远端是墓碑：只记身份（保留 id），不落地 .md
                store::insert_note_with_id(&conn, id, &rel_path)?;
                store::mark_deleted(&conn, id)?;
            }
            report.adopted += 1;
            state.set(id, sync_state::Entry { etag: entry.etag.clone(), local: sync::local_fingerprint(root, id) });
        }
    }

    // 5. 双端都有 → 增量对拍；本地有、远端没有 → 上传
    for (id, path, _deleted) in &local_ids {
        let Some(entry) = remote_entries.iter().find(|e| &e.id == id) else {
            // 远端缺失 → 上传本地快照
            if let Some(bytes) = sync::export_snapshot(root, id)? {
                put(id, &bytes)?;
                report.uploaded += 1;
                written.push(id.clone());
            }
            continue;
        };

        // 增量判定：远端 etag 未变 且 本地 CRDT 指纹未变 → 连 GET 都不发
        let prev = state.get(id).cloned().unwrap_or_default();
        let local_now = sync::local_fingerprint(root, id);
        let remote_same = match (&prev.etag, &entry.etag) {
            (Some(a), Some(b)) => a == b,
            _ => false, // 任一侧没有 etag 就不能跳过
        };
        let local_same = prev.local.is_some() && prev.local == local_now;
        if remote_same && local_same {
            report.unchanged += 1;
            continue;
        }

        // 双端都有：读远端做合并
        let Some(remote_bytes) = get(id)? else {
            continue;
        };
        report.probed += 1;
        let before = sync::export_snapshot(root, id)?;
        let merged_text = sync::merge_remote(root, id, &remote_bytes)?;
        let after = sync::export_snapshot(root, id)?;

        if before.as_deref() == after.as_deref() {
            // 内容无变化（例如只有 etag 变了），记下新 etag 供下次跳过
            report.unchanged += 1;
            let local_after = sync::local_fingerprint(root, id);
            state.set(id, sync_state::Entry { etag: entry.etag.clone(), local: local_after });
            continue;
        }

        report.merged += 1;

        // 写回本地 .md（墓碑笔记跳过正文，避免复活）
        if !sync::is_deleted(root, id)? {
            crate::vault::write_note(root, path, &merged_text)?;
            let title = crate::vault::extract_title(&merged_text, path);
            let fp = crate::vault::note_fingerprint(root, path);
            store::bind_note_cached(&mut conn, path, &title, &merged_text, fp.as_deref())?;
        }

        // 合并结果写回远端（保持双向一致）
        if let Some(bytes) = sync::export_snapshot(root, id)? {
            put(id, &bytes)?;
            written.push(id.clone());
        }
        state.set(id, sync_state::Entry { etag: None, local: local_now });
    }

    // 6. 重新取一次远端 etag：本端刚写过，用新 etag 才能让下次同步跳过。
    //    取不到（服务器无 getetag / 网络抖动）就保持 None，下次多做一次比对，绝不影响正确性。
    if !written.is_empty() {
        if let Ok(fresh) = remote.list_entries() {
            for id in &written {
                if let Some(e) = fresh.iter().find(|x| &x.id == id) {
                    let local = sync::local_fingerprint(root, id);
                    state.set(id, sync_state::Entry { etag: e.etag.clone(), local });
                }
            }
        }
    }

    // 7. 收敛状态文件：只保留仍然存在的 note-id，然后落盘（失败不阻断同步结果）
    let mut alive: Vec<String> = local_ids.iter().map(|(id, _, _)| id.clone()).collect();
    alive.extend(remote_entries.iter().map(|e| e.id.clone()));
    state.retain_ids(&alive);
    if let Err(err) = sync_state::save(&root_path, &state_key, &state) {
        // 状态只是缓存，写不进去顶多下次多做一次对拍，不该让同步整体失败
        eprintln!("警告：同步状态写入失败（不影响本次同步结果）：{err}");
    }

    // 8. 附件双向补传（附件内容寻址不可变，无需合并，只补缺）
    sync_attachments(root, remote, cipher, &mut report)?;

    Ok(report)
}

/// 附件的双向补传。
///
/// 附件名里已经含内容哈希（见 `attachments.rs`），同名即同内容，所以这里不需要
/// 任何合并或冲突处理：远端有、本地没有就拉下来，本地有、远端没有就传上去。
/// 两侧都有的不读不写——这是附件同步在大库上依然廉价的关键。
fn sync_attachments(
    root: &str,
    remote: &dyn RemoteStore,
    cipher: Option<&SyncCipher>,
    report: &mut SyncReport,
) -> Result<(), String> {
    let local = crate::attachments::list(root)?;
    let remote_entries = remote.list_attachments()?;

    // 只同步内容寻址的文件名（`<cid>-<原名>`）。用户手工拷进附件目录的
    // 「随便命名」文件不参与同步——它的名字里没有内容哈希，既无法去重，
    // 也无法在另一台设备上判断是否同一份。这类文件走「规范化附件」命令处理。
    let syncable: Vec<&crate::attachments::AttachmentInfo> =
        local.iter().filter(|a| a.cid.is_some()).collect();
    report.attachments_skipped = local.len() - syncable.len();

    // 远端键（平铺）↔ 本地库根相对路径。远端列出的是 `cloud_key`，
    // 这里一次性算好，下面两侧对拍都按它比。
    let local_keys: std::collections::HashSet<String> =
        syncable.iter().map(|a| cloud_key(&a.rel_path)).collect();

    // ① 远端有、本地没有 → 下载（E2EE 时解密后落明文）
    for entry in &remote_entries {
        if local_keys.contains(&entry.id) {
            continue;
        }
        // 老版本的平铺名字没有 `~1`，按历史路径还原；解析不出来的直接跳过
        let rel = match cloud_rel(&entry.id) {
            Some(rel) => rel,
            None => legacy_rel(&entry.id),
        };
        if crate::attachments::rel_exists(root, &rel) {
            continue; // 本地已有同一份（例如两边各自导入过），不必再写
        }
        let Some(raw) = remote.read_attachment(&entry.id)? else {
            continue; // 列出来却在读时消失（另一端刚删），跳过即可
        };
        let plain = match cipher {
            Some(c) => c.open(&raw)?,
            None => raw,
        };
        // 下载下来的路径可能指向一个本端还不存在的笔记文件夹，write_bytes 会
        // 逐个建目录——否则 `周报/50周.assets/x.png` 会因为没有 `周报` 而失败。
        crate::attachments::write_bytes(root, &rel, &plain)?;
        report.attachments_pulled += 1;
    }

    // ② 本地有、远端没有 → 上传（E2EE 时加密后出本机）
    let remote_ids: std::collections::HashSet<&str> =
        remote_entries.iter().map(|e| e.id.as_str()).collect();
    for item in &syncable {
        let key = cloud_key(&item.rel_path);
        if remote_ids.contains(key.as_str()) {
            continue;
        }
        let plain = crate::attachments::read_bytes(root, &item.rel_path)?;
        let payload = match cipher {
            Some(c) => c.seal(&plain)?,
            None => plain,
        };
        remote.write_attachment(&key, &payload)?;
        report.attachments_pushed += 1;
    }

    Ok(())
}

/// 用 note-id 生成一个合法的 .md 文件名（id 是 UUID，本就安全；兜底去非法字符）。
fn sanitize_note_file_name(id: &str) -> String {
    id.chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use automerge::transaction::Transactable;
    use automerge::ReadDoc;

    struct TempVault {
        root: PathBuf,
        remote: PathBuf,
    }

    impl TempVault {
        fn new(tag: &str) -> Self {
            // 走 test_support：%TEMP% 不可写时自动退到 target/test-tmp
            let base = crate::test_support::temp_root(&format!("webdav-{tag}"));
            let root = base.join("vault");
            let remote = base.join("remote");
            fs::create_dir_all(&root).unwrap();
            fs::create_dir_all(&remote).unwrap();
            Self { root, remote }
        }
        fn root_str(&self) -> String {
            self.root.display().to_string()
        }
    }

    impl Drop for TempVault {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.root.parent().unwrap());
        }
    }

    #[test]
    fn parse_crdt_ids_extracts_stems() {
        let xml = r#"<?xml version="1.0"?>
<D:multistatus xmlns:D="DAV:">
  <D:response><D:href>/sync/abc-123.crdt</D:href></D:response>
  <D:response><D:href>/sync/def-456.crdt</D:href></D:response>
  <D:response><D:href>/sync/README.txt</D:href></D:response>
</D:multistatus>"#;
        let ids = parse_crdt_ids(xml);
        assert_eq!(ids, vec!["abc-123", "def-456"]);
    }

    #[test]
    fn local_dir_remote_roundtrip() {
        let t = TempVault::new("ldr");
        let remote = LocalDirRemote::new(&t.remote);
        assert!(remote.list_ids().unwrap().is_empty());

        remote.write("n1", b"data").unwrap();
        assert_eq!(remote.list_ids().unwrap(), vec!["n1"]);
        assert_eq!(remote.read("n1").unwrap().as_deref(), Some(&b"data"[..]));
        assert_eq!(remote.read("missing").unwrap(), None);
    }

    #[test]
    fn sync_uploads_local_notes() {
        let t = TempVault::new("upload");
        crate::vault::create_vault(&t.root_str()).unwrap();
        crate::vault::create_note(&t.root_str(), "第一").unwrap();

        let remote = LocalDirRemote::new(&t.remote);
        let report = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(report.uploaded, 1);
        assert_eq!(remote.list_ids().unwrap().len(), 1);
    }

    #[test]
    fn sync_adopts_remote_notes() {
        let t = TempVault::new("adopt");
        crate::vault::create_vault(&t.root_str()).unwrap();

        // 远端先放一篇笔记（模拟另一台设备已同步）
        let remote = LocalDirRemote::new(&t.remote);
        let remote_id = "note-remote-1";
        let mut doc = sync::new_doc_for_test("# 远端笔记\n正文").unwrap();
        remote.write(remote_id, &doc.save()).unwrap();

        let report = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(report.adopted, 1);

        // 本地应出现一篇 .md
        let metas = crate::vault::list_notes(&t.root_str()).unwrap();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].title, "远端笔记");
    }

    #[test]
    fn sync_merges_both_sides() {
        let t = TempVault::new("merge");
        crate::vault::create_vault(&t.root_str()).unwrap();
        let meta = crate::vault::create_note(&t.root_str(), "合并").unwrap();
        // 用与正式流程一致的路径建立映射 + CRDT 状态
        let body = crate::vault::read_note(&t.root_str(), &meta.path).unwrap();
        let mut conn = store::open(&t.root_str()).unwrap();
        let id = store::bind_note(&mut conn, &meta.path, "合并", &body).unwrap();
        sync::init_note(&t.root_str(), &id, &body).unwrap();

        // 从**本地已落盘的 CRDT 文档** load 后 fork 出对端（共享共同祖先/同一 text 对象），
        // 在祖先后追加不同内容 —— 这才是真实并发模型。
        let local_bytes = sync::export_snapshot(&t.root_str(), &id).unwrap().unwrap();
        let mut base = automerge::AutoCommit::load(&local_bytes).unwrap();
        let mut remote_doc = base.fork();
        {
            let (_, obj) = remote_doc
                .get(automerge::ROOT, sync::TEXT_KEY)
                .unwrap()
                .unwrap();
            let len = remote_doc.length(&obj);
            remote_doc.splice_text(&obj, len, 0, " 离线编辑").unwrap();
        }
        let remote = LocalDirRemote::new(&t.remote);
        remote.write(&id, &remote_doc.save()).unwrap();

        let report = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(report.merged, 1);
        // 合并后本地 .md 含双方内容
        let body2 = crate::vault::read_note(&t.root_str(), &meta.path).unwrap();
        assert!(body2.contains("合并"));
        assert!(body2.contains("离线编辑"));
    }

    // ---------- R9 E2EE ----------

    /// 远端写盘内容必须是密文（魔数开头），且本地 .md 仍是明文。
    #[test]
    fn e2ee_uploads_ciphertext_only() {
        let t = TempVault::new("e2ee-upload");
        crate::vault::create_vault(&t.root_str()).unwrap();
        let meta = crate::vault::create_note(&t.root_str(), "机密").unwrap();
        let body = crate::vault::read_note(&t.root_str(), &meta.path).unwrap();
        let mut conn = store::open(&t.root_str()).unwrap();
        let id = store::bind_note(&mut conn, &meta.path, "机密", &body).unwrap();
        sync::init_note(&t.root_str(), &id, &body).unwrap();

        let salt = crate::crypto::random_salt();
        let cipher = SyncCipher::new("口令口令", &salt).unwrap();
        let remote = LocalDirRemote::new(&t.remote);
        let report =
            sync_with_remote_cipher(&t.root_str(), &remote, Some(&cipher)).unwrap();
        assert!(report.encrypted);
        assert_eq!(report.uploaded, 1);

        // 远端文件是密文
        let raw = remote.read(&id).unwrap().unwrap();
        assert!(
            crate::crypto::is_encrypted(&raw),
            "远端快照必须是密文，实际开头: {:?}",
            &raw[..raw.len().min(8)]
        );
        // 密文里不应出现正文明文片段
        assert!(!String::from_utf8_lossy(&raw).contains("机密"));

        // 本地 .md 仍是明文（R4 数据所有权）
        let local = crate::vault::read_note(&t.root_str(), &meta.path).unwrap();
        assert!(local.contains("机密"));
    }

    /// 用同一口令的另一台「设备」能把密文解密并采纳成 .md。
    #[test]
    fn e2ee_adopts_with_same_password() {
        let src = TempVault::new("e2ee-src");
        crate::vault::create_vault(&src.root_str()).unwrap();
        let meta = crate::vault::create_note(&src.root_str(), "共享笔记").unwrap();
        let body = crate::vault::read_note(&src.root_str(), &meta.path).unwrap();
        let mut conn = store::open(&src.root_str()).unwrap();
        let id = store::bind_note(&mut conn, &meta.path, "共享笔记", &body).unwrap();
        sync::init_note(&src.root_str(), &id, &body).unwrap();

        let salt = crate::crypto::random_salt();
        let cipher = SyncCipher::new("同一把口令", &salt).unwrap();
        let remote = LocalDirRemote::new(&src.remote);
        sync_with_remote_cipher(&src.root_str(), &remote, Some(&cipher)).unwrap();

        // 另一台设备：空库 + 相同远端 + 相同口令
        let dst = TempVault::new("e2ee-dst");
        crate::vault::create_vault(&dst.root_str()).unwrap();
        let dst_cipher = SyncCipher::new("同一把口令", &salt).unwrap();
        let report =
            sync_with_remote_cipher(&dst.root_str(), &remote, Some(&dst_cipher)).unwrap();
        assert_eq!(report.adopted, 1);

        let metas = crate::vault::list_notes(&dst.root_str()).unwrap();
        assert_eq!(metas.len(), 1);
        let adopted = crate::vault::read_note(&dst.root_str(), &metas[0].path).unwrap();
        assert!(adopted.contains("共享笔记"), "采纳内容: {adopted}");
    }

    /// 口令不同 → 同步必须报错中止，且绝不能把密文当正文写进 .md。
    #[test]
    fn e2ee_wrong_password_aborts_without_corrupting_md() {
        let src = TempVault::new("e2ee-bad-src");
        crate::vault::create_vault(&src.root_str()).unwrap();
        let meta = crate::vault::create_note(&src.root_str(), "原始").unwrap();
        let body = crate::vault::read_note(&src.root_str(), &meta.path).unwrap();
        let mut conn = store::open(&src.root_str()).unwrap();
        let id = store::bind_note(&mut conn, &meta.path, "原始", &body).unwrap();
        sync::init_note(&src.root_str(), &id, &body).unwrap();

        let salt = crate::crypto::random_salt();
        let cipher = SyncCipher::new("正确口令", &salt).unwrap();
        let remote = LocalDirRemote::new(&src.remote);
        sync_with_remote_cipher(&src.root_str(), &remote, Some(&cipher)).unwrap();

        let dst = TempVault::new("e2ee-bad-dst");
        crate::vault::create_vault(&dst.root_str()).unwrap();
        let bad = SyncCipher::new("错误口令", &salt).unwrap();
        let err = sync_with_remote_cipher(&dst.root_str(), &remote, Some(&bad)).unwrap_err();
        assert!(err.contains("解密失败"), "实际错误: {err}");

        // 目的端不得产生任何 .md（不能把密文当正文落地）
        let metas = crate::vault::list_notes(&dst.root_str()).unwrap();
        assert!(metas.is_empty(), "错口令时不应落地任何笔记");
    }

    /// 未开 E2EE 的旧明文快照，在开了 E2EE 之后仍能读（兼容性）。
    #[test]
    fn e2ee_reads_legacy_plaintext_snapshots() {
        let t = TempVault::new("e2ee-legacy");
        crate::vault::create_vault(&t.root_str()).unwrap();
        let meta = crate::vault::create_note(&t.root_str(), "老数据").unwrap();
        let body = crate::vault::read_note(&t.root_str(), &meta.path).unwrap();
        let mut conn = store::open(&t.root_str()).unwrap();
        let id = store::bind_note(&mut conn, &meta.path, "老数据", &body).unwrap();
        sync::init_note(&t.root_str(), &id, &body).unwrap();

        // 先以明文同步一次
        let remote = LocalDirRemote::new(&t.remote);
        sync_with_remote(&t.root_str(), &remote).unwrap();
        assert!(!crate::crypto::is_encrypted(&remote.read(&id).unwrap().unwrap()));

        // 再以 E2EE 同步：应能读懂旧明文、不报错
        let salt = crate::crypto::random_salt();
        let cipher = SyncCipher::new("新口令", &salt).unwrap();
        let report =
            sync_with_remote_cipher(&t.root_str(), &remote, Some(&cipher)).unwrap();
        assert_eq!(report.unchanged, 1, "旧明文快照应被正常读取且无变更");
    }

    // ---------- 增量对拍（M3 遗留项：未改动即跳过 GET） ----------

    /// 包一层计数远端：记录 `read` 被调用了几次，用来证明「未改动就不下载」。
    struct CountingRemote {
        inner: LocalDirRemote,
        reads: std::cell::Cell<usize>,
    }

    impl CountingRemote {
        fn new(dir: impl AsRef<Path>) -> Self {
            Self {
                inner: LocalDirRemote::new(dir),
                reads: std::cell::Cell::new(0),
            }
        }
        fn reads(&self) -> usize {
            self.reads.get()
        }
        fn reset(&self) {
            self.reads.set(0);
        }
    }

    impl RemoteStore for CountingRemote {
        fn list_ids(&self) -> Result<Vec<String>, String> {
            self.inner.list_ids()
        }
        fn list_entries(&self) -> Result<Vec<RemoteEntry>, String> {
            self.inner.list_entries()
        }
        fn state_key(&self) -> String {
            self.inner.state_key()
        }
        fn read(&self, note_id: &str) -> Result<Option<Vec<u8>>, String> {
            self.reads.set(self.reads.get() + 1);
            self.inner.read(note_id)
        }
        fn write(&self, note_id: &str, bytes: &[u8]) -> Result<(), String> {
            self.inner.write(note_id, bytes)
        }
        fn list_attachments(&self) -> Result<Vec<RemoteEntry>, String> {
            self.inner.list_attachments()
        }
        fn read_attachment(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
            self.inner.read_attachment(name)
        }
        fn write_attachment(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
            self.inner.write_attachment(name, bytes)
        }
    }

    /// 建一个库、一篇笔记，返回 (vault, note_id)。
    fn seed_vault(tag: &str, title: &str) -> (TempVault, String) {
        let t = TempVault::new(tag);
        crate::vault::create_vault(&t.root_str()).unwrap();
        let meta = crate::vault::create_note(&t.root_str(), title).unwrap();
        let body = crate::vault::read_note(&t.root_str(), &meta.path).unwrap();
        let mut conn = store::open(&t.root_str()).unwrap();
        let id = store::bind_note(&mut conn, &meta.path, title, &body).unwrap();
        sync::init_note(&t.root_str(), &id, &body).unwrap();
        (t, id)
    }

    /// 第一次同步上传；第二次在**什么都没改**的情况下同步，必须一次 GET 都不发。
    #[test]
    fn incremental_skips_get_when_nothing_changed() {
        let (t, _id) = seed_vault("incr-skip", "稳定");
        let remote = CountingRemote::new(&t.remote);

        let first = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(first.uploaded, 1, "首轮应上传");
        remote.reset();

        let second = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(second.unchanged, 1, "次轮应判定未变更");
        assert_eq!(second.merged, 0);
        assert_eq!(second.uploaded, 0);
        assert_eq!(second.adopted, 0);
        assert_eq!(second.probed, 0, "未变更时不应下载任何快照");
        assert_eq!(remote.reads(), 0, "未变更时一次 GET 都不该发");
    }

    /// 本地改了正文 → 次轮必须重新下载对拍并合并。
    #[test]
    fn incremental_probes_when_local_crdt_changed() {
        let (t, id) = seed_vault("incr-local", "本地改");
        let remote = CountingRemote::new(&t.remote);
        sync_with_remote(&t.root_str(), &remote).unwrap();
        remote.reset();

        // 改本地正文（会推进 .crdt 文件的 size/mtime，指纹随之改变）
        sync::update_text(&t.root_str(), &id, "# 本地改\n追加了一行内容").unwrap();

        let report = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert!(report.probed >= 1, "本地变更后必须重新对拍");
        assert_eq!(remote.reads(), 1, "只有这篇笔记需要 GET");
    }

    /// 远端 etag 变了（别的设备写过）→ 必须重新下载并合并，而不是被跳过。
    #[test]
    fn incremental_probes_when_remote_etag_changed() {
        let (t, id) = seed_vault("incr-remote", "远端改");
        let remote = CountingRemote::new(&t.remote);
        sync_with_remote(&t.root_str(), &remote).unwrap();
        remote.reset();

        // 模拟另一台设备基于同一祖先追加内容后写回远端
        let local_bytes = sync::export_snapshot(&t.root_str(), &id).unwrap().unwrap();
        let mut base = automerge::AutoCommit::load(&local_bytes).unwrap();
        let mut other = base.fork();
        {
            let (_, obj) = other.get(automerge::ROOT, sync::TEXT_KEY).unwrap().unwrap();
            let len = other.length(&obj);
            other.splice_text(&obj, len, 0, " 另一台设备").unwrap();
        }
        remote.write(&id, &other.save()).unwrap();

        let report = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(report.probed, 1, "远端 etag 变了必须重新下载");
        assert_eq!(report.merged, 1, "应合并对端改动");
        let body = crate::vault::read_note(
            &t.root_str(),
            &crate::vault::list_notes(&t.root_str()).unwrap()[0].path,
        )
        .unwrap();
        assert!(body.contains("另一台设备"), "合并后应含对端内容: {body}");
    }

    /// 同一远端连跑三轮：状态文件应稳定，第二、三轮都是零 GET（不能每轮都重新上传）。
    #[test]
    fn incremental_reaches_steady_state() {
        let (t, _id) = seed_vault("incr-steady", "稳态");
        let remote = CountingRemote::new(&t.remote);

        let r1 = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!((r1.uploaded, r1.unchanged, r1.probed), (1, 0, 0));

        remote.reset();
        let r2 = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!((r2.uploaded, r2.merged, r2.unchanged, r2.probed), (0, 0, 1, 0));
        assert_eq!(remote.reads(), 0);

        remote.reset();
        let r3 = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!((r3.uploaded, r3.merged, r3.unchanged, r3.probed), (0, 0, 1, 0));
        assert_eq!(remote.reads(), 0, "稳态后不应再下载");
    }

    /// M5：稳态（没人改过任何笔记）下，同步前的索引步骤应完全跳过——
    /// 不读正文、不重建 FTS/标签/双链，`reindexed` 为 0。
    #[test]
    fn steady_state_does_not_reindex_notes() {
        let (t, _id) = seed_vault("m5-reindex", "稳态索引");
        let remote = CountingRemote::new(&t.remote);

        let first = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert!(first.reindexed >= 1, "首轮索引指纹还没写全，应重建");

        let second = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(second.reindexed, 0, "稳态下不应重建任何笔记的索引");
    }

    /// M5：源文件在应用外部被改过（指纹变了）时必须重建索引，否则搜索/标签会陈旧。
    #[test]
    fn reindexes_note_whose_source_changed() {
        let (t, _id) = seed_vault("m5-reindex-outside", "外部改");
        let remote = CountingRemote::new(&t.remote);
        sync_with_remote(&t.root_str(), &remote).unwrap();

        // 模拟「另一个编辑器改了 .md」：直接写文件，绕过 write_note 的索引刷新
        let path = crate::vault::list_notes(&t.root_str()).unwrap()[0].path.clone();
        let old = crate::vault::read_note(&t.root_str(), &path).unwrap();
        crate::vault::write_note(&t.root_str(), &path, &format!("{old}\n\n手工追加 #新标签")).unwrap();

        let report = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(report.reindexed, 1, "源文件变了必须重建该篇索引");

        // 重建之后新标签能被检索到，证明 FTS/标签索引确实刷新了
        let conn = store::open(&t.root_str()).unwrap();
        let cloud = store::tag_cloud(&conn).unwrap();
        assert!(cloud.iter().any(|c| c.tag == "新标签"), "新标签应进入索引");
    }

    /// 不同远端（state_key 不同）不能共用同步进度。
    #[test]
    fn incremental_state_is_per_remote() {
        let (t, _id) = seed_vault("incr-per-remote", "双远端");
        let remote_a = CountingRemote::new(t.remote.join("a"));
        fs::create_dir_all(t.remote.join("a")).unwrap();
        sync_with_remote(&t.root_str(), &remote_a).unwrap();

        // 换个远端：本地已同步过 A，但那不影响 B —— B 仍应判为「远端缺失」需上传
        let remote_b = CountingRemote::new(t.remote.join("b"));
        fs::create_dir_all(t.remote.join("b")).unwrap();
        let report = sync_with_remote(&t.root_str(), &remote_b).unwrap();
        assert_eq!(report.uploaded, 1, "新远端必须重新上传，不能复用 A 的进度");
    }

    // ---------- M4 附件同步 ----------

    /// PROPFIND 响应里解析附件名：只认内容寻址的名字，目录条目要跳过。
    #[test]
    fn parse_attachment_entries_filters_directories_and_foreign_files() {
        let xml = r#"<?xml version="1.0"?>
<D:multistatus xmlns:D="DAV:">
  <D:response><D:href>/dav/attachments/</D:href><D:propstat><D:prop><D:getetag>"dir"</D:getetag></D:prop></D:propstat></D:response>
  <D:response><D:href>/dav/attachments/0123456789abcdef-a.png</D:href><D:propstat><D:prop><D:getetag>"v1"</D:getetag></D:prop></D:propstat></D:response>
  <D:response><D:href>/dav/attachments/README.txt</D:href><D:propstat><D:prop><D:getetag>"v2"</D:getetag></D:prop></D:propstat></D:response>
  <D:response><D:href>/dav/attachments/fedcba9876543210-b.jpg</D:href><D:propstat><D:prop><D:getetag>"v3"</D:getetag></D:prop></D:propstat></D:response>
</D:multistatus>"#;
        let entries = parse_attachment_entries(xml);
        let names: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            names,
            vec!["0123456789abcdef-a.png", "fedcba9876543210-b.jpg"],
            "目录条目与非内容寻址文件都应被过滤"
        );
        assert_eq!(entries[0].etag.as_deref(), Some("v1"));
    }

    /// 本地附件要能上传到远端 `attachments/` 子目录。
    #[test]
    fn sync_uploads_local_attachments() {
        let (t, _id) = seed_vault("att-upload", "带图");
        let imported =
            crate::attachments::import_bytes(&t.root_str(), "带图.md", "截图.png", b"\x89PNG-fake-bytes")
                .unwrap();
        // 图片落在笔记同名的 `.assets/` 里，而不是库根
        assert_eq!(imported.rel_path, format!("带图.assets/{}", imported.name));

        let remote = LocalDirRemote::new(&t.remote);
        let report = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(report.attachments_pushed, 1);
        assert_eq!(report.attachments_pulled, 0);

        let remote_files = remote.list_attachments().unwrap();
        assert_eq!(remote_files.len(), 1);
        // 远端是平铺的云端键：目录用 `~1` 表示
        assert_eq!(remote_files[0].id, format!("带图.assets~1{}", imported.name));
    }

    /// 远端已有的附件要能拉到本地（另一台设备的图不再裂）。
    #[test]
    fn sync_pulls_remote_attachments() {
        let src = TempVault::new("att-src");
        crate::vault::create_vault(&src.root_str()).unwrap();
        let imported =
            crate::attachments::import_bytes(&src.root_str(), "", "图.png", b"png-data").unwrap();
        let remote = LocalDirRemote::new(&src.remote);
        let first = sync_with_remote(&src.root_str(), &remote).unwrap();
        assert_eq!(first.attachments_pushed, 1);

        // 另一台设备：空库，同一远端
        let dst = TempVault::new("att-dst");
        crate::vault::create_vault(&dst.root_str()).unwrap();
        let report = sync_with_remote(&dst.root_str(), &remote).unwrap();
        assert_eq!(report.attachments_pulled, 1);

        let local = crate::attachments::list(&dst.root_str()).unwrap();
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].name, imported.name);
        assert_eq!(
            crate::attachments::read_bytes(&dst.root_str(), &imported.rel_path).unwrap(),
            b"png-data"
        );
    }

    /// 附件不可变，所以第二轮同步必须一个字节都不传。
    #[test]
    fn sync_attachments_are_idempotent() {
        let (t, _id) = seed_vault("att-idem", "幂等");
        crate::attachments::import_bytes(&t.root_str(), "", "a.png", b"aaa").unwrap();
        let remote = LocalDirRemote::new(&t.remote);

        let first = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(first.attachments_pushed, 1);

        let second = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(second.attachments_pushed, 0, "已在远端的不该重复上传");
        assert_eq!(second.attachments_pulled, 0, "本地已有的不该重复下载");
    }

    /// 开启 E2EE 后附件也必须以密文出本机；本地仍是明文；同口令能解回来。
    #[test]
    fn e2ee_encrypts_attachments_on_remote() {
        let src = TempVault::new("att-e2ee-src");
        crate::vault::create_vault(&src.root_str()).unwrap();
        let imported =
            crate::attachments::import_bytes(&src.root_str(), "", "秘密.png", b"SECRET-IMAGE-BYTES")
                .unwrap();

        let salt = crate::crypto::random_salt();
        let cipher = SyncCipher::new("同一把口令", &salt).unwrap();
        let remote = LocalDirRemote::new(&src.remote);
        let report = sync_with_remote_cipher(&src.root_str(), &remote, Some(&cipher)).unwrap();
        assert_eq!(report.attachments_pushed, 1);

        // 远端必须是密文，且不含原始字节片段（云端键已把目录压进名字）
        let key = cloud_key(&imported.rel_path);
        let raw = remote.read_attachment(&key).unwrap().unwrap();
        assert!(
            crate::crypto::is_encrypted(&raw),
            "远端附件必须是密文，实际开头: {:?}",
            &raw[..raw.len().min(8)]
        );
        assert!(!raw.windows(6).any(|w| w == b"SECRET"));

        // 本地附件仍是明文原件
        assert_eq!(
            crate::attachments::read_bytes(&src.root_str(), &imported.rel_path).unwrap(),
            b"SECRET-IMAGE-BYTES"
        );

        // 另一台设备用同一口令能解回明文
        let dst = TempVault::new("att-e2ee-dst");
        crate::vault::create_vault(&dst.root_str()).unwrap();
        let dst_cipher = SyncCipher::new("同一把口令", &salt).unwrap();
        let report =
            sync_with_remote_cipher(&dst.root_str(), &remote, Some(&dst_cipher)).unwrap();
        assert_eq!(report.attachments_pulled, 1);
        assert_eq!(
            crate::attachments::read_bytes(&dst.root_str(), &imported.rel_path).unwrap(),
            b"SECRET-IMAGE-BYTES"
        );
    }

    /// 文件名不含内容哈希的附件不参与同步（无从判重，需先跑「规范化附件」）。
    #[test]
    fn attachments_without_cid_are_skipped() {
        let (t, _id) = seed_vault("att-skip", "跳过");
        // 模拟用户手工拷进 attachments/ 的文件
        let dir = crate::attachments::attachment_dir(std::path::Path::new(&t.root_str()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("随手放的.png"), b"raw").unwrap();

        let remote = LocalDirRemote::new(&t.remote);
        let report = sync_with_remote(&t.root_str(), &remote).unwrap();
        assert_eq!(report.attachments_skipped, 1);
        assert_eq!(report.attachments_pushed, 0);
        assert!(remote.list_attachments().unwrap().is_empty());
    }
}
