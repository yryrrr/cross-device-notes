//! R5 版本历史：自动快照 + 环形缓冲 + 命名里程碑。
//!
//! 设计要点（对齐开发计划 §4.5）：
//! - 每次内容变更**保存前**对「变更前正文」做快照，存 `.note-app/history/<note_id>/`。
//! - 连续相同快照按内容哈希去重跳过。
//! - 环形缓冲默认 30（区间 25–50），淘汰最旧的**非里程碑**快照。
//! - 恢复操作本身可撤销：恢复前先对当前正文做一次快照。
//!
//! R9 端到端加密（开启后）：
//! - 需求要求「打开加密后，版本历史快照也应存储密文而非明文」。快照正文因此
//!   与 CRDT 快照同层处理：**落盘前用同一个库密钥加密**（XChaCha20-Poly1305，
//!   见 `crypto.rs`），元数据里的 `encrypted` 标记便于诊断。
//! - 密钥只在内存里（用户本次会话解锁得到）。未解锁时不写新快照——宁可少一条
//!   历史，也不把明文落到开启加密的库里。
//! - 旧明文快照仍可读（无魔数即按明文处理），不需要迁移脚本。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

use crate::crypto;
use crate::vault;

/// 侧车目录下的历史子目录名。
pub const HISTORY_DIR: &str = "history";
/// 每个笔记的索引文件名。
pub const INDEX_FILE: &str = "index.json";
/// 环形缓冲容量（上限，超过后淘汰最旧的非里程碑快照）。
pub const RING_CAPACITY: usize = 30;

/// 一条历史快照的元数据。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotMeta {
    /// 快照 ID（`<timestamp>-<hash8>`，文件名为 `<id>.md`）
    pub id: String,
    /// 单调递增序号（同一秒内多次快照时用于稳定排序，不依赖随机哈希）
    #[serde(default)]
    pub seq: u64,
    /// 正文内容哈希（十六进制，用于去重）
    pub hash: String,
    /// 创建时间（unix 秒）
    pub created_at: u64,
    /// 正文字节数
    pub size: usize,
    /// 是否为命名里程碑（里程碑不参与环形淘汰）
    pub milestone: bool,
    /// 里程碑名称（仅 milestone=true 时有意义）
    pub label: Option<String>,
    /// 快照正文是否以密文存储（R9：开启 E2EE 后历史快照也不落明文）
    #[serde(default)]
    pub encrypted: bool,
}

/// 历史索引文件结构。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HistoryIndex {
    snapshots: Vec<SnapshotMeta>,
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn content_hash(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let digest = hasher.finalize();
    // 取前 8 字节做短哈希（去重用途，无需全长）
    digest
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

/// 解锁校验用的固定标记（能解出它即说明口令正确）。
const UNLOCK_MARKER: &[u8] = b"note-app history unlock marker v1";
/// 解锁校验文件名（与各笔记的历史目录同级）。
const UNLOCK_CHECK: &str = "unlock-check.bin";

/// 会话密钥表：库根路径 → 32 字节正文密钥。
///
/// 按库隔离（而不是全局单值），这样一次运行内先后打开过多个库也不会串密钥。
fn sessions() -> &'static std::sync::Mutex<std::collections::HashMap<String, [u8; 32]>> {
    static SESSIONS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, [u8; 32]>>,
    > = std::sync::OnceLock::new();
    SESSIONS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn check_path(root: &Path) -> PathBuf {
    vault::sidecar_dir(root).join(HISTORY_DIR).join(UNLOCK_CHECK)
}

/// 用 E2EE 口令解锁本库的历史加密能力（密钥只留在内存）。
///
/// 首次解锁会写入一个校验标记，之后每次解锁都必须能把它解回来，
/// 因此**口令错误会在这里就报错**，而不是等到读某条历史时才失败。
pub fn unlock(root: &str, password: &str) -> Result<(), String> {
    if password.trim().is_empty() {
        return Err("请提供端到端加密口令".to_string());
    }
    let salt = vault::e2ee_salt(root)?
        .ok_or_else(|| "笔记库尚未生成 E2EE 盐，无法解锁历史".to_string())?;
    let key = crypto::derive_key(password, &salt)?;

    let root_path = PathBuf::from(root);
    let path = check_path(&root_path);
    if path.exists() {
        let raw = fs::read(&path).map_err(|e| format!("读取解锁校验文件失败: {e}"))?;
        let plain = crypto::decrypt_with_key(&key, &raw)?;
        if plain != UNLOCK_MARKER {
            return Err("口令错误".to_string());
        }
    } else {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("创建历史目录失败: {e}"))?;
        }
        let sealed = crypto::encrypt_with_key(&key, UNLOCK_MARKER, &salt)?;
        fs::write(&path, sealed).map_err(|e| format!("写入解锁校验文件失败: {e}"))?;
    }

    sessions()
        .lock()
        .map_err(|_| "会话密钥状态被污染".to_string())?
        .insert(root.to_string(), key);

    // 既然已经拿到密钥，就顺带把历史里遗留的明文快照转成密文。
    // 需求要求「开启加密后快照应为密文」，这一步让既有库也能达标。
    if let Err(e) = encrypt_plaintext_snapshots(root, &key) {
        eprintln!("历史快照加密迁移部分失败: {e}");
    }
    Ok(())
}

/// 把库里仍为明文的旧快照就地加密，并回写索引标记。
///
/// 幂等：已经是密文的文件跳过。单条失败不中断整体，最后汇总报错。
pub fn encrypt_plaintext_snapshots(root: &str, key: &[u8; 32]) -> Result<usize, String> {
    let root_path = PathBuf::from(root);
    let root_dir = vault::sidecar_dir(&root_path).join(HISTORY_DIR);
    let salt = match vault::e2ee_salt(root)? {
        Some(s) => s,
        None => return Ok(0),
    };
    let entries = match fs::read_dir(&root_dir) {
        Ok(e) => e,
        Err(_) => return Ok(0), // 还没有任何历史目录
    };

    let mut converted = 0usize;
    let mut failures: Vec<String> = Vec::new();

    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Some(note_id) = entry.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        let mut index = load_index(&root_path, &note_id);
        let mut dirty = false;
        for meta in index.snapshots.iter_mut() {
            if meta.encrypted {
                continue;
            }
            let path = history_dir(&root_path, &note_id).join(format!("{}.md", meta.id));
            let raw = match fs::read(&path) {
                Ok(r) => r,
                Err(_) => continue, // 文件已丢失，交给 prune 处理
            };
            if crypto::is_encrypted(&raw) {
                // 文件其实已是密文，只是索引没标记
                meta.encrypted = true;
                dirty = true;
                continue;
            }
            match crypto::encrypt_with_key(key, &raw, &salt) {
                Ok(sealed) => match fs::write(&path, sealed) {
                    Ok(_) => {
                        meta.encrypted = true;
                        dirty = true;
                        converted += 1;
                    }
                    Err(e) => failures.push(format!("{note_id}/{}: {e}", meta.id)),
                },
                Err(e) => failures.push(format!("{note_id}/{}: {e}", meta.id)),
            }
        }
        if dirty {
            save_index(&root_path, &note_id, &index)?;
        }
    }

    if !failures.is_empty() {
        return Err(format!(
            "{} 条快照加密失败（其余已处理）: {}",
            failures.len(),
            failures.join("; ")
        ));
    }
    Ok(converted)
}

/// 丢弃内存里的密钥（下次写快照前需要重新解锁）。
pub fn lock(root: &str) {
    if let Ok(mut map) = sessions().lock() {
        map.remove(root);
    }
}

/// 当前是否已解锁。
pub fn is_unlocked(root: &str) -> bool {
    session_key(root).is_some()
}

fn session_key(root: &str) -> Option<[u8; 32]> {
    sessions().lock().ok().and_then(|m| m.get(root).copied())
}

fn history_dir(root: &Path, note_id: &str) -> PathBuf {
    vault::sidecar_dir(root).join(HISTORY_DIR).join(note_id)
}

fn index_path(root: &Path, note_id: &str) -> PathBuf {
    history_dir(root, note_id).join(INDEX_FILE)
}

fn load_index(root: &Path, note_id: &str) -> HistoryIndex {
    let path = index_path(root, note_id);
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => HistoryIndex::default(),
    }
}

fn save_index(root: &Path, note_id: &str, index: &HistoryIndex) -> Result<(), String> {
    let dir = history_dir(root, note_id);
    fs::create_dir_all(&dir).map_err(|e| format!("创建历史目录失败: {e}"))?;
    let text = serde_json::to_string_pretty(index).map_err(|e| format!("序列化历史索引失败: {e}"))?;
    fs::write(index_path(root, note_id), text).map_err(|e| format!("写入历史索引失败: {e}"))
}

/// 对**变更前正文**做一次快照。
///
/// 返回 `Some(meta)` 表示新建了快照；`None` 表示内容与上次快照相同（去重跳过），
/// 或库已开启 E2EE 但本次会话尚未解锁——此时**宁可不写**，也不落明文。
pub fn snapshot(root: &str, note_id: &str, content: &str) -> Result<Option<SnapshotMeta>, String> {
    let root_path = PathBuf::from(root);
    let mut index = load_index(&root_path, note_id);
    let hash = content_hash(content);

    // 去重：与最后一条快照内容相同则跳过
    if let Some(last) = index.snapshots.last() {
        if last.hash == hash {
            return Ok(None);
        }
    }

    // E2EE 开启时的密钥处理（见模块文档：未解锁不落明文）
    let encrypted = vault::create_vault(root)?.e2ee_enabled;
    let key = if encrypted {
        match session_key(root) {
            Some(k) => Some(k),
            None => return Ok(None),
        }
    } else {
        None
    };

    let created_at = now_unix();
    // 同一次运行内单调递增，保证同一秒内的多条快照仍有确定顺序
    let seq = index.snapshots.iter().map(|s| s.seq).max().unwrap_or(0) + 1;
    let mut id = format!("{created_at}-{seq}-{hash}");
    let mut counter = 2;
    while history_dir(&root_path, note_id)
        .join(format!("{id}.md"))
        .exists()
    {
        id = format!("{created_at}-{seq}-{hash}-{counter}");
        counter += 1;
    }

    let dir = history_dir(&root_path, note_id);
    fs::create_dir_all(&dir).map_err(|e| format!("创建历史目录失败: {e}"))?;
    let path = dir.join(format!("{id}.md"));
    match key {
        Some(k) => {
            let salt = vault::e2ee_salt(root)?
                .ok_or_else(|| "笔记库缺少 E2EE 盐，无法加密历史快照".to_string())?;
            let sealed = crypto::encrypt_with_key(&k, content.as_bytes(), &salt)?;
            fs::write(&path, sealed).map_err(|e| format!("写入历史快照失败: {e}"))?;
        }
        None => {
            fs::write(&path, content).map_err(|e| format!("写入历史快照失败: {e}"))?;
        }
    }

    let meta = SnapshotMeta {
        id,
        seq,
        hash,
        created_at,
        size: content.len(),
        milestone: false,
        label: None,
        encrypted: key.is_some(),
    };
    index.snapshots.push(meta.clone());
    prune(&root_path, note_id, &mut index)?;
    save_index(&root_path, note_id, &index)?;
    Ok(Some(meta))
}

/// 环形淘汰：超过容量时从最旧的**非里程碑**快照开始删除。
fn prune(root: &Path, note_id: &str, index: &mut HistoryIndex) -> Result<(), String> {
    while index.snapshots.len() > RING_CAPACITY {
        // 找到最旧的、非里程碑的快照下标
        let victim = index
            .snapshots
            .iter()
            .position(|s| !s.milestone);
        match victim {
            Some(idx) => {
                let removed = index.snapshots.remove(idx);
                let path = history_dir(root, note_id).join(format!("{}.md", removed.id));
                // 删除文件失败不影响索引正确性（下次还会尝试）
                let _ = fs::remove_file(path);
            }
            // 全部是里程碑：不再淘汰（里程碑永不被自动删除）
            None => break,
        }
    }
    Ok(())
}

/// 列出某笔记的全部快照（按时间/序号正序）。
pub fn list_snapshots(root: &str, note_id: &str) -> Result<Vec<SnapshotMeta>, String> {
    let root_path = PathBuf::from(root);
    let mut index = load_index(&root_path, note_id);
    index
        .snapshots
        .sort_by_key(|s| (s.created_at, s.seq, s.id.clone()));
    Ok(index.snapshots)
}

/// 读取某条快照的正文（密文快照需要本库已解锁）。
pub fn read_snapshot(root: &str, note_id: &str, snapshot_id: &str) -> Result<String, String> {
    let root_path = PathBuf::from(root);
    let path = history_dir(&root_path, note_id).join(format!("{snapshot_id}.md"));
    let raw = fs::read(&path).map_err(|e| format!("读取历史快照 {snapshot_id} 失败: {e}"))?;

    if !crypto::is_encrypted(&raw) {
        // 旧版明文快照：直接按 UTF-8 处理（无需迁移）
        return String::from_utf8(raw).map_err(|e| format!("历史快照 {snapshot_id} 不是合法文本: {e}"));
    }

    let key = session_key(root).ok_or_else(|| {
        "该历史快照已加密，请先在版本历史面板中用同步口令解锁".to_string()
    })?;
    let plain = crypto::decrypt_with_key(&key, &raw)?;
    String::from_utf8(plain).map_err(|e| format!("历史快照 {snapshot_id} 解密后不是合法文本: {e}"))
}

/// 把某条快照标记为命名里程碑（里程碑不参与环形淘汰）。
pub fn mark_milestone(
    root: &str,
    note_id: &str,
    snapshot_id: &str,
    label: &str,
) -> Result<SnapshotMeta, String> {
    let root_path = PathBuf::from(root);
    let mut index = load_index(&root_path, note_id);
    let meta = index
        .snapshots
        .iter_mut()
        .find(|s| s.id == snapshot_id)
        .ok_or_else(|| format!("快照不存在: {snapshot_id}"))?;
    meta.milestone = true;
    meta.label = Some(label.to_string());
    let result = meta.clone();
    save_index(&root_path, note_id, &index)?;
    Ok(result)
}

/// 恢复：返回旧版本正文，**同时先对当前正文做快照**（保证恢复本身可撤销）。
///
/// 调用方拿到返回值后负责写回 `.md` 与 CRDT。
pub fn restore(
    root: &str,
    note_id: &str,
    snapshot_id: &str,
    current_content: &str,
) -> Result<String, String> {
    let old = read_snapshot(root, note_id, snapshot_id)?;
    // 恢复前先快照当前状态 —— 「恢复到旧版本」这一步本身可回退
    snapshot(root, note_id, current_content)?;
    Ok(old)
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
            let dir = crate::test_support::temp_root(&format!("hist-{tag}"));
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
    fn snapshot_dedupes_identical_content() {
        let t = TempVault::new("dedupe");
        let r = t.root_str();
        assert!(snapshot(&r, "n1", "hello").unwrap().is_some());
        // 内容相同 -> 跳过
        assert!(snapshot(&r, "n1", "hello").unwrap().is_none());
        // 内容不同 -> 新建
        assert!(snapshot(&r, "n1", "hello world").unwrap().is_some());
        assert_eq!(list_snapshots(&r, "n1").unwrap().len(), 2);
    }

    #[test]
    fn ring_buffer_evicts_oldest_non_milestone() {
        let t = TempVault::new("ring");
        let r = t.root_str();
        // 造 35 个不同快照，容量 30 -> 应被淘汰到 30
        for i in 0..35 {
            snapshot(&r, "n1", &format!("content-{i}")).unwrap();
        }
        let list = list_snapshots(&r, "n1").unwrap();
        assert_eq!(list.len(), RING_CAPACITY);
        // 保留的是最新的 30 个（content-5 .. content-34）
        assert_eq!(read_snapshot(&r, "n1", &list[0].id).unwrap(), "content-5");
        assert_eq!(
            read_snapshot(&r, "n1", &list[RING_CAPACITY - 1].id).unwrap(),
            "content-34"
        );
    }
    #[test]
    fn milestone_survives_ring_eviction() {
        let t = TempVault::new("milestone");
        let r = t.root_str();
        // 第一条快照标记为里程碑
        let first = snapshot(&r, "n1", "important-v1").unwrap().unwrap();
        mark_milestone(&r, "n1", &first.id, "v1.0 初稿").unwrap();
        // 再灌入超过容量的快照
        for i in 0..40 {
            snapshot(&r, "n1", &format!("later-{i}")).unwrap();
        }
        let list = list_snapshots(&r, "n1").unwrap();
        // 里程碑仍在
        let kept = list.iter().find(|s| s.id == first.id);
        assert!(kept.is_some(), "里程碑快照被误删");
        let kept = kept.unwrap();
        assert!(kept.milestone);
        assert_eq!(kept.label.as_deref(), Some("v1.0 初稿"));
        assert_eq!(read_snapshot(&r, "n1", &first.id).unwrap(), "important-v1");
    }

    #[test]
    fn restore_snapshots_current_state_first() {
        let t = TempVault::new("restore");
        let r = t.root_str();
        let v1 = snapshot(&r, "n1", "version-1").unwrap().unwrap();
        snapshot(&r, "n1", "version-2").unwrap();

        // 当前正文是 version-3，恢复到 v1
        let restored = restore(&r, "n1", &v1.id, "version-3").unwrap();
        assert_eq!(restored, "version-1");

        // 恢复前应已对 version-3 做快照（可撤销）
        let list = list_snapshots(&r, "n1").unwrap();
        let has_v3 = list
            .iter()
            .any(|s| read_snapshot(&r, "n1", &s.id).unwrap() == "version-3");
        assert!(has_v3, "恢复操作未对当前状态做快照，无法撤销");
    }

    #[test]
    fn list_snapshots_sorted_ascending() {
        let t = TempVault::new("sorted");
        let r = t.root_str();
        for i in 0..5 {
            snapshot(&r, "n1", &format!("c{i}")).unwrap();
        }
        let list = list_snapshots(&r, "n1").unwrap();
        let times: Vec<u64> = list.iter().map(|s| s.created_at).collect();
        let mut sorted = times.clone();
        sorted.sort();
        assert_eq!(times, sorted);
    }

    /// 开启 E2EE 后未解锁：宁可不写快照，也不能把明文落盘。
    #[test]
    fn locked_e2ee_vault_skips_snapshot_instead_of_writing_plaintext() {
        let t = TempVault::new("locked");
        let r = t.root_str();
        vault::create_vault(&r).unwrap();
        vault::set_e2ee(&r, true).unwrap();

        assert!(snapshot(&r, "n1", "机密正文 v1").unwrap().is_none());
        assert!(!is_unlocked(&r));

        // 历史目录里不应出现任何快照文件
        let dir = history_dir(&PathBuf::from(&r), "n1");
        let md_count = fs::read_dir(&dir)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().extension().map(|x| x == "md").unwrap_or(false))
                    .count()
            })
            .unwrap_or(0);
        assert_eq!(md_count, 0, "未解锁时不应写入任何快照");
    }

    /// 解锁后快照必须是密文，且能原样读回。
    #[test]
    fn unlocked_e2ee_vault_writes_ciphertext_snapshots() {
        let t = TempVault::new("cipher");
        let r = t.root_str();
        vault::create_vault(&r).unwrap();
        vault::set_e2ee(&r, true).unwrap();
        unlock(&r, "correct horse").unwrap();

        let meta = snapshot(&r, "n1", "机密正文 v1").unwrap().unwrap();
        assert!(meta.encrypted, "元数据应标记为密文");

        let path = history_dir(&PathBuf::from(&r), "n1").join(format!("{}.md", meta.id));
        let raw = fs::read(&path).unwrap();
        assert!(crypto::is_encrypted(&raw), "落盘内容应为密文");
        assert!(
            !String::from_utf8_lossy(&raw).contains("机密"),
            "密文里不得出现正文明文"
        );

        assert_eq!(read_snapshot(&r, "n1", &meta.id).unwrap(), "机密正文 v1");
        lock(&r);
    }

    /// 口令错误必须在校验阶段就失败。
    #[test]
    fn wrong_password_fails_to_unlock() {
        let t = TempVault::new("wrongpw");
        let r = t.root_str();
        vault::create_vault(&r).unwrap();
        vault::set_e2ee(&r, true).unwrap();
        unlock(&r, "right-password").unwrap();
        lock(&r);

        let err = unlock(&r, "wrong-password").unwrap_err();
        assert!(
            err.contains("解密失败") || err.contains("口令错误"),
            "错误文案应指明口令问题，实际: {err}"
        );
        assert!(!is_unlocked(&r));
    }

    /// 锁定后读取密文快照应提示解锁，而不是返回乱码。
    #[test]
    fn encrypted_snapshot_requires_unlock_to_read() {
        let t = TempVault::new("relock");
        let r = t.root_str();
        vault::create_vault(&r).unwrap();
        vault::set_e2ee(&r, true).unwrap();
        unlock(&r, "pw").unwrap();
        let meta = snapshot(&r, "n1", "before lock").unwrap().unwrap();
        lock(&r);

        let err = read_snapshot(&r, "n1", &meta.id).unwrap_err();
        assert!(err.contains("解锁"), "应提示解锁，实际: {err}");
    }

    /// 先明文后开加密：解锁时把既有明文快照就地转成密文。
    #[test]
    fn unlock_converts_existing_plaintext_snapshots() {
        let t = TempVault::new("migrate");
        let r = t.root_str();
        vault::create_vault(&r).unwrap();
        let old = snapshot(&r, "n1", "旧明文快照").unwrap().unwrap();
        assert!(!old.encrypted);

        vault::set_e2ee(&r, true).unwrap();
        unlock(&r, "pw").unwrap();

        let path = history_dir(&PathBuf::from(&r), "n1").join(format!("{}.md", old.id));
        let raw = fs::read(&path).unwrap();
        assert!(crypto::is_encrypted(&raw), "旧明文快照应被转成密文");

        // 索引里的标记也要同步
        let listed = list_snapshots(&r, "n1").unwrap();
        assert!(listed.iter().all(|s| s.encrypted || s.id != old.id));

        // 转换后内容仍可读回
        assert_eq!(read_snapshot(&r, "n1", &old.id).unwrap(), "旧明文快照");
        lock(&r);
    }
}
