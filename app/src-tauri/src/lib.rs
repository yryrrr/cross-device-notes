mod attachments;
mod capture;
mod crypto;
mod lan;
mod links;
mod history;
mod localize;
mod settings;
#[cfg(test)]
mod scale_bench;
#[cfg(test)]
mod test_support;
mod store;
mod sync;
mod sync_state;
mod vault;
mod webdav;
mod zip;

use std::sync::Mutex;
use tauri::State;
// `emit` 只在桌面端的全局快捷键回调里用到，移动端没有 Emitter 的使用点，
// 无条件引入会有 unused_imports 警告（而且 tauri 的 mobile 构建把警告当噪声看）。
#[cfg(desktop)]
use tauri::Emitter;

use vault::{OpenVault, VaultConfig};

/// 创建或打开笔记库。若 `.note-app/meta.json` 不存在则新建并初始化。
#[tauri::command]
fn open_vault(state: State<'_, OpenVault>, root: String) -> Result<VaultConfig, String> {
    let config = vault::create_vault(&root)?;
    let mut guard = state.0.lock().map_err(|e| e.to_string())?;
    *guard = Some(config.clone());
    drop(guard);
    // 记住这次选的库，下次启动直接打开；记住失败不影响打开
    settings::update(|s| s.last_vault = Some(config.root.clone()));
    Ok(config)
}

/// 读取当前打开的库配置。
#[tauri::command]
fn get_vault(state: State<'_, OpenVault>) -> Result<Option<VaultConfig>, String> {
    let guard = state.0.lock().map_err(|e| e.to_string())?;
    Ok(guard.clone())
}

/// 重新探测当前库的可写性，并把结果写回 meta.json。
///
/// 只读状态一旦落进 meta.json 就会一直沿用，用户把程序加进杀软白名单、
/// 或把文件夹权限放开之后，没有这个命令就只能重启应用甚至换库。
#[tauri::command]
fn recheck_vault_writable(state: State<'_, OpenVault>) -> Result<VaultConfig, String> {
    let root = {
        let guard = state.0.lock().map_err(|e| e.to_string())?;
        guard
            .as_ref()
            .map(|c| c.root.clone())
            .ok_or_else(|| "还没有打开笔记库".to_string())?
    };
    let config = vault::refresh_read_only(&root)?;
    let mut guard = state.0.lock().map_err(|e| e.to_string())?;
    *guard = Some(config.clone());
    Ok(config)
}

// ---------- 本机设置（库记忆 / 主题 / 局域网） ----------

/// 读本机设置。前端启动时先拿这个，决定要不要自动开上次的库、用哪个主题。
#[tauri::command]
fn settings_get() -> settings::Settings {
    settings::snapshot()
}

/// 改本机设置。只传要改的字段，其余保持原值。
///
/// 参数逐个声明而不是收一个 `Settings`：前端只改主题时没必要把整个结构
/// 传上来（也就不会因为前端版本旧而把新字段冲成默认值）。
#[tauri::command]
fn settings_set(
    last_vault: Option<String>,
    theme: Option<String>,
    lan_enabled: Option<bool>,
    lan_port: Option<u16>,
    font_scale: Option<f64>,
) -> settings::Settings {
    settings::update(|s| {
        if let Some(v) = last_vault {
            s.last_vault = if v.is_empty() { None } else { Some(v) };
        }
        if let Some(v) = theme {
            if !v.is_empty() {
                s.theme = v;
            }
        }
        if let Some(v) = lan_enabled {
            s.lan_enabled = v;
        }
        if let Some(v) = lan_port {
            s.lan_port = v;
        }
        if let Some(v) = font_scale {
            // 0.8–1.6 之外的值必然是误传，夹住而不是报错
            s.font_scale = v.clamp(0.8, 1.6);
        }
    })
}

/// 最近打开的笔记（相对路径，新的在前）。
#[tauri::command]
fn settings_recent() -> Vec<String> {
    settings::snapshot().recent
}

/// 记一条最近打开。
#[tauri::command]
fn settings_remember(path: String) -> Vec<String> {
    settings::remember_recent(&path).recent
}

// ---------- 局域网同步 ----------

/// 启动局域网服务：手机在同一 Wi-Fi 下用浏览器打开返回的地址即可读写笔记。
#[tauri::command]
fn lan_start(state: State<'_, OpenVault>) -> Result<lan::LanStatus, String> {
    let root = current_root(&state)?;
    let token = settings::ensure_lan_token();
    let port = settings::snapshot().lan_port;
    let status = lan::start(&root, port, &token)?;
    // 实际端口可能因占用而变动，写回设置，下次就用这个
    settings::update(|s| {
        s.lan_port = status.port;
        s.lan_enabled = true;
    });
    Ok(status)
}

/// 停止局域网服务。
#[tauri::command]
fn lan_stop() -> lan::LanStatus {
    let status = lan::stop();
    settings::update(|s| s.lan_enabled = false);
    status
}

/// 查局域网服务状态（未启动时也会返回配对码，方便界面先显示）。
#[tauri::command]
fn lan_status(state: State<'_, OpenVault>) -> lan::LanStatus {
    let root = state
        .0
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|c| c.root.clone()))
        .unwrap_or_default();
    lan::status(&root)
}

/// 换一个配对码（手机上原来存的就失效了）。
#[tauri::command]
fn lan_rotate_token() -> String {
    settings::update(|s| s.lan_token = String::new());
    settings::ensure_lan_token()
}

/// 列出当前库全部笔记。
#[tauri::command]
fn list_notes(state: State<'_, OpenVault>) -> Result<Vec<vault::NoteMeta>, String> {
    let root = current_root(&state)?;
    vault::list_notes(&root)
}

/// 读取一篇笔记正文。
#[tauri::command]
fn read_note(state: State<'_, OpenVault>, path: String) -> Result<String, String> {
    let root = current_root(&state)?;
    vault::read_note(&root, &path)
}

/// 保存（覆盖写）一篇笔记正文：快照旧版本 + 写 `.md` + 累积 CRDT changes + 刷新 FTS。
#[tauri::command]
fn write_note(
    state: State<'_, OpenVault>,
    path: String,
    content: String,
) -> Result<(), String> {
    let root = current_root(&state)?;
    write_note_at(&root, &path, &content)
}

/// 保存一篇笔记的完整链路，供桌面命令与局域网服务共用。
///
/// 抽出来是为了保证「手机浏览器保存」和「桌面编辑器保存」走**完全相同**的
/// 路径：写 `.md` → 更新索引/FTS/标签/双链 → 累加 CRDT changes。
/// 若局域网那条路只写文件，手机改完 PC 端搜索就搜不到，同步也不知道变了。
///
/// **快照不再自动做**（M14）：早先每次保存都会对「变更前正文」拍一张，
/// 结果是用户改十次就多十条难以分辨的记录，历史面板里全是没有意义的
/// 「自动快照」，想回到某个有意义的状态反而找不到。现在快照只由
/// `take_snapshot` / `restore_history` 显式触发：用户点「快照」才留档，
/// 时间点由用户自己定义。代价是「改错了想回退」不再自动兜底——
/// 这是有意的取舍，用恢复前的自动快照（见 `restore`）和手动快照补上。
pub(crate) fn write_note_at(root: &str, path: &str, content: &str) -> Result<(), String> {
    let mut conn = store::open(root)?;
    let note_id = store::ensure_note(&mut conn, path)?;

    vault::write_note(root, path, content)?;

    // M5：正文已落盘，此时再取指纹并刷新索引——索引里记录的指纹永远与磁盘一致，
    // 后续同步扫目录时就能直接跳过这篇（不再读正文重算 FTS/标签/双链）。
    let title = vault::extract_title(content, path);
    let fp = vault::note_fingerprint(root, path);
    store::bind_note_cached(&mut conn, path, &title, content, fp.as_deref())?;

    sync::update_text(root, &note_id, content)
}

/// 新建笔记的完整链路，同样是桌面与局域网共用。
pub(crate) fn create_note_at(root: &str, title: &str) -> Result<vault::NoteMeta, String> {
    let meta = vault::create_note(root, title)?;

    // 以 .md 实际内容为准建立映射与 CRDT，避免二者不一致
    let content = vault::read_note(root, &meta.path)?;
    let mut conn = store::open(root)?;
    let title = vault::extract_title(&content, &meta.path);
    let fp = vault::note_fingerprint(root, &meta.path);
    let (note_id, _) =
        store::bind_note_cached(&mut conn, &meta.path, &title, &content, fp.as_deref())?;
    sync::init_note(root, &note_id, &content)?;
    Ok(meta)
}

/// 新建一篇笔记：写 `.md` + 初始化 CRDT 状态 + 建立 note-id 映射与索引。
#[tauri::command]
fn create_note(state: State<'_, OpenVault>, title: String) -> Result<vault::NoteMeta, String> {
    let root = current_root(&state)?;
    create_note_at(&root, &title)
}

/// 软删除一篇笔记：CRDT 墓碑 + 本地映射标记 + 移入回收站。
#[tauri::command]
fn delete_note(state: State<'_, OpenVault>, path: String) -> Result<(), String> {
    let root = current_root(&state)?;
    let conn = store::open(&root)?;
    if let Some(note_id) = store::note_id(&conn, &path)? {
        sync::mark_deleted(&root, &note_id)?;
        store::mark_deleted(&conn, &note_id)?;
    }
    vault::trash_note(&root, &path)
}

/// 全文搜索（FTS5 trigram，覆盖标题 + 正文）。
#[tauri::command]
fn search_notes(
    state: State<'_, OpenVault>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<store::SearchHit>, String> {
    let root = current_root(&state)?;
    let conn = store::open(&root)?;
    store::search(&conn, &query, limit.unwrap_or(20))
}

// ---------- R5 版本历史 ----------

/// 手动为当前正文拍一张快照（M14）。
///
/// 这是「快照」按钮的唯一入口：用户点一下，当前正文就成为一个可回退的
/// 时间点。与之配套，`write_note_at` 已不再自动快照，历史里因此只会有
/// 用户主动留下的时间点。
///
/// `label` 非空时顺手标成命名里程碑（里程碑不会被环形淘汰掉）。
/// 内容与上一张完全相同则返回 `None`，前端据此提示「内容未变」。
#[tauri::command]
fn take_snapshot(
    state: State<'_, OpenVault>,
    path: String,
    label: Option<String>,
) -> Result<Option<history::SnapshotMeta>, String> {
    let root = current_root(&state)?;
    let content = vault::read_note(&root, &path)?;
    let mut conn = store::open(&root)?;
    let note_id = store::ensure_note(&mut conn, &path)?;

    let Some(meta) = history::snapshot(&root, &note_id, &content)? else {
        return Ok(None);
    };

    match label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => history::mark_milestone(&root, &note_id, &meta.id, name).map(Some),
        None => Ok(Some(meta)),
    }
}

/// 列出某篇笔记的历史快照（按时间正序）。
#[tauri::command]
fn list_history(
    state: State<'_, OpenVault>,
    path: String,
) -> Result<Vec<history::SnapshotMeta>, String> {
    let root = current_root(&state)?;
    let conn = store::open(&root)?;
    let note_id = store::note_id(&conn, &path)?
        .ok_or_else(|| format!("笔记尚未建立索引，无历史记录: {path}"))?;
    history::list_snapshots(&root, &note_id)
}

/// 读取某条历史快照的正文（供对比预览）。
#[tauri::command]
fn read_history(
    state: State<'_, OpenVault>,
    path: String,
    snapshot_id: String,
) -> Result<String, String> {
    let root = current_root(&state)?;
    let conn = store::open(&root)?;
    let note_id = store::note_id(&conn, &path)?
        .ok_or_else(|| format!("笔记尚未建立索引: {path}"))?;
    history::read_snapshot(&root, &note_id, &snapshot_id)
}

/// 把某条快照标记为命名里程碑。
#[tauri::command]
fn mark_milestone(
    state: State<'_, OpenVault>,
    path: String,
    snapshot_id: String,
    label: String,
) -> Result<history::SnapshotMeta, String> {
    let root = current_root(&state)?;
    let conn = store::open(&root)?;
    let note_id = store::note_id(&conn, &path)?
        .ok_or_else(|| format!("笔记尚未建立索引: {path}"))?;
    history::mark_milestone(&root, &note_id, &snapshot_id, &label)
}

/// 恢复到某条历史快照：先快照当前正文（保证可撤销），再写回 `.md` 与 CRDT。
#[tauri::command]
fn restore_history(
    state: State<'_, OpenVault>,
    path: String,
    snapshot_id: String,
) -> Result<String, String> {
    let root = current_root(&state)?;
    let current = vault::read_note(&root, &path)?;
    let mut conn = store::open(&root)?;
    let note_id = store::note_id(&conn, &path)?
        .ok_or_else(|| format!("笔记尚未建立索引: {path}"))?;

    // restore 内部会先对 current 做快照
    let old = history::restore(&root, &note_id, &snapshot_id, &current)?;

    vault::write_note(&root, &path, &old)?;
    let title = vault::extract_title(&old, &path);
    let fp = vault::note_fingerprint(&root, &path);
    store::bind_note_cached(&mut conn, &path, &title, &old, fp.as_deref())?;
    sync::update_text(&root, &note_id, &old)?;
    Ok(old)
}

// ---------- R6 快速捕捉 ----------

/// 快速捕捉：把文本追加到当日速记文件，一步落盘。
#[tauri::command]
fn quick_capture(state: State<'_, OpenVault>, text: String) -> Result<capture::CaptureResult, String> {
    let root = current_root(&state)?;
    let result = capture::capture(&root, &text)?;
    // 让速记文件立刻可被搜索到
    if let Ok(body) = vault::read_note(&root, &result.path) {
        let mut conn = store::open(&root)?;
        let title = vault::extract_title(&body, &result.path);
        let fp = vault::note_fingerprint(&root, &result.path);
        let (note_id, _) = store::bind_note_cached(&mut conn, &result.path, &title, &body, fp.as_deref())?;
        if sync::has_snapshot(&root, &note_id) {
            sync::update_text(&root, &note_id, &body)?;
        } else {
            sync::init_note(&root, &note_id, &body)?;
        }
    }
    Ok(result)
}

/// 列出可浏览的速记文件。
#[tauri::command]
fn list_captures(state: State<'_, OpenVault>) -> Result<Vec<String>, String> {
    let root = current_root(&state)?;
    capture::list_captures(&root)
}

// ---------- R1 同步 ----------

/// 从库配置构造同步加密上下文（R9）：库开启了 E2EE 且给了口令时才有。
fn sync_cipher(root: &str, password: Option<&str>) -> Result<Option<webdav::SyncCipher>, String> {
    let config = vault::create_vault(root)?;
    if !config.e2ee_enabled {
        return Ok(None);
    }
    let password = password
        .filter(|p| !p.is_empty())
        .ok_or("笔记库已开启端到端加密，请提供口令")?;
    let salt = vault::e2ee_salt(root)?
        .ok_or("meta.json 缺少 E2EE 盐，无法派生密钥（请重新开启一次加密）")?;
    Ok(Some(webdav::SyncCipher::new(password, &salt)?))
}

/// 与 WebDAV 服务器做一次 CRDT 同步（开启了 E2EE 时远端只见密文）。
#[tauri::command]
fn sync_with_webdav(
    state: State<'_, OpenVault>,
    base_url: String,
    username: String,
    password: String,
    e2ee_password: Option<String>,
) -> Result<webdav::SyncReport, String> {
    let root = current_root(&state)?;
    let cipher = sync_cipher(&root, e2ee_password.as_deref())?;
    let remote = webdav::WebDavRemote::new(&base_url, &username, &password)?;
    webdav::sync_with_remote_cipher(&root, &remote, cipher.as_ref())
}

/// 与本地同步目录做一次 CRDT 同步（第三方同步盘/映射盘场景）。
#[tauri::command]
fn sync_with_local_dir(
    state: State<'_, OpenVault>,
    dir: String,
    e2ee_password: Option<String>,
) -> Result<webdav::SyncReport, String> {
    let root = current_root(&state)?;
    let cipher = sync_cipher(&root, e2ee_password.as_deref())?;
    let remote = webdav::LocalDirRemote::new(&dir);
    webdav::sync_with_remote_cipher(&root, &remote, cipher.as_ref())
}

// ---------- R8 标签与双链 ----------

/// 标签聚合视图：返回全部标签及其笔记数（不含已删除笔记）。
#[tauri::command]
fn tag_cloud(state: State<'_, OpenVault>) -> Result<Vec<store::TagCount>, String> {
    let root = current_root(&state)?;
    let conn = store::open(&root)?;
    store::tag_cloud(&conn)
}

/// 某个标签下的全部笔记。
#[tauri::command]
fn notes_by_tag(
    state: State<'_, OpenVault>,
    tag: String,
) -> Result<Vec<store::SearchHit>, String> {
    let root = current_root(&state)?;
    let conn = store::open(&root)?;
    store::notes_by_tag(&conn, &tag)
}

/// 某篇笔记的反向链接（谁引用了它）。
#[tauri::command]
fn backlinks(
    state: State<'_, OpenVault>,
    path: String,
) -> Result<Vec<store::Backlink>, String> {
    let root = current_root(&state)?;
    let conn = store::open(&root)?;
    // 反链按「标题 slug / 文件名 slug」匹配，这里同时试两种，取并集去重
    let title = vault::read_note(&root, &path)
        .map(|body| vault::extract_title(&body, &path))
        .unwrap_or_else(|_| path.clone());
    let mut out = store::backlinks(&conn, &links::normalize_target(&title))?;
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(&path)
        .trim_end_matches(".md");
    for item in store::backlinks(&conn, &links::normalize_target(stem))? {
        if !out.iter().any(|x| x.path == item.path) {
            out.push(item);
        }
    }
    Ok(out)
}

/// 把 `[[wiki-link]]` 目标解析成实际笔记路径（不存在返回 None）。
#[tauri::command]
fn resolve_link(
    state: State<'_, OpenVault>,
    target: String,
) -> Result<Option<String>, String> {
    let root = current_root(&state)?;
    let conn = store::open(&root)?;
    store::resolve_link(&conn, &links::normalize_target(&target))
}

// ---------- R9 端到端加密 ----------

/// 读取当前库的 E2EE 状态（是否开启；不返回盐与口令）。
#[tauri::command]
fn e2ee_status(state: State<'_, OpenVault>) -> Result<serde_json::Value, String> {
    let root = current_root(&state)?;
    let config = vault::create_vault(&root)?;
    Ok(serde_json::json!({
        "enabled": config.e2ee_enabled,
        "hasSalt": config.e2ee_salt.is_some(),
        "historyUnlocked": history::is_unlocked(&root),
    }))
}

/// 开启/关闭端到端加密（R9）。默认关闭；开启后远端只存密文。
///
/// 开启时若同时给了口令，会立刻解锁历史加密（并迁移既有明文快照）。
#[tauri::command]
fn set_e2ee_enabled(
    state: State<'_, OpenVault>,
    enabled: bool,
    password: Option<String>,
) -> Result<serde_json::Value, String> {
    let root = current_root(&state)?;
    let config = vault::set_e2ee(&root, enabled)?;
    // 同步内存中的当前库配置，避免 get_vault 返回过期开关
    {
        let mut guard = state.0.lock().map_err(|e| e.to_string())?;
        *guard = Some(config.clone());
    }

    let mut warning: Option<String> = None;
    if enabled {
        match password.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            Some(pw) => {
                if let Err(e) = history::unlock(&root, pw) {
                    warning = Some(format!("历史加密未能解锁: {e}"));
                }
            }
            None => {
                warning = Some("未提供口令，历史快照暂不写入（解锁后才恢复记录）".to_string());
            }
        }
    } else {
        history::lock(&root);
    }

    Ok(serde_json::json!({
        "enabled": config.e2ee_enabled,
        "hasSalt": config.e2ee_salt.is_some(),
        "historyUnlocked": history::is_unlocked(&root),
        "warning": warning,
    }))
}

/// 用 E2EE 口令解锁版本历史（密钥只留在内存）。
///
/// 首次解锁会写入校验标记，并顺带把遗留的明文快照转成密文。
#[tauri::command]
fn unlock_history(state: State<'_, OpenVault>, password: String) -> Result<serde_json::Value, String> {
    let root = current_root(&state)?;
    history::unlock(&root, &password)?;
    Ok(serde_json::json!({ "unlocked": true }))
}

/// 锁定版本历史（丢弃内存密钥）。
#[tauri::command]
fn lock_history(state: State<'_, OpenVault>) -> Result<serde_json::Value, String> {
    let root = current_root(&state)?;
    history::lock(&root);
    Ok(serde_json::json!({ "unlocked": false }))
}

/// 查询版本历史的解锁状态。
#[tauri::command]
fn history_lock_status(state: State<'_, OpenVault>) -> Result<serde_json::Value, String> {
    let root = current_root(&state)?;
    let config = vault::create_vault(&root)?;
    Ok(serde_json::json!({
        "e2ee": config.e2ee_enabled,
        "unlocked": history::is_unlocked(&root),
    }))
}

// ---------- 回收站（软删除还原） ----------

/// 列出回收站中的笔记（相对 `.note-app/trash/` 的路径 + 标题 + 删除时间）。
#[tauri::command]
fn list_trash(state: State<'_, OpenVault>) -> Result<Vec<vault::TrashEntry>, String> {
    let root = current_root(&state)?;
    vault::list_trash(&root)
}

/// 从回收站还原一篇笔记到原位（同名冲突则追加序号）。
#[tauri::command]
fn restore_from_trash(
    state: State<'_, OpenVault>,
    path: String,
) -> Result<vault::NoteMeta, String> {
    let root = current_root(&state)?;
    let meta = vault::restore_from_trash(&root, &path)?;

    // 还原后重建索引与 CRDT 身份：清除墓碑、恢复 FTS
    let content = vault::read_note(&root, &meta.path)?;
    let mut conn = store::open(&root)?;
    let title = vault::extract_title(&content, &meta.path);
    let fp = vault::note_fingerprint(&root, &meta.path);
    let (note_id, _) = store::bind_note_cached(&mut conn, &meta.path, &title, &content, fp.as_deref())?;
    if sync::has_snapshot(&root, &note_id) {
        sync::undelete(&root, &note_id)?;
        sync::update_text(&root, &note_id, &content)?;
    } else {
        sync::init_note(&root, &note_id, &content)?;
    }
    Ok(meta)
}

// ---------- R4 一键完整导出 ----------

/// 把整个笔记库完整导出到一个目录：`.md` 正文 + 标签/双链元数据 + 附件。
///
/// 导出的 `.md` 是原样纯文本（R4），不带任何私有格式；另外写一份
/// `note-app-export.json` 记录标签、双链与库信息，方便迁移。
#[tauri::command]
fn export_vault(state: State<'_, OpenVault>, dest: String) -> Result<serde_json::Value, String> {
    let root = current_root(&state)?;
    let report = vault::export_vault(&root, &dest)?;
    Ok(serde_json::json!({
        "dest": report.dest,
        "notes": report.notes,
        "attachments": report.attachments,
        "tags": report.tags,
        "links": report.links,
    }))
}

/// 不指定目标目录的一键导出（移动端用）。
///
/// Android 上目录选择器返回的是 SAF 的 content:// URI，底层 `std::fs` 用不了，
/// 所以没法像桌面那样「让用户挑一个文件夹」。这里替用户挑好位置：
/// 库根的同级目录 `export-<时间戳>/`，卸载应用才会清掉；导出报告的路径直接显示给用户，
/// 需要拷出去时通过系统分享。
#[tauri::command]
fn export_vault_default(
    state: State<'_, OpenVault>,
) -> Result<serde_json::Value, String> {
    let root = current_root(&state)?;
    let root_path = std::path::Path::new(&root);
    let parent = root_path
        .parent()
        .ok_or_else(|| format!("无法确定笔记库的上级目录: {root}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dest = parent.join(format!("export-{stamp}"));
    let dest_str = dest.display().to_string();
    let report = vault::export_vault(&root, &dest_str)?;
    Ok(serde_json::json!({
        "dest": report.dest,
        "notes": report.notes,
        "attachments": report.attachments,
        "tags": report.tags,
        "links": report.links,
    }))
}

// ---------- 移动端：导出到手机 ----------

/// 把整个库打成 zip，落在一个「可以被系统分享/另存」的位置，并返回它的绝对路径。
///
/// Android 上没有可写的普通目录（scoped storage），`export_vault` 那条「挑一个
/// 文件夹」的路走不通；这里改成产出单个文件，再交给前端通过原生桥走 SAF 另存
/// 或系统分享。桌面端也能用（就当是「打包备份」）。
#[tauri::command]
fn export_vault_zip(app: tauri::AppHandle, state: State<'_, OpenVault>) -> Result<serde_json::Value, String> {
    use tauri::Manager;
    let root = current_root(&state)?;
    let base = app
        .path()
        .app_cache_dir()
        .or_else(|_| app.path().app_data_dir())
        .map_err(|e| format!("无法确定导出目录: {e}"))?;
    let exports = base.join("exports");
    std::fs::create_dir_all(&exports).map_err(|e| format!("创建导出目录失败: {e}"))?;

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // 先导到临时目录，打包完删掉，避免在应用私有目录里留两份
    let stage = exports.join(format!(".stage-{stamp}"));
    let _ = std::fs::remove_dir_all(&stage);
    let report = vault::export_vault(&root, &stage.display().to_string())?;

    let zip_path = exports.join(format!("note-app-{stamp}.zip"));
    let zip_report = zip::zip_dir(&stage, &zip_path);
    let _ = std::fs::remove_dir_all(&stage);
    let zip_report = zip_report?;

    Ok(serde_json::json!({
        "path": zip_report.path,
        "bytes": zip_report.bytes,
        "entries": zip_report.entries,
        "notes": report.notes,
        "attachments": report.attachments,
    }))
}

// ---------- 附件（图片等）导入 ----------

/// 导入一段字节作为附件（前端粘贴剪贴板图片时用）。
///
/// `note_path` 是当前笔记，图片会落到它与同名的 `.assets/` 文件夹里；不传则退回
/// 库根 `attachments/`（历史行为，附件面板直接导入时用）。
///
/// `name` 只作提示用途，落盘名由内容哈希决定，因此同内容不会重复写盘。
/// 走 base64 而不是 `Vec<u8>`：Tauri 的命令参数是 JSON 序列化的，数字数组的
/// 体积约为原始字节的 3.5 倍，base64 只要 1.34 倍——粘贴 10MB 截图的差别很明显。
#[tauri::command]
fn import_attachment_bytes(
    state: State<'_, OpenVault>,
    name: String,
    data_base64: String,
    note_path: Option<String>,
) -> Result<attachments::Imported, String> {
    let root = current_root(&state)?;
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_base64.as_bytes())
        .map_err(|e| format!("附件内容解码失败: {e}"))?;
    if bytes.is_empty() {
        return Err("附件内容为空".to_string());
    }
    attachments::import_bytes(&root, note_path.as_deref().unwrap_or(""), &name, &bytes)
}

/// 导入一个已存在的本地文件作为附件（拖拽文件或「插入图片」对话框）。
#[tauri::command]
fn import_attachment_file(
    state: State<'_, OpenVault>,
    src: String,
    note_path: Option<String>,
) -> Result<attachments::Imported, String> {
    let root = current_root(&state)?;
    attachments::import_file(&root, note_path.as_deref().unwrap_or(""), &src)
}

/// 列出库内全部附件。
#[tauri::command]
fn list_attachments(state: State<'_, OpenVault>) -> Result<Vec<attachments::AttachmentInfo>, String> {
    let root = current_root(&state)?;
    attachments::list(&root)
}

/// 把一个远程/内联图片地址搬进笔记的 `.assets/`，返回可直接插入正文的 Markdown。
///
/// 粘进编辑器时就调用它：剪贴板里的图不一定有文件句柄（网页、微信、Word 复制
/// 出来的常常只是 `data:` 或一个 URL），只有落到库里才不会丢。
#[tauri::command]
fn localize_attachment_source(
    state: State<'_, OpenVault>,
    source: String,
    name: Option<String>,
    note_path: Option<String>,
) -> Result<attachments::Imported, String> {
    let root = current_root(&state)?;
    attachments::localize_source(
        &root,
        note_path.as_deref().unwrap_or(""),
        &source,
        name.as_deref().unwrap_or(""),
    )
}

/// 把一篇笔记里所有远程/内联图片搬进库内并改写正文（写回磁盘）。
#[tauri::command]
fn localize_note_images(
    state: State<'_, OpenVault>,
    path: String,
) -> Result<localize::LocalizeReport, String> {
    let root = current_root(&state)?;
    localize::localize_note(&root, &path)
}

/// 扫全库：哪些笔记的正文里还有没落盘的远程图片。
#[tauri::command]
fn scan_remote_images(state: State<'_, OpenVault>) -> Result<Vec<String>, String> {
    let root = current_root(&state)?;
    localize::scan_notes_with_remote_images(&root)
}

/// 把 `attachments/` 里手工放入的文件补成内容寻址命名（幂等）。
#[tauri::command]
fn normalize_attachments(state: State<'_, OpenVault>) -> Result<serde_json::Value, String> {
    let root = current_root(&state)?;
    let renamed = attachments::normalize_names(&root)?;
    Ok(serde_json::json!({ "renamed": renamed }))
}

/// 扫描没有被任何笔记引用的附件（M4 遗留：删掉笔记后图片会变成孤儿文件）。
#[tauri::command]
fn list_orphan_attachments(
    state: State<'_, OpenVault>,
) -> Result<Vec<attachments::AttachmentInfo>, String> {
    let root = current_root(&state)?;
    attachments::orphans(&root)
}

/// 删除一个孤儿附件。只删附件目录里的文件，不动任何 `.md`。
#[tauri::command]
fn delete_orphan_attachment(
    state: State<'_, OpenVault>,
    name: String,
) -> Result<serde_json::Value, String> {
    let root = current_root(&state)?;
    attachments::remove_orphan(&root, &name)?;
    Ok(serde_json::json!({ "deleted": name }))
}

fn current_root(state: &State<'_, OpenVault>) -> Result<String, String> {
    let guard = state.0.lock().map_err(|e| e.to_string())?;
    guard
        .as_ref()
        .map(|c| c.root.clone())
        .ok_or_else(|| "尚未打开任何笔记库".to_string())
}

/// 诊断用：把启动阶段写入 exe 同目录的 startup.log。
/// 定位「双击无反应」时，这是唯一能看到进度的手段（release 版没有控制台）。
///
/// 同时供 `vault` 等模块记录「库只能读」「侧车回退」这类只在运行期
/// 才能发现的问题——用户出问题时让他把 startup.log 发过来就能定位。
pub(crate) fn boot_log(stage: &str) {
    use std::io::Write;
    let path = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("startup.log")))
        .unwrap_or_else(|| std::path::PathBuf::from("startup.log"));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[lib] {stage}");
        let _ = f.flush();
    }
    println!("[lib] {stage}");
}

/// 挑一个真正可写的目录给 WebView2 当 user data 目录。
///
/// 背景：Tauri 默认把 WebView2 数据放在 `%LOCALAPPDATA%\<identifier>\EBWebView`，
/// 在 `tauri::manager::webview` 里对不存在的路径直接 `create_dir_all(...)?`。
/// 一旦 `%LOCALAPPDATA%` 不可写（企业策略、受管配置文件、安全软件拦截等），
/// 这一步就返回 `os error 5`，而 release 版是 GUI 子系统 + `panic = "abort"`，
/// 表现就是「双击没反应、没有窗口、没有日志」。所以这里按优先级探测候选目录，
/// 用第一个能真正写进文件的。
///
/// 顺序：exe 同目录（便携版最稳）→ %LOCALAPPDATA% → 临时目录。
#[cfg(desktop)]
fn pick_webview_data_dir() -> std::path::PathBuf {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();

    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    {
        candidates.push(dir.join("webview2-data"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(
            std::path::PathBuf::from(local)
                .join("com.www.app")
                .join("EBWebView"),
        );
    }
    candidates.push(std::env::temp_dir().join("com.www.app").join("EBWebView"));

    for candidate in &candidates {
        if std::fs::create_dir_all(candidate).is_err() {
            boot_log(&format!("WebView2 数据目录不可用（建目录失败）: {}", candidate.display()));
            continue;
        }
        // 能建目录不代表能写文件（只读挂载、配额、过滤驱动都会让写入失败），
        // 所以真的写一个探针文件再删掉。
        let probe = candidate.join(".write-probe");
        match std::fs::write(&probe, b"probe") {
            Ok(()) => {
                let _ = std::fs::remove_file(&probe);
                boot_log(&format!("WebView2 数据目录选定: {}", candidate.display()));
                return candidate.clone();
            }
            Err(err) => {
                boot_log(&format!(
                    "WebView2 数据目录不可写: {} ({err})",
                    candidate.display()
                ));
            }
        }
    }

    // 全都失败时返回最后一个，让 Tauri 自己报错——这时日志里已经有逐条原因了。
    boot_log("所有 WebView2 数据目录候选都不可写");
    candidates.pop().unwrap_or_else(std::env::temp_dir)
}

/// 桌面端专属插件：全局快捷键（R6）。
///
/// 移动端没有「程序在后台时按组合键唤起」这回事，而且
/// `tauri-plugin-global-shortcut` 在 crate 根就写了
/// `#![cfg(not(any(target_os = "android", target_os = "ios")))]`——
/// 整个 crate 在移动端是空的，引进来只会编译失败。所以按平台分叉。
#[cfg(desktop)]
fn attach_desktop_plugins<R: tauri::Runtime>(
    builder: tauri::Builder<R>,
) -> tauri::Builder<R> {
    builder.plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(|app, _shortcut, event| {
                // 只在按下时触发一次（避免松开再触发）
                if event.state() == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                    let _ = app.emit("quick-capture-triggered", ());
                }
            })
            .build(),
    )
}

#[cfg(mobile)]
fn attach_desktop_plugins<R: tauri::Runtime>(
    builder: tauri::Builder<R>,
) -> tauri::Builder<R> {
    boot_log("移动端：跳过全局快捷键插件（R6 由应用内按钮 + 系统分享承担）");
    builder
}

/// 桌面端 setup：手动建窗口（见 §19）+ 注册全局快捷键。
#[cfg(desktop)]
fn setup_app<R: tauri::Runtime>(
    app: &mut tauri::App<R>,
) -> Result<(), Box<dyn std::error::Error>> {
    boot_log("setup() 进入");
    let data_dir = pick_webview_data_dir();

    let window_config = app
        .config()
        .app
        .windows
        .first()
        .cloned()
        .ok_or_else(|| "tauri.conf.json 里没有配置任何窗口".to_string())?;
    boot_log(&format!(
        "准备创建窗口，data_directory={}",
        data_dir.display()
    ));
    match tauri::WebviewWindowBuilder::from_config(app.handle(), &window_config)
        .and_then(|builder| builder.data_directory(data_dir.clone()).build())
    {
        Ok(_) => boot_log("窗口创建成功"),
        Err(err) => {
            boot_log(&format!("窗口创建失败: {err}"));
            return Err(Box::<dyn std::error::Error>::from(err.to_string()));
        }
    }

    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    match app
        .global_shortcut()
        .register("CommandOrControl+Shift+Space")
    {
        Ok(()) => boot_log("全局快捷键注册成功"),
        Err(err) => boot_log(&format!("全局快捷键注册失败: {err}")),
    }

    // 自动打开上次的库。
    //
    // 为什么在后端做而不是等前端调 `open_vault`：前端拿到窗口时库状态是空的，
    // 得先渲染欢迎页再异步切过去，会闪一下；这里在窗口建好之后立刻恢复，
    // 前端 `get_vault` 直接就有值。目录不在了就跳过（用户可能移动/删除了），
    // 但**不清** `last_vault`——盘符暂时没挂载（U 盘、网络盘）时下次还能恢复。
    let remembered = settings::snapshot().last_vault;
    if let Some(root) = remembered {
        use tauri::Manager;
        match vault::create_vault(&root) {
            Ok(config) => {
                // 预热索引：首屏搜索/大纲不用等建库
                if let Err(err) = store::open(&config.root) {
                    boot_log(&format!("恢复的库索引不可用: {err}"));
                }
                let handle = app.handle().clone();
                if let Some(state) = handle.try_state::<OpenVault>() {
                    if let Ok(mut guard) = state.0.lock() {
                        *guard = Some(config.clone());
                        boot_log(&format!("已恢复上次的笔记库: {}", config.root));
                    }
                } else {
                    boot_log("恢复笔记库失败：拿不到 OpenVault 状态");
                }
            }
            Err(err) => boot_log(&format!("上次的笔记库无法打开（{root}）：{err}")),
        }
    } else {
        boot_log("没有上次打开的库，等待用户选择");
    }

    // 局域网服务：上次开着的就自动恢复，省得每次手动点
    let cfg = settings::snapshot();
    if cfg.lan_enabled {
        if let Some(root) = cfg.last_vault.clone() {
            let token = settings::ensure_lan_token();
            match lan::start(&root, cfg.lan_port, &token) {
                Ok(status) => boot_log(&format!(
                    "局域网服务已恢复，端口 {}，地址 {:?}",
                    status.port, status.urls
                )),
                Err(err) => boot_log(&format!("局域网服务恢复失败: {err}")),
            }
        }
    }

    boot_log("setup() 返回 Ok");
    Ok(())
}

/// 移动端 setup：窗口由系统 Activity 承载，没有「自己建窗口」这一步，也没有全局快捷键。
///
/// 首次启动就把库建在应用私有目录里，满足 R3「启动即写、不等同步」：
/// 用户打开应用立刻有可编辑的库，不必先走一遍「选择文件夹」再开始写。
#[cfg(mobile)]
fn setup_app<R: tauri::Runtime>(
    app: &mut tauri::App<R>,
) -> Result<(), Box<dyn std::error::Error>> {
    boot_log("setup() 进入（移动端）");
    use tauri::Manager;
    // 移动端没有「exe 同目录」也不一定有 LOCALAPPDATA：把设置目录钉到应用私有
    // 数据目录，否则主题、上次的库、LAN 设置每次启动都会丢。
    if let Ok(dir) = app.path().app_data_dir() {
        settings::set_base_dir(&dir);
        boot_log(&format!("设置目录: {}", dir.display()));
    }
    match mobile_vault_root(app.handle()) {
        Ok(root) => {
            boot_log(&format!("默认笔记库: {}", root.display()));
            match vault::create_vault(&root.display().to_string()) {
                Ok(config) => {
                    boot_log(&format!("默认笔记库就绪，vault_id={}", config.vault_id));
                    // 立刻建好索引，避免首屏第一次搜索要等建库。
                    if let Err(err) = store::open(&config.root) {
                        boot_log(&format!("默认笔记库索引不可用: {err}"));
                    }
                }
                Err(err) => boot_log(&format!("默认笔记库创建失败: {err}")),
            }
        }
        Err(err) => boot_log(&format!("无法确定默认笔记库位置: {err}")),
    }
    Ok(())
}

/// 移动端默认库位置：应用私有目录下的 `notes/`。
///
/// 为什么不用「让用户挑一个文件夹」作为默认路径：Android 的外部存储访问受
/// 分区存储（scoped storage）约束，任意目录的读写都要走 SAF（Storage Access
/// Framework）拿 URI 权限，而我们底层是 `std::fs`——它只认真实路径。
/// 应用私有目录（`/data/data/<pkg>/files`）是唯一稳定可写、且卸载才清理的位置，
/// 作为默认库最合适；用户仍可在界面里换成外部目录（走导出/同步）。
#[cfg(mobile)]
fn mobile_vault_root<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<std::path::PathBuf, String> {
    use tauri::Manager;
    let base = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("取应用数据目录失败: {e}"))?;
    let root = base.join("notes");
    std::fs::create_dir_all(&root)
        .map_err(|e| format!("创建笔记目录 {} 失败: {e}", root.display()))?;
    Ok(root)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    boot_log("run() 开始");
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init());
    let builder = attach_desktop_plugins(builder);
    builder
        .setup(move |app| setup_app(app))
        .manage(OpenVault(Mutex::new(None)))
        .invoke_handler(tauri::generate_handler![
            open_vault,
            get_vault,
            recheck_vault_writable,
            list_notes,
            read_note,
            write_note,
            create_note,
            delete_note,
            search_notes,
            take_snapshot,
            list_history,
            read_history,
            mark_milestone,
            restore_history,
            quick_capture,
            list_captures,
            sync_with_webdav,
            sync_with_local_dir,
            tag_cloud,
            notes_by_tag,
            backlinks,
            resolve_link,
            e2ee_status,
            set_e2ee_enabled,
            unlock_history,
            lock_history,
            history_lock_status,
            list_trash,
            restore_from_trash,
            export_vault,
            export_vault_default,
            export_vault_zip,
            import_attachment_bytes,
            import_attachment_file,
            localize_attachment_source,
            localize_note_images,
            scan_remote_images,
            list_attachments,
            normalize_attachments,
            list_orphan_attachments,
            delete_orphan_attachment,
            settings_get,
            settings_set,
            settings_recent,
            settings_remember,
            lan_start,
            lan_stop,
            lan_status,
            lan_rotate_token
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
    boot_log("run() 正常结束");
}
