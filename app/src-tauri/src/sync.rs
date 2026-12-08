//! CRDT 正文同步层（R1 地基，M0 骨架 + M1 增量/墓碑/合并）。
//!
//! 职责：
//! - 每篇笔记对应一个 Automerge 文档，正文存为 CRDT `text` 类型
//! - 完整序列化持久化到 `.note-app/sync/<note-id>.crdt`
//! - 编辑时在**同一个 text 对象**上做增量替换，保留对象身份，累积 changes
//! - 软删除墓碑：文档根 map 上的 `deleted` 布尔字段（字段级独立合并）
//! - 跨设备合并：`merge` 对端完整文档（增量 changes 语义，传输单元为整文件快照）
//!
//! 设计说明（M1/M3）：
//! - 同步传输单元 = 整份 `.crdt`（Automerge 字节流，内含全部历史 changes）。
//!   对端 `load_incremental` + `merge` 即完成增量合并。
//! - **落盘是追加式日志**（M3）：每次保存只追加 `save_incremental()` 产生的新 changes，
//!   超 `COMPACT_THRESHOLD` 时才重写成完整快照。写放大与历史长度解耦。
//! - 墓碑 `deleted` 是独立字段：一端删除、另一端离线编辑正文，合并后 `deleted` 仍为 true
//!   （后者未触碰该字段），正文变化会回来但笔记保持删除态——这是「防复活」的关键。
//! - `.md` 仍是渲染/迁移真相（R4 硬底线），本层只是同步元数据，删除后不影响正文。
//!
//! 命名（M1 起）：`.crdt` 文件名用**跨设备稳定 note-id**（UUID，来自 store 层），
//! 取代 M0 的路径映射，使重命名/移动不破坏同步身份。

use automerge::transaction::Transactable;
use automerge::{AutoCommit, ObjType, ReadDoc, ROOT};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(test)]
use crate::vault::SIDECAR_DIR;

/// 侧车同步子目录名
pub const SYNC_DIR: &str = "sync";
/// 正文在 Automerge 文档中的字段名
pub const TEXT_KEY: &str = "text";
/// 软删除墓碑字段名（根 map 上的布尔值）
pub const DELETED_KEY: &str = "deleted";

/// 同步目录：<root>/.note-app/sync
/// （库目录不可写时侧车会回退到别处，见 `vault::resolve_sidecar`）
pub fn sync_dir(root: &Path) -> PathBuf {
    crate::vault::sidecar_dir(root).join(SYNC_DIR)
}

/// 笔记稳定 id → crdt 文件路径（M1：跨设备稳定 note-id 命名）
fn crdt_path(root: &Path, note_id: &str) -> PathBuf {
    sync_dir(root).join(format!("{note_id}.crdt"))
}

/// 本地 CRDT 文件的指纹（`size-mtime`），供增量同步判断「本地是否改过」。
///
/// 无 CRDT 文件（还没被同步/保存过）返回 `None`。
pub fn local_fingerprint(root: &str, note_id: &str) -> Option<String> {
    let path = crdt_path(&PathBuf::from(root), note_id);
    let meta = fs::metadata(&path).ok()?;
    let size = meta.len();
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!("{size}-{mtime}"))
}

/// 新建一个正文为 `text` 的 Automerge 文档。
#[cfg(test)]
#[doc(hidden)]
pub fn new_doc_for_test(text: &str) -> Result<AutoCommit, String> {
    new_doc(text)
}

fn new_doc(text: &str) -> Result<AutoCommit, String> {
    let mut doc = AutoCommit::new();
    let text_obj = doc
        .put_object(ROOT, TEXT_KEY, ObjType::Text)
        .map_err(|e| e.to_string())?;
    doc.splice_text(&text_obj, 0, 0, text)
        .map_err(|e| e.to_string())?;
    Ok(doc)
}

/// 从文档读取当前正文 text。
fn doc_text(doc: &AutoCommit) -> Result<String, String> {
    let (_, obj_id) = doc
        .get(ROOT, TEXT_KEY)
        .map_err(|e| e.to_string())?
        .ok_or("CRDT 文档缺少 text 字段")?;
    doc.text(&obj_id).map_err(|e| e.to_string())
}

/// 从文档读取墓碑字段（缺省视为未删除）。
fn doc_deleted(doc: &AutoCommit) -> bool {
    doc.get(ROOT, DELETED_KEY)
        .ok()
        .flatten()
        .map(|(v, _)| v.to_bool().unwrap_or(false))
        .unwrap_or(false)
}

/// CRDT 日志文件超过这个大小就做一次压缩（重写为单份快照）。
const COMPACT_THRESHOLD: u64 = 512 * 1024;

/// 把文档的新增 changes **追加**到 `.crdt` 日志文件。
///
/// 为什么是追加而不是每次全量重写：
/// - 每次保存都全量 `save()` 会把整份历史重新序列化一遍，写放大随历史线性增长；
/// 追加只写新产生的 changes（通常是几百字节）。
/// - 追加不会被长历史拖慢，且写入是单调的，断电最多损坏尾部（见 `load_doc` 的容忍策略）。
///
/// 何时压缩：文件超过 `COMPACT_THRESHOLD` 时改写成一份完整快照，
/// 保证长期使用不会无限膨胀。
fn persist(root: &Path, note_id: &str, doc: &mut AutoCommit) -> Result<(), String> {
    let path = crdt_path(root, note_id);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建同步目录失败: {e}"))?;
    }

    // 超大日志先压缩成完整快照（save() 同时把 save_cursor 推到当前 heads）
    let should_compact = fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > COMPACT_THRESHOLD;
    if should_compact {
        let bytes = doc.save();
        return fs::write(&path, bytes)
            .map_err(|e| format!("压缩写入 CRDT 状态 {} 失败: {e}", path.display()));
    }

    let delta = doc.save_incremental();
    if delta.is_empty() {
        return Ok(()); // 无新变更，不写盘
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("打开 CRDT 状态 {} 失败: {e}", path.display()))?;
    file.write_all(&delta)
        .map_err(|e| format!("追加 CRDT 变更失败: {e}"))?;
    // 落盘后才算保存成功（R1：异步可靠优先）
    file.sync_all()
        .map_err(|e| format!("刷盘 CRDT 变更失败: {e}"))?;
    Ok(())
}

/// 加载一篇笔记的 CRDT 文档；不存在返回 `None`。
///
/// 兼容两种文件格式：
/// - 追加式 change 日志（M3 起）
/// - 旧版完整快照（M1/M2 写出）
/// 二者都是合法的 automerge 字节流，`load_incremental` 都能吃下；
/// 日志尾部若被断电截断，`load_incremental` 会保留已成功解析的部分。
pub fn load_doc(root: &str, note_id: &str) -> Result<Option<AutoCommit>, String> {
    let root_path = PathBuf::from(root);
    let path = crdt_path(&root_path, note_id);
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read(&path).map_err(|e| format!("读取 CRDT 状态失败: {e}"))?;
    if raw.is_empty() {
        return Ok(None);
    }
    let mut doc = AutoCommit::new();
    doc.load_incremental(&raw)
        .map_err(|e| format!("加载 CRDT 状态失败: {e}"))?;
    // 把 save_cursor 推进到当前 heads，否则下次 save_incremental 会把
    // 全部历史再追加一遍（日志会平方级膨胀）。
    let _ = doc.save();
    Ok(Some(doc))
}

/// CRDT 状态是否已存在（只看文件是否在，不加载文档）。
///
/// M5：同步前要判断「这篇笔记是否已有可上传的快照」，原实现用
/// `export_snapshot(...)?.is_none()`，那会把整份 CRDT 日志加载并重新序列化一遍。
/// 万级库上这一步是同步耗时的主要来源，而它其实只需要一个 `stat`。
pub fn has_snapshot(root: &str, note_id: &str) -> bool {
    let path = crdt_path(&PathBuf::from(root), note_id);
    fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false)
}

/// 一次列目录拿到「全部已有非空 CRDT 日志的 note_id」。
///
/// M5：同步前要对每篇笔记判断「有没有快照可上传」。逐篇 `has_snapshot` 是
/// 一万次 `stat`；改成列一次 `sync/` 目录，同样的信息用一次目录遍历拿到。
pub fn snapshot_ids(root: &str) -> std::collections::HashSet<String> {
    let dir = sync_dir(&PathBuf::from(root));
    let mut out = std::collections::HashSet::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("crdt") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() == 0 {
            continue;
        }
        if let Some(stem) = path.file_stem() {
            out.insert(stem.to_string_lossy().to_string());
        }
    }
    out
}

/// 初始化一篇笔记的 CRDT 状态并落盘（幂等：已存在则跳过）。
pub fn init_note(root: &str, note_id: &str, text: &str) -> Result<(), String> {
    let root_path = PathBuf::from(root);
    if crdt_path(&root_path, note_id).exists() {
        return Ok(());
    }
    let mut doc = new_doc(text)?;
    persist(&root_path, note_id, &mut doc)
}

/// 更新一篇笔记的正文（在既有 text 对象上做增量替换，保留对象身份）。
/// 若 CRDT 状态不存在则视为初始化。
pub fn update_text(root: &str, note_id: &str, new_text: &str) -> Result<(), String> {
    let root_path = PathBuf::from(root);
    let Some(mut doc) = load_doc(root, note_id)? else {
        return init_note(root, note_id, new_text);
    };

    // 无变化则跳过，避免产生空 change
    if doc_text(&doc)? == new_text {
        return Ok(());
    }

    let (_, obj_id) = doc
        .get(ROOT, TEXT_KEY)
        .map_err(|e| e.to_string())?
        .ok_or("CRDT 文档缺少 text 字段")?;
    let old_len = doc.length(&obj_id);
    doc.splice_text(&obj_id, 0, old_len as isize, new_text)
        .map_err(|e| e.to_string())?;

    persist(&root_path, note_id, &mut doc)
}

/// 软删除：在 CRDT 文档根 map 上写 `deleted = true` 墓碑，并落盘。
/// 若 CRDT 状态不存在则新建一个空正文的已删除文档（保证墓碑可同步）。
pub fn mark_deleted(root: &str, note_id: &str) -> Result<(), String> {
    let root_path = PathBuf::from(root);
    let mut doc = match load_doc(root, note_id)? {
        Some(d) => d,
        None => new_doc("")?,
    };
    if doc_deleted(&doc) {
        return Ok(()); // 已删除，幂等
    }
    doc.put(ROOT, DELETED_KEY, true)
        .map_err(|e| e.to_string())?;
    persist(&root_path, note_id, &mut doc)
}

/// 清除墓碑（回收站还原时用）。
///
/// 注意：清墓碑不是「撤销删除操作」而是一次新的字段写入——LWW 下这会覆盖
/// `deleted=true`，因此在两端并发「一端还原、一端删除」时，后写入者胜出，
/// 这正是字段级 LWW 在元数据上的预期语义。
pub fn undelete(root: &str, note_id: &str) -> Result<(), String> {
    let root_path = PathBuf::from(root);
    let Some(mut doc) = load_doc(root, note_id)? else {
        return Ok(()); // 无状态即未删除
    };
    if !doc_deleted(&doc) {
        return Ok(());
    }
    doc.put(ROOT, DELETED_KEY, false)
        .map_err(|e| e.to_string())?;
    persist(&root_path, note_id, &mut doc)
}

/// 读取一篇笔记的 CRDT 正文（用于同步/校验；渲染仍以 .md 为准）。
/// 无 CRDT 状态返回 `None`。
///
/// M5 起生产代码改用 `has_snapshot`/`is_deleted` 判断状态——加载整份 CRDT
/// 只为读正文在万级库上代价过高；这个函数保留给单测做内容断言。
#[cfg(test)]
pub fn read_text(root: &str, note_id: &str) -> Result<Option<String>, String> {
    let Some(doc) = load_doc(root, note_id)? else {
        return Ok(None);
    };
    Ok(Some(doc_text(&doc)?))
}

/// 查询一篇笔记是否已删除（墓碑）。
pub fn is_deleted(root: &str, note_id: &str) -> Result<bool, String> {
    let Some(doc) = load_doc(root, note_id)? else {
        return Ok(false);
    };
    Ok(doc_deleted(&doc))
}

/// 导出这篇笔记的完整 CRDT 快照（供上传 WebDAV）。
/// 无状态返回 `None`。
pub fn export_snapshot(root: &str, note_id: &str) -> Result<Option<Vec<u8>>, String> {
    let Some(mut doc) = load_doc(root, note_id)? else {
        return Ok(None);
    };
    Ok(Some(doc.save()))
}

/// 合并对端的一整份 CRDT 快照（`remote` 字节），返回合并后的正文。
///
/// 语义：本地文档 `merge` 对端文档，CRDT 自动消解正文并发；`deleted` 墓碑字段
/// 独立合并（一端置 true、另一端未触碰 → 合并后仍 true）。合并结果落盘并返回正文。
pub fn merge_remote(root: &str, note_id: &str, remote: &[u8]) -> Result<String, String> {
    let root_path = PathBuf::from(root);
    let mut remote_doc = AutoCommit::load(remote).map_err(|e| format!("加载对端 CRDT 失败: {e}"))?;

    let mut local = match load_doc(root, note_id)? {
        Some(d) => d,
        None => {
            // 本地无状态：直接采纳对端并落盘
            let text = doc_text(&remote_doc)?;
            persist(&root_path, note_id, &mut remote_doc)?;
            return Ok(text);
        }
    };

    // 合并对端 changes 到本地
    local
        .merge(&mut remote_doc)
        .map_err(|e| format!("合并 CRDT 失败: {e}"))?;

    let merged_text = doc_text(&local)?;
    persist(&root_path, note_id, &mut local)?;
    Ok(merged_text)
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
            let root = crate::test_support::temp_root(&format!("sync-{tag}"));
            Self { root }
        }
        fn root_str(&self) -> String {
            self.root.display().to_string()
        }
    }

    impl Drop for TempVault {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// 构造一台「设备 B」的完整文档字节（模拟对端离线编辑）。
    /// 用独立 ActorId 的文档从零编辑，保证与 A 端并发。
    fn remote_edited(init: &str, edit: &str) -> Vec<u8> {
        let mut doc = new_doc(init).unwrap();
        let (_, obj_id) = doc.get(ROOT, TEXT_KEY).unwrap().unwrap();
        let old_len = doc.length(&obj_id);
        doc.splice_text(&obj_id, 0, old_len as isize, edit).unwrap();
        doc.save()
    }

    /// 从共同祖先 `base_text` fork 出两端（共享同一 text 对象身份），
    /// 本地端 append `local_append` 后落盘，对端 append `remote_append` 后返回其字节。
    /// 这是「两设备先同步再各自离线编辑」的真实并发模型。
    fn fork_concurrent(
        root: &Path,
        note_id: &str,
        base_text: &str,
        local_append: &str,
        remote_append: &str,
    ) -> Vec<u8> {
        let mut base = new_doc(base_text).unwrap();

        // 本地端（设备 A）
        let mut local = base.fork();
        {
            let (_, obj) = local.get(ROOT, TEXT_KEY).unwrap().unwrap();
            let len = local.length(&obj);
            local
                .splice_text(&obj, len, 0, local_append)
                .unwrap();
        }
        persist(root, note_id, &mut local).unwrap();

        // 对端（设备 B）
        let mut remote = base.fork();
        {
            let (_, obj) = remote.get(ROOT, TEXT_KEY).unwrap().unwrap();
            let len = remote.length(&obj);
            remote
                .splice_text(&obj, len, 0, remote_append)
                .unwrap();
        }
        remote.save()
    }

    #[test]
    fn init_then_read_roundtrip() {
        let t = TempVault::new("roundtrip");
        init_note(&t.root_str(), "note-1", "# 你好\n世界").unwrap();
        assert_eq!(
            read_text(&t.root_str(), "note-1").unwrap().as_deref(),
            Some("# 你好\n世界")
        );
        // crdt 文件落盘到 .note-app/sync/<note-id>.crdt
        assert!(t
            .root
            .join(SIDECAR_DIR)
            .join(SYNC_DIR)
            .join("note-1.crdt")
            .is_file());
    }

    #[test]
    fn init_note_is_idempotent() {
        let t = TempVault::new("idempotent");
        init_note(&t.root_str(), "n", "第一版").unwrap();
        init_note(&t.root_str(), "n", "第二版").unwrap();
        // 第二次 init 不覆盖既有内容
        assert_eq!(read_text(&t.root_str(), "n").unwrap().as_deref(), Some("第一版"));
    }

    #[test]
    fn update_preserves_identity_and_content() {
        let t = TempVault::new("update");
        init_note(&t.root_str(), "n", "第一版").unwrap();
        update_text(&t.root_str(), "n", "第二版内容").unwrap();
        assert_eq!(read_text(&t.root_str(), "n").unwrap().as_deref(), Some("第二版内容"));
        update_text(&t.root_str(), "n", "").unwrap();
        assert_eq!(read_text(&t.root_str(), "n").unwrap().as_deref(), Some(""));
    }

    #[test]
    fn update_without_existing_state_initializes() {
        let t = TempVault::new("auto-init");
        update_text(&t.root_str(), "x", "自动初始化").unwrap();
        assert_eq!(read_text(&t.root_str(), "x").unwrap().as_deref(), Some("自动初始化"));
    }

    #[test]
    fn read_missing_returns_none() {
        let t = TempVault::new("missing");
        assert_eq!(read_text(&t.root_str(), "nope").unwrap(), None);
        assert!(!is_deleted(&t.root_str(), "nope").unwrap());
    }

    #[test]
    fn tombstone_is_persistent_and_idempotent() {
        let t = TempVault::new("tomb");
        init_note(&t.root_str(), "n", "正文").unwrap();
        assert!(!is_deleted(&t.root_str(), "n").unwrap());

        mark_deleted(&t.root_str(), "n").unwrap();
        assert!(is_deleted(&t.root_str(), "n").unwrap());
        // 幂等
        mark_deleted(&t.root_str(), "n").unwrap();
        assert!(is_deleted(&t.root_str(), "n").unwrap());
        // 正文仍在（软删除不抹正文）
        assert_eq!(read_text(&t.root_str(), "n").unwrap().as_deref(), Some("正文"));
    }

    #[test]
    fn merge_remote_adopts_when_local_missing() {
        let t = TempVault::new("merge-adopt");
        let remote = remote_edited("", "对端内容");
        let merged = merge_remote(&t.root_str(), "n", &remote).unwrap();
        assert_eq!(merged, "对端内容");
        assert_eq!(read_text(&t.root_str(), "n").unwrap().as_deref(), Some("对端内容"));
    }

    #[test]
    fn merge_concurrent_edits_preserves_both_sides() {
        // 从共同祖先 fork：A 端 append「A端补充」，B 端 append「B端补充」，
        // 合并后二者并存（CRDT 字符级合并，且是 append 故顺序确定：先祖先、后两段追加）。
        let t = TempVault::new("merge-both");
        let remote = fork_concurrent(
            &t.root,
            "n",
            "共同开头",
            " A端补充",
            " B端补充",
        );
        let merged = merge_remote(&t.root_str(), "n", &remote).unwrap();
        assert!(merged.contains("共同开头"));
        assert!(merged.contains("A端补充"));
        assert!(merged.contains("B端补充"));
    }

    #[test]
    fn tombstone_survives_concurrent_edit_merge() {
        // A 端删除（墓碑），B 端离线继续编辑正文；合并后墓碑必须仍为 true（防复活）
        let t = TempVault::new("tomb-merge");
        init_note(&t.root_str(), "n", "原始").unwrap();

        // 从**删除前的本地文档** fork 出 B 端（共享同一 text 对象身份），
        // 再在祖先后追加内容 —— 这是真实并发：两设备先同步、再各自离线编辑/删除。
        let mut local_before_delete = load_doc(&t.root_str(), "n").unwrap().unwrap();
        let mut remote = local_before_delete.fork();
        {
            let (_, obj) = remote.get(ROOT, TEXT_KEY).unwrap().unwrap();
            let len = remote.length(&obj);
            remote
                .splice_text(&obj, len, 0, " 离线设备继续编辑的内容")
                .unwrap();
        }
        let remote_bytes = remote.save();

        // 本地随后删除（墓碑）
        mark_deleted(&t.root_str(), "n").unwrap();

        let _merged = merge_remote(&t.root_str(), "n", &remote_bytes).unwrap();

        assert!(is_deleted(&t.root_str(), "n").unwrap());
        // 正文回来了（保留 B 端编辑，可恢复），但删除态不变
        let text = read_text(&t.root_str(), "n").unwrap().unwrap();
        assert!(text.contains("离线设备"));
    }

    #[test]
    fn has_snapshot_tracks_crdt_file_presence() {
        let t = TempVault::new("has-snapshot");
        assert!(!has_snapshot(&t.root_str(), "n"));

        init_note(&t.root_str(), "n", "正文").unwrap();
        assert!(has_snapshot(&t.root_str(), "n"));

        // 写入后文件非空，仍然为真（has_snapshot 只看长度，不解析内容）
        update_text(&t.root_str(), "n", "改过的正文").unwrap();
        assert!(has_snapshot(&t.root_str(), "n"));
    }

    #[test]
    fn has_snapshot_is_false_for_empty_file() {
        let t = TempVault::new("empty-snapshot");
        let dir = sync_dir(&t.root);
        fs::create_dir_all(&dir).unwrap();
        fs::write(crdt_path(&t.root, "n"), b"").unwrap();
        assert!(!has_snapshot(&t.root_str(), "n"), "空文件不算有快照");
    }
}

