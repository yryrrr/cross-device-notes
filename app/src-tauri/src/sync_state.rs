//! 增量同步状态（R1 遗留项：WebDAV 增量对拍）。
//!
//! 每次同步后，把「这篇笔记上次同步时远端给的 etag」与「上次同步后本地 CRDT
//! 文件的指纹」记到 `.note-app/sync-state/<remote-key>.json`。下次同步时：
//!
//! - 远端 etag 没变、本地指纹也没变 → **连 GET 都不发**，直接跳过（unchanged）
//! - 任一变化 → 才下载、解密、合并
//!
//! 这解决了 M1 留下的「每次同步都把全部笔记的完整快照拉一遍」的问题：
//! 网络流量从「与笔记总数成正比」降到「与本次改动的笔记数成正比」。
//!
//! 状态文件纯缓存：删掉只会让下次同步退化成全量对拍，不丢数据、不影响正确性。
//! 因此体积失控或格式升级时可以直接重建。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// 状态目录（侧车内，不进用户视野）
const STATE_DIR: &str = "sync-state";
/// 状态文件格式版本；升级格式时递增，读到不认识的版本直接丢弃重建
const STATE_VERSION: u32 = 1;

/// 单篇笔记的上次同步记录
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    /// 上次同步完成后，远端给出的 etag（服务器不支持 getetag 时为 None）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    /// 上次同步完成后，本地 `.crdt` 文件的指纹（size-mtime）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<String>,
}

/// 某个远端对应的整份同步状态
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SyncState {
    #[serde(default)]
    version: u32,
    /// note_id → 记录
    #[serde(default)]
    entries: BTreeMap<String, Entry>,
}

impl Default for SyncState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

impl SyncState {
    pub fn get(&self, note_id: &str) -> Option<&Entry> {
        self.entries.get(note_id)
    }

    pub fn set(&mut self, note_id: &str, entry: Entry) {
        self.entries.insert(note_id.to_string(), entry);
    }

    /// 只保留给定 note-id 的记录（远端已删掉、本地也已清理的条目自然淘汰）。
    pub fn retain_ids(&mut self, ids: &[String]) {
        self.entries.retain(|k, _| ids.iter().any(|id| id == k));
    }

    #[cfg(test)] // 仅单测用它断言条目数，生产代码不读
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// 把 `state_key`（可能是任意 URL）压成一个安全的文件名。
/// 用简单的 FNV-1a 摘要 + 长度，避免路径分隔符与超长文件名。
pub fn state_file(root: &Path, state_key: &str) -> PathBuf {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in state_key.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    crate::vault::sidecar_dir(root)
        .join(STATE_DIR)
        .join(format!("{hash:016x}.json"))
}

/// 读取状态；文件缺失、损坏或版本不符都返回空状态（退化为全量对拍）。
pub fn load(root: &Path, state_key: &str) -> SyncState {
    let path = state_file(root, state_key);
    let Ok(raw) = fs::read(&path) else {
        return SyncState::default();
    };
    match serde_json::from_slice::<SyncState>(&raw) {
        Ok(state) if state.version == STATE_VERSION => state,
        _ => SyncState::default(),
    }
}

/// 写入状态（原子替换：先写 `.tmp` 再 rename，避免写到一半断电留下半份 JSON）。
pub fn save(root: &Path, state_key: &str, state: &SyncState) -> Result<(), String> {
    let path = state_file(root, state_key);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建同步状态目录失败: {e}"))?;
    }
    let body = serde_json::to_vec_pretty(state).map_err(|e| format!("序列化同步状态失败: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &body).map_err(|e| format!("写入同步状态失败: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("替换同步状态失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            // 走 test_support：%TEMP% 不可写时自动退到 target/test-tmp
            let path = crate::test_support::temp_root(&format!("syncstate-{tag}"));
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn missing_state_loads_empty() {
        let t = TempDir::new("missing");
        let state = load(&t.path, "webdav:https://example.com/sync/");
        assert_eq!(state.len(), 0);
    }

    #[test]
    fn roundtrip_preserves_entries() {
        let t = TempDir::new("roundtrip");
        let key = "webdav:https://example.com/sync/";
        let mut state = load(&t.path, key);
        state.set(
            "note-a",
            Entry {
                etag: Some("abc".into()),
                local: Some("12-345".into()),
            },
        );
        state.set("note-b", Entry::default());
        save(&t.path, key, &state).unwrap();

        let back = load(&t.path, key);
        assert_eq!(back.len(), 2);
        assert_eq!(back.get("note-a").unwrap().etag.as_deref(), Some("abc"));
        assert_eq!(back.get("note-b").unwrap().etag, None);
    }

    #[test]
    fn different_state_keys_do_not_share_progress() {
        let t = TempDir::new("keys");
        let mut state = load(&t.path, "dir:D:/sync-a");
        state.set("note-a", Entry { etag: None, local: Some("1-2".into()) });
        save(&t.path, "dir:D:/sync-a", &state).unwrap();

        // 换一个远端不能复用旧进度，否则会误判「已同步」而漏拉数据
        let other = load(&t.path, "dir:D:/sync-b");
        assert_eq!(other.len(), 0);
    }

    #[test]
    fn corrupted_file_loads_empty() {
        let t = TempDir::new("corrupt");
        let key = "dir:D:/sync-c";
        let path = state_file(&t.path, key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"not json at all").unwrap();
        assert_eq!(load(&t.path, key).len(), 0);
    }

    #[test]
    fn retain_ids_drops_removed_notes() {
        let mut state = SyncState::default();
        state.set("a", Entry::default());
        state.set("b", Entry::default());
        state.retain_ids(&["a".to_string()]);
        assert_eq!(state.len(), 1);
        assert!(state.get("a").is_some());
        assert!(state.get("b").is_none());
    }
}
