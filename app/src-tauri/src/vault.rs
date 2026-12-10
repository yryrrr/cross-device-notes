//! 文件仓库（Vault）：R4 数据所有权地基。
//!
//! 职责：
//! - 管理笔记库根目录与 `.note-app/` 侧车目录的创建/初始化
//! - `meta.json` 库级配置（库 ID、设备 ID、加密开关、创建时间）
//! - 纯 `.md` 文件的列出 / 读取 / 写入 / 创建
//!
//! 设计底线（R4）：`.md` 文件永远是可被任意外部编辑器直接读取的纯文本；
//! `.note-app/` 只是本软件的加速/同步元数据，删除后不影响 `.md` 内容本身。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// 侧车目录名
pub const SIDECAR_DIR: &str = ".note-app";
/// 库级配置文件
pub const META_FILE: &str = "meta.json";

/// 库级配置（对应 `.note-app/meta.json`）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultConfig {
    /// 笔记库唯一 ID（客户端生成 UUID，永不改变）
    pub vault_id: String,
    /// 笔记库根目录绝对路径
    pub root: String,
    /// 库创建时间（unix 秒）
    pub created_at: u64,
    /// 当前设备 ID（UUID）
    pub device_id: String,
    /// E2EE 开关（R9，默认关闭）
    pub e2ee_enabled: bool,
    /// E2EE 密钥派生盐（base64，16 字节）；非机密，开启 E2EE 时生成一次后固定
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub e2ee_salt: Option<String>,
    /// 实际使用的侧车目录（仅当它**不在**库根内才有值；
    /// 库目录不可写时侧车会回退到别处，前端据此提示用户索引存在哪）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidecar: Option<String>,
    /// 库目录当前是否**只能读、不能写**（运行时探测结果）。
    /// 为真时不阻止打开——搜索、导出、复制笔记仍然有用——
    /// 但前端必须明确告知「保存会失败」。
    #[serde(default)]
    pub read_only: bool,
    /// 只读的具体原因（系统报错原文），用于让用户在界面上看到真实原因，
    /// 而不是只能猜「是不是权限问题」。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_reason: Option<String>,
}

/// 笔记列表条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteMeta {
    /// 相对库根的路径（含 .md 后缀，用 / 分隔）
    pub path: String,
    /// 标题（正文首行 `# xxx`，无则用文件名）
    pub title: String,
    /// 最后修改时间（unix 秒）
    pub modified_at: u64,
    /// 源文件指纹 `{size}-{mtime_nanos}`（M5：索引增量重建的判据）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub src_fp: Option<String>,
}

/// 当前打开的库（tauri 托管状态）
#[derive(Debug, Default)]
pub struct OpenVault(pub std::sync::Mutex<Option<VaultConfig>>);

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 库根 → 实际侧车目录的覆盖表。
///
/// 库目录本身不可写时（只读盘、受控文件夹访问、权限收紧的企业环境……），
/// 侧车不能硬塞在 `.note-app`，否则连打开笔记库这一步都失败。此时把侧车
/// 退到用户可写的位置，`.md` 仍然留在用户选的目录里——R4「纯文本可被任意
/// 外部编辑器直接读取」不受影响，丢掉的只是索引/同步/历史的加速目录。
static SIDECAR_OVERRIDES: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();

fn overrides() -> &'static Mutex<HashMap<String, PathBuf>> {
    SIDECAR_OVERRIDES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 归一化库根路径作为覆盖表的键（不碰磁盘，避免每次调用都 canonicalize）。
fn root_key(root: &Path) -> String {
    let s = root.display().to_string().replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

/// FNV-1a 64 位摘要，用于给「无法放在库内」的侧车目录取一个稳定的短名。
fn fnv1a_hex(s: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// 登记某个笔记库实际的侧车目录。
pub fn set_sidecar_root(root: &Path, sidecar: &Path) {
    let mut map = overrides().lock().unwrap_or_else(|e| e.into_inner());
    map.insert(root_key(root), sidecar.to_path_buf());
}

/// 清掉某个库根的侧车登记，让下一次 `resolve_sidecar` 重新按候选顺序挑。
pub fn clear_sidecar_root(root: &Path) {
    let mut map = overrides().lock().unwrap_or_else(|e| e.into_inner());
    map.remove(&root_key(root));
}

/// 已登记的侧车目录（未登记返回 `None`）。
pub fn sidecar_override(root: &Path) -> Option<PathBuf> {
    let map = overrides().lock().unwrap_or_else(|e| e.into_inner());
    map.get(&root_key(root)).cloned()
}

/// 拼接侧车目录路径：默认 `<root>/.note-app`；
/// 若该库已登记回退位置（见 [`resolve_sidecar`]），返回回退位置。
pub fn sidecar_dir(root: &Path) -> PathBuf {
    if let Some(p) = sidecar_override(root) {
        return p;
    }
    root.join(SIDECAR_DIR)
}

/// 探测目录是否**真的**可写：能建目录不代表能写文件
/// （Windows 上受控文件夹访问、只读卷、配额耗尽的报错点各不相同）。
///
/// 探测文件名故意**不以点开头**：我们要验证的是「这个目录能不能写」，
/// 而不是「这个目录能不能写隐藏文件」。有些安全软件专门拦点开头的
/// 新建目录/文件，那属于另一类问题，不该被误判成整个目录只读。
pub fn probe_writable(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("无法创建 {}: {e}", dir.display()))?;
    let probe = dir.join(format!("note-app-probe-{}.tmp", std::process::id()));
    fs::write(&probe, b"probe").map_err(|e| format!("目录不可写 {}: {e}", dir.display()))?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// 库根可写性的探测缓存：`root_key -> Ok(()) / Err(原因)`。
///
/// `create_vault` 在保存路径上会被频繁调用（每次写笔记做历史快照都会走），
/// 每次都真写一个探针文件纯属浪费；而权限在进程生命周期内极少中途变化，
/// 缓存一次即可。**只缓存成功的库根**：万一以后真被修好，也不至于永久只读——
/// 失败的每次都重新探，代价只是多一次失败的系统调用。
static ROOT_WRITABLE: OnceLock<Mutex<HashMap<String, ()>>> = OnceLock::new();

fn writable_cache() -> &'static Mutex<HashMap<String, ()>> {
    ROOT_WRITABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 探测库根是否可写，结果做进程内缓存（仅缓存成功）。
pub fn root_is_writable(root: &Path) -> Result<(), String> {
    let key = root_key(root);
    if writable_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&key)
    {
        return Ok(());
    }
    probe_writable(root)?;
    writable_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, ());
    Ok(())
}

/// 丢掉某个库根的可写性缓存，让下一次 [`root_is_writable`] 重新真写探测。
///
/// 用在「用户说权限已经改好了，请重试」这条路径上。缓存只存成功、失败本来
/// 每次都重探，所以这里真正要清的是「曾经成功、后来被收紧」的反向情况；
/// 一起清掉能让「我刚才把程序加进了杀软白名单」这类操作立刻生效，
/// 而不必让用户重启应用。
pub fn forget_writable(root: &Path) {
    let key = root_key(root);
    let mut map = writable_cache().lock().unwrap_or_else(|e| e.into_inner());
    map.remove(&key);
}

fn local_app_data_base() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("LOCALAPPDATA") {
        return Some(PathBuf::from(v));
    }
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData").join("Local"))
}

/// 决定某个笔记库的侧车目录，按顺序探测，首个可用的胜出：
///
/// 1. `<root>/.note-app` —— 首选，侧车跟着库走，最符合 R4
/// 2. `<exe 目录>/note-app-data/<hash>` —— 便携版场景：exe 所在目录通常可写
///    （程序本身就在那里运行，启动日志也写得进去）
/// 3. `%LOCALAPPDATA%/com.www.app/vaults/<hash>` —— 常规安装场景
/// 4. `%TEMP%/com.www.app/vaults/<hash>` —— 最后兜底
///
/// 两轮筛选：先找「已初始化过（有 meta.json）」且可写的候选，沿用它的
/// vault_id 与索引，避免权限反复变化时把用户的历史打散；再退化为
/// 「首个可写」的候选。结果登记进覆盖表，后续 `sidecar_dir()` 自动跟随。
pub fn resolve_sidecar(root: &Path) -> Result<PathBuf, String> {
    if let Some(p) = sidecar_override(root) {
        return Ok(p);
    }
    let key = fnv1a_hex(&root_key(root));
    let mut candidates: Vec<PathBuf> = vec![root.join(SIDECAR_DIR)];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("note-app-data").join(&key));
        }
    }
    if let Some(base) = local_app_data_base() {
        candidates.push(base.join("com.www.app").join("vaults").join(&key));
    }
    candidates.push(
        std::env::temp_dir()
            .join("com.www.app")
            .join("vaults")
            .join(&key),
    );

    let mut errors: Vec<String> = Vec::new();
    // 先看有没有「已经初始化过」的候选：库可能上次就回退过，
    // 或权限后来被修好。沿用既有 meta.json 才不会换掉 vault_id、
    // 也不会让索引/版本历史凭空重置。
    for cand in &candidates {
        if cand.join(META_FILE).is_file() && probe_writable(cand).is_ok() {
            set_sidecar_root(root, cand);
            return Ok(cand.clone());
        }
    }
    for cand in &candidates {
        match probe_writable(cand) {
            Ok(()) => {
                set_sidecar_root(root, cand);
                return Ok(cand.clone());
            }
            Err(e) => errors.push(e),
        }
    }
    Err(format!(
        "找不到可写的侧车目录，笔记库可能位于只读位置：{}",
        errors.join("；")
    ))
}

/// 重新探测库根可写性，并把结果写回 meta.json。
///
/// 给「我已经把程序加进杀软白名单了，重试一下」这个场景用：
/// [`create_vault`] 会把只读状态连同原因一起落进 meta.json，之前即便权限
/// 修好，也要重启应用才会重新探测；更糟的是用户看到「只能读」后往往直接
/// 换个库，历史与索引白白重建。这个函数让前端能就地刷新状态。
///
/// 返回刷新后的配置；库不存在或不可读时照常返回错误。
pub fn refresh_read_only(root: &str) -> Result<VaultConfig, String> {
    let root_path = PathBuf::from(root);
    if !root_path.is_dir() {
        return Err(format!("笔记库目录不存在：{}", root_path.display()));
    }
    // 先清缓存，否则「曾经成功」的记录会让探测直接短路通过
    forget_writable(&root_path);
    // 侧车选择也可能因为权限变化而不同（比如库内 .note-app 现在能建了），
    // 一并清掉覆盖表里登记的旧位置，交给 resolve_sidecar 重新选。
    clear_sidecar_root(&root_path);
    create_vault(root)
}

/// 初始化一个新笔记库（已存在则复用）。
/// 成功返回库配置，并把根目录与 `.note-app/` 都确保存在。
pub fn create_vault(root: &str) -> Result<VaultConfig, String> {
    let root_path = PathBuf::from(root);
    if !root_path.is_dir() {
        fs::create_dir_all(&root_path)
            .map_err(|e| format!("无法创建笔记库目录 {}: {e}", root_path.display()))?;
    }

    // 库目录本身必须可写：`.md` 就存在这里（R4）。先把「整个文件夹不可写」
    // 和「只是侧车建不出来」区分开——后者可以回退侧车，前者只能只读打开。
    // 注意这里不直接报错：能读能搜能导出，总比打不开强；但必须让用户
    // 明确知道「写了会失败」，否则改半天笔记才发现没保存是最坏体验。
    let mut read_only = false;
    let mut root_error: Option<String> = None;
    if let Err(e) = root_is_writable(&root_path) {
        read_only = true;
        root_error = Some(e);
    }

    let sidecar = resolve_sidecar(&root_path)?;

    let meta_path = sidecar.join(META_FILE);
    // 侧车不在库内（回退过）时把实际位置记进配置，方便用户在 UI 上看到
    let outside_sidecar = if sidecar == root_path.join(SIDECAR_DIR) {
        None
    } else {
        Some(sidecar.display().to_string())
    };
    let config = if meta_path.exists() {
        // 已初始化：读取既有配置
        let raw = fs::read_to_string(&meta_path)
            .map_err(|e| format!("读取 meta.json 失败: {e}"))?;
        let mut config = serde_json::from_str::<VaultConfig>(&raw)
            .map_err(|e| format!("解析 meta.json 失败: {e}"))?;
        config.sidecar = outside_sidecar;
        config.read_only = read_only;
        config.read_only_reason = root_error.clone();
        config
    } else {
        let config = VaultConfig {
            vault_id: uuid::Uuid::new_v4().to_string(),
            root: root_path.display().to_string(),
            created_at: now_unix(),
            device_id: uuid::Uuid::new_v4().to_string(),
            e2ee_enabled: false,
            e2ee_salt: None,
            sidecar: outside_sidecar,
            read_only,
            read_only_reason: root_error.clone(),
        };
        let raw = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
        fs::write(&meta_path, raw).map_err(|e| format!("写入 meta.json 失败: {e}"))?;
        config
    };

    if read_only {
        crate::boot_log(&format!(
            "[vault] 笔记库只能读：{}（{}）",
            root_path.display(),
            root_error.clone().unwrap_or_default()
        ));
    }
    if let Some(sc) = &config.sidecar {
        crate::boot_log(&format!("[vault] 侧车目录回退到库外：{sc}"));
    }

    Ok(config)
}

/// 把库配置写回 `.note-app/meta.json`。
pub fn save_config(root: &str, config: &VaultConfig) -> Result<(), String> {
    let sidecar = resolve_sidecar(Path::new(root))?;
    let raw = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    fs::write(sidecar.join(META_FILE), raw).map_err(|e| format!("写入 meta.json 失败: {e}"))
}

/// 读取库的 E2EE 盐（未开启 E2EE 或未生成时返回 `None`）。
pub fn e2ee_salt(root: &str) -> Result<Option<Vec<u8>>, String> {
    let config = create_vault(root)?;
    let Some(b64) = config.e2ee_salt else {
        return Ok(None);
    };
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .map_err(|e| format!("meta.json 中的 E2EE 盐损坏: {e}"))?;
    Ok(Some(bytes))
}

/// 切换 E2EE 开关。开启时若还没有盐，就生成一个并落盘（之后固定不变，
/// 否则已上传的密文将无法再解密）。
pub fn set_e2ee(root: &str, enabled: bool) -> Result<VaultConfig, String> {
    let mut config = create_vault(root)?;
    config.e2ee_enabled = enabled;
    if enabled && config.e2ee_salt.is_none() {
        use base64::Engine;
        let salt = crate::crypto::random_salt();
        config.e2ee_salt =
            Some(base64::engine::general_purpose::STANDARD.encode(salt));
    }
    save_config(root, &config)?;
    Ok(config)
}

/// 递归收集根目录下所有 `.md` 文件，返回相对路径列表。
pub(crate) fn collect_md_files(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy().to_string();
        // 跳过侧车目录与隐藏目录
        if name == SIDECAR_DIR || (name.starts_with('.') && name != ".md") {
            continue;
        }
        if path.is_dir() {
            collect_md_files(&path, base, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
            out.push(path);
        }
    }
}

/// 从正文提取标题：首行 `# xxx`，否则退化为文件名（去 .md）。
pub fn extract_title(content: &str, fallback: &str) -> String {
    content
        .lines()
        .find_map(|line| {
            let trimmed = line.trim_start();
            // 只有以 `#` 开头的行才视为标题行
            if !trimmed.starts_with('#') {
                return None;
            }
            let title = trimmed.trim_start_matches('#').trim_start();
            if !title.is_empty() {
                return Some(title.to_string());
            }
            None
        })
        .unwrap_or_else(|| fallback.to_string())
}

pub(crate) fn relative_display(path: &Path, base: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// 读取文件开头的一小段文本，用于提取标题。
///
/// M5：`list_notes` 原先对每篇都 `fs::read_to_string` 整篇正文，只为找首行标题；
/// 万级库上这是几百 MB 的无谓 IO。标题只会出现在靠前的位置，读前 8 KB 足够，
/// 且按字符边界截断，不会切坏 UTF-8。
const TITLE_HEAD_BYTES: usize = 8 * 1024;

fn read_head(path: &Path) -> String {
    use std::io::Read;
    let Ok(file) = fs::File::open(path) else {
        return String::new();
    };
    let mut buf = Vec::with_capacity(TITLE_HEAD_BYTES);
    if file.take(TITLE_HEAD_BYTES as u64).read_to_end(&mut buf).is_err() {
        return String::new();
    }
    match String::from_utf8(buf) {
        Ok(s) => s,
        // 截断点落在多字节字符中间：丢掉最后一个不完整字符再解码
        Err(e) => {
            let valid = e.utf8_error().valid_up_to();
            let bytes = e.into_bytes();
            String::from_utf8_lossy(&bytes[..valid]).to_string()
        }
    }
}

/// 列出库中全部笔记（含标题、修改时间与源文件指纹）。
///
/// 只读每个文件的前 `TITLE_HEAD_BYTES` 字节来取标题，不再整篇读入；
/// 同时返回 `src_fp`，让索引层可以只重建真正变化过的笔记（M5）。
pub fn list_notes(root: &str) -> Result<Vec<NoteMeta>, String> {
    walk_notes(root, true)
}

/// 只扫描文件与元数据、**不读任何正文**（标题留空）。
///
/// 同步前的索引维护用它：索引已经是新的时候，连取标题都没必要——
/// 那样万级库上的磁盘读量从「每篇一遍正文」降到「一次目录遍历 + 每篇一次 stat」。
pub fn scan_notes(root: &str) -> Result<Vec<NoteMeta>, String> {
    walk_notes(root, false)
}

fn walk_notes(root: &str, want_titles: bool) -> Result<Vec<NoteMeta>, String> {
    let root_path = PathBuf::from(root);
    if !root_path.is_dir() {
        return Err(format!("笔记库目录不存在: {}", root_path.display()));
    }

    let mut files = Vec::new();
    collect_md_files(&root_path, &root_path, &mut files);
    files.sort();

    // M5：索引里已经有标题时直接复用，连 8 KB 的文件头都不用读。
    // 只有「索引里没有这篇」或「指纹对不上」才回退到读文件头提标题。
    let cached: std::collections::HashMap<String, (Option<String>, String)> = if want_titles {
        match crate::store::open(root).and_then(|conn| crate::store::note_meta_index(&conn)) {
            Ok(rows) => rows
                .into_iter()
                .map(|(path, _id, fp, title)| (path, (fp, title)))
                .collect(),
            Err(_) => std::collections::HashMap::new(),
        }
    } else {
        std::collections::HashMap::new()
    };

    let mut notes = Vec::with_capacity(files.len());
    for path in files {
        let rel = relative_display(&path, &root_path);
        let (src_fp, modified_at) = stat_note(&path);
        let title = if want_titles {
            let hit = cached.get(&rel);
            match hit {
                // 指纹一致且索引里有标题 → 不必打开文件
                Some((cached_fp, cached_title))
                    if !cached_title.is_empty() && cached_fp.as_deref() == src_fp.as_deref() =>
                {
                    cached_title.clone()
                }
                _ => {
                    let fallback = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "未命名".to_string());
                    extract_title(&read_head(&path), &fallback)
                }
            }
        } else {
            String::new()
        };
        notes.push(NoteMeta {
            path: rel,
            title,
            modified_at,
            src_fp,
        });
    }
    Ok(notes)
}

/// 按相对路径取一篇笔记的源文件指纹（写盘之后调用，用于刷新索引里记录的指纹）。
pub fn note_fingerprint(root: &str, rel_path: &str) -> Option<String> {
    let root_path = PathBuf::from(root);
    let path = safe_join(&root_path, rel_path).ok()?;
    stat_note(&path).0
}

/// 校验相对路径，防止路径穿越（.. 或绝对路径）。
fn safe_join(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel_path = PathBuf::from(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    if rel_path.is_absolute() || rel_path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(format!("非法的笔记路径: {rel}"));
    }
    Ok(root.join(rel_path))
}

/// 源文件指纹与修改时间：`({size}-{mtime_nanos}, unix 秒)`。
///
/// M5 性能改造的核心：`list_notes` 本来就要 `stat` 每个文件取 mtime，
/// 顺手把 size 一起写进 `NoteMeta.src_fp`，索引层就能只重建变化过的笔记。
/// 取不到元数据时指纹为 `None`（调用方退化为无条件重建，不影响正确性）。
fn stat_note(path: &Path) -> (Option<String>, u64) {
    let Ok(meta) = fs::metadata(path) else {
        return (None, 0);
    };
    let size = meta.len();
    let mut secs = 0u64;
    let mut nanos = 0u128;
    if let Ok(t) = meta.modified() {
        if let Ok(d) = t.duration_since(UNIX_EPOCH) {
            secs = d.as_secs();
            nanos = d.as_nanos();
        }
    }
    (Some(format!("{size}-{nanos}")), secs)
}

/// 读取一篇笔记的正文。
pub fn read_note(root: &str, rel_path: &str) -> Result<String, String> {
    let root_path = PathBuf::from(root);
    let path = safe_join(&root_path, rel_path)?;
    fs::read_to_string(&path).map_err(|e| format!("读取笔记 {} 失败: {e}", path.display()))
}

/// 写入一篇笔记的正文（覆盖写回 `.md`，纯文本）。
pub fn write_note(root: &str, rel_path: &str, content: &str) -> Result<(), String> {
    let root_path = PathBuf::from(root);
    let path = safe_join(&root_path, rel_path)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    fs::write(&path, content).map_err(|e| {
        // 权限类错误补一句诊断：.os error 5) 在 Windows 上有两种完全不同的成因，
        // 一种是 ACL 没给权限（用户改文件夹属性就能修），另一种是**进程完整性级别太低**
        // （低完整性进程受 No-Write-Up 策略约束，ACL 给满也写不进去）。后者光看
        // 错误文本会被误判成「文件夹只读」，所以这里直接把排查方向写进消息。
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            let low_integrity = is_low_integrity_process();
            format!(
                "写入笔记 {} 失败: {e}\n\
                 若这个文件夹是只读的（或被杀毒软件「受控文件夹访问」拦截），\
                 笔记无法保存在这里，请换一个可写文件夹。{}",
                path.display(),
                if low_integrity {
                    "\n另外：本程序当前的完整性级别是「低」，\
                     这通常是因为程序所在目录（或 exe 本身）带着 Windows 的\
                     Low Mandatory Level 标签。低完整性进程无法写入普通目录，\
                     即使文件权限看起来完全正常。请把程序移到新建的普通目录再运行。"
                } else {
                    ""
                }
            )
        } else {
            format!("写入笔记 {} 失败: {e}", path.display())
        }
    })
}

/// 本进程当前是否以**低完整性级别**运行（Windows Mandatory Integrity Control）。
///
/// 只对 Windows 有意义；其他平台一律返回 false。
///
/// 为什么需要这个判断：Windows 有 No-Write-Up 策略，低完整性进程即使面对
/// 「Authenticated Users: 完全控制」的目录也会拿到 `ERROR_ACCESS_DENIED (5)`。
/// 这个错误和真正的权限不足长得一模一样，用户会以为是文件夹只读，排查半天。
/// 而造成进程低完整性的常见原因，是 exe 所在目录（或 exe 本身）带上了
/// `Low Mandatory Level` 继承标签 —— 某些沙箱/下载目录会给子项打低标签。
///
/// 这里查的是**自身令牌**而不是目标文件：读令牌只需要 `TOKEN_QUERY`，
/// 而读文件 SACL 需要 `ACCESS_SYSTEM_SECURITY`（仅管理员/备份操作员有），
/// 普通用户根本问不出来。
///
/// 用裸 FFI 而不是引 `windows-sys`：这个 crate 的构建环境走的是内网镜像，
/// 加一个依赖就要重新解析整个索引（镜像不可达时直接构建失败）。这组 API
/// 的签名几十年没变过，链接 `advapi32` 即可。
#[cfg(windows)]
pub fn is_low_integrity_process() -> bool {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process: *mut core::ffi::c_void,
            desired_access: u32,
            token: *mut *mut core::ffi::c_void,
        ) -> i32;
        fn GetTokenInformation(
            token: *mut core::ffi::c_void,
            info_class: u32,
            info: *mut core::ffi::c_void,
            len: u32,
            ret_len: *mut u32,
        ) -> i32;
        fn GetSidSubAuthorityCount(sid: *mut core::ffi::c_void) -> *mut u8;
        fn GetSidSubAuthority(sid: *mut core::ffi::c_void, index: u32) -> *mut u32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn CloseHandle(h: *mut core::ffi::c_void) -> i32;
        fn LocalAlloc(flags: u32, bytes: usize) -> *mut core::ffi::c_void;
        fn LocalFree(h: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    }

    const TOKEN_QUERY: u32 = 0x0008;
    /// `TokenIntegrityLevel`（Windows 7+；该枚举值的编号长期稳定）
    const TOKEN_INTEGRITY_LEVEL: u32 = 25;
    const LMEM_FIXED: u32 = 0x0000;
    /// SECURITY_MANDATORY_MEDIUM_RID：低于它就是 Low，会被 No-Write-Up 拦。
    const MEDIUM_RID: u32 = 0x2000;

    unsafe {
        let mut token: *mut core::ffi::c_void = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }

        // 先问长度再分配：TOKEN_MANDATORY_LABEL 的大小随 SID 长度变化。
        let mut needed: u32 = 0;
        GetTokenInformation(
            token,
            TOKEN_INTEGRITY_LEVEL,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
        if needed == 0 {
            CloseHandle(token);
            return false;
        }

        let buf = LocalAlloc(LMEM_FIXED, needed as usize);
        if buf.is_null() {
            CloseHandle(token);
            return false;
        }

        let mut low = false;
        if GetTokenInformation(token, TOKEN_INTEGRITY_LEVEL, buf, needed, &mut needed) != 0 {
            // TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: *mut SID, .. } }
            // 结构体第一个指针就是 SID。
            let sid = *(buf as *const *mut core::ffi::c_void);
            if !sid.is_null() {
                let count = *GetSidSubAuthorityCount(sid) as u32;
                if count > 0 {
                    // 完整性级别 = SID 最后一个 SubAuthority：
                    // 0x1000 Low / 0x2000 Medium / 0x3000 High / 0x4000 System
                    let rid = *GetSidSubAuthority(sid, count - 1);
                    low = rid < MEDIUM_RID;
                }
            }
        }

        LocalFree(buf);
        CloseHandle(token);
        low
    }
}

#[cfg(not(windows))]
pub fn is_low_integrity_process() -> bool {
    false
}


/// 清理文件名中的非法字符。
fn sanitize_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() {
        "未命名".to_string()
    } else {
        cleaned
    }
}

/// 软删除的物理落盘：把 `.md` 移入 `.note-app/trash/`（保留相对结构）。
/// 墓碑本身记录在 CRDT/同步层；这里只负责让文件从库目录消失但外部仍可找回。
pub fn trash_note(root: &str, rel_path: &str) -> Result<(), String> {
    let root_path = PathBuf::from(root);
    let src = safe_join(&root_path, rel_path)?;
    if !src.exists() {
        // 已不存在（可能对端合并后已删除），幂等返回
        return Ok(());
    }
    let trash = sidecar_dir(&root_path).join("trash");
    let dst = trash.join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建回收目录失败: {e}"))?;
    }
    fs::rename(&src, &dst).map_err(|e| format!("移动笔记到回收站失败: {e}"))
}

/// 新建一篇笔记（生成 `标题.md`，正文为 `# 标题\n\n`）。
pub fn create_note(root: &str, title: &str) -> Result<NoteMeta, String> {
    let root_path = PathBuf::from(root);
    let base_name = sanitize_name(title);
    let mut rel = format!("{base_name}.md");
    // 避免重名：追加序号
    let mut counter = 2;
    while root_path.join(&rel).exists() {
        rel = format!("{base_name} {counter}.md");
        counter += 1;
    }
    let content = format!("# {title}\n\n");
    write_note(root, &rel, &content)?;
    let src_fp = note_fingerprint(root, &rel);
    Ok(NoteMeta {
        title: title.to_string(),
        path: rel,
        modified_at: now_unix(),
        src_fp,
    })
}

/// 回收站条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrashEntry {
    /// 相对于回收站根的路径（也就是删除前相对库根的路径）
    pub path: String,
    /// 标题（正文首行 `# xxx`，无则文件名）
    pub title: String,
    /// 删除时间（unix 秒，取文件修改时间）
    pub deleted_at: u64,
}

/// 递归收集回收站里的 `.md`（含嵌套目录），返回相对回收站根的路径。
fn collect_trash_files(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_trash_files(&path, base, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
            out.push(path);
        }
    }
}

/// 列出回收站中的笔记（按删除时间倒序，最近删的在最前）。
pub fn list_trash(root: &str) -> Result<Vec<TrashEntry>, String> {
    let root_path = PathBuf::from(root);
    let trash = sidecar_dir(&root_path).join("trash");
    if !trash.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    collect_trash_files(&trash, &trash, &mut files);

    let mut out: Vec<TrashEntry> = files
        .into_iter()
        .map(|path| {
            let rel = relative_display(&path, &trash);
            let content = fs::read_to_string(&path).unwrap_or_default();
            let fallback = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "未命名".to_string());
            let title = extract_title(&content, &fallback);
            let deleted_at = fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            TrashEntry {
                path: rel,
                title,
                deleted_at,
            }
        })
        .collect();
    out.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at).then(a.path.cmp(&b.path)));
    Ok(out)
}

/// 从回收站还原一篇笔记到库里的原位置。
///
/// 若原位置已被占用（例如删除后又新建了同名笔记），则追加序号，
/// 不覆盖用户现有数据。返回还原后的笔记元信息（`path` 是最终落点）。
pub fn restore_from_trash(root: &str, trash_rel_path: &str) -> Result<NoteMeta, String> {
    let root_path = PathBuf::from(root);
    let trash = sidecar_dir(&root_path).join("trash");
    let src = safe_join(&trash, trash_rel_path)?;
    if !src.is_file() {
        return Err(format!("回收站中不存在该笔记: {trash_rel_path}"));
    }

    // 目标落点：原相对路径，冲突则 `名字 2.md`
    let mut rel = trash_rel_path.replace('\\', "/");
    let dest_path = safe_join(&root_path, &rel)?;
    if dest_path.exists() {
        let (stem, dir) = match rel.rsplit_once('/') {
            Some((d, f)) => (f.trim_end_matches(".md").to_string(), format!("{d}/")),
            None => (rel.trim_end_matches(".md").to_string(), String::new()),
        };
        let mut counter = 2;
        loop {
            let candidate = format!("{dir}{stem} {counter}.md");
            let candidate_path = safe_join(&root_path, &candidate)?;
            if !candidate_path.exists() {
                rel = candidate;
                break;
            }
            counter += 1;
        }
    }

    let dst = safe_join(&root_path, &rel)?;
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    fs::rename(&src, &dst).map_err(|e| format!("从回收站还原失败: {e}"))?;
    // 顺手清理回收站里空掉的目录（失败无所谓）
    if let Some(parent) = src.parent() {
        let _ = fs::remove_dir(parent);
    }

    let content = fs::read_to_string(&dst).unwrap_or_default();
    let fallback = dst
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "未命名".to_string());
    let title = extract_title(&content, &fallback);
    let modified_at = fs::metadata(&dst)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or_else(now_unix);

    let src_fp = stat_note(&dst).0;
    Ok(NoteMeta {
        path: rel,
        title,
        modified_at,
        src_fp,
    })
}

/// 完整导出结果统计
#[derive(Debug, Clone, Serialize)]
pub struct ExportReport {
    /// 导出目标目录
    pub dest: String,
    /// 导出的 `.md` 篇数
    pub notes: usize,
    /// 复制的附件个数
    pub attachments: usize,
    /// 导出的标签条目数
    pub tags: usize,
    /// 导出的双链条目数
    pub links: usize,
} 

/// 附件目录名（库根下）
pub const ATTACHMENTS_DIR: &str = "attachments";

/// 判断相对路径是否属于侧车（内部状态），导出时跳过。
fn is_sidecar_path(rel: &str) -> bool {
    rel.split('/').next().map(|s| s == SIDECAR_DIR).unwrap_or(false)
}

/// 递归复制目录（只复制文件，跳过侧车目录）。
/// 找出库里所有 `<笔记名>.assets/` 目录（当前附件规则）。
///
/// 只有与某篇笔记同名、且确实有文件的 `.assets` 才算：空目录不值得导出，
/// 用户手工建的同名文件夹也不该被当成附件区。
fn collect_asset_dirs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name == SIDECAR_DIR || name.starts_with('.') {
            continue;
        }
        if name.ends_with(crate::attachments::ASSETS_SUFFIX) {
            // 同级的 `<笔记名>.md` 存在才算「这篇笔记的图片夹」
            let stem = &name[..name.len() - crate::attachments::ASSETS_SUFFIX.len()];
            if dir.join(format!("{stem}.md")).is_file() {
                out.push(path);
            }
            continue;
        }
        collect_asset_dirs(&path, out);
    }
}

fn copy_tree(src: &Path, dst: &Path) -> Result<usize, String> {
    let mut count = 0;
    let Ok(entries) = fs::read_dir(src) else {
        return Ok(0);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let target = dst.join(&name);
        if path.is_dir() {
            fs::create_dir_all(&target).map_err(|e| format!("创建导出目录失败: {e}"))?;
            count += copy_tree(&path, &target)?;
        } else if fs::copy(&path, &target).is_ok() {
            count += 1;
        }
    }
    Ok(count)
}

/// 一键完整导出（R4）：把 `.md` 正文原样复制到目标目录，附件一并复制，
/// 另写 `note-app-export.json` 记录标签、双链与库信息。
///
/// 导出的 `.md` 不含任何私有格式——即使不导出元数据，单个文件也是完整可读的笔记。
pub fn export_vault(root: &str, dest: &str) -> Result<ExportReport, String> {
    let root_path = PathBuf::from(root);
    if !root_path.is_dir() {
        return Err(format!("笔记库目录不存在: {}", root_path.display()));
    }
    let dest_path = PathBuf::from(dest);
    if dest_path.starts_with(&root_path) {
        return Err("导出目录不能位于笔记库内部（否则会递归复制自己）".to_string());
    }
    fs::create_dir_all(&dest_path).map_err(|e| format!("创建导出目录失败: {e}"))?;

    // 1. 复制全部 .md（跳过侧车目录）
    let mut files = Vec::new();
    collect_md_files(&root_path, &root_path, &mut files);
    let mut notes = 0usize;
    for path in &files {
        let rel = relative_display(path, &root_path);
        if is_sidecar_path(&rel) {
            continue;
        }
        let target = dest_path.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建导出目录失败: {e}"))?;
        }
        if fs::copy(path, &target).is_ok() {
            notes += 1;
        }
    }

    // 2. 复制附件：每篇笔记同目录下的 `<笔记名>.assets/`（当前规则）与库根
    //    `attachments/`（历史规则）。导出后的目录结构与库里一致，正文里的
    //    `./xx.assets/yy.png` 相对链接在新位置照样能解析。
    let mut attachments = 0usize;
    let mut asset_dirs: Vec<PathBuf> = Vec::new();
    collect_asset_dirs(&root_path, &mut asset_dirs);
    for src in &asset_dirs {
        let rel = relative_display(src, &root_path);
        let dst = dest_path.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        fs::create_dir_all(&dst).map_err(|e| format!("创建附件目录失败: {e}"))?;
        attachments += copy_tree(src, &dst)?;
    }
    let legacy = root_path.join(ATTACHMENTS_DIR);
    if legacy.is_dir() {
        let dst = dest_path.join(ATTACHMENTS_DIR);
        fs::create_dir_all(&dst).map_err(|e| format!("创建附件目录失败: {e}"))?;
        attachments += copy_tree(&legacy, &dst)?;
    }

    // 3. 元数据快照：标签与双链（不是真相，只是便于迁移的索引）
    let mut tag_rows: Vec<serde_json::Value> = Vec::new();
    let mut link_rows: Vec<serde_json::Value> = Vec::new();
    if let Ok(conn) = crate::store::open(root) {
        if let Ok(cloud) = crate::store::tag_cloud(&conn) {
            for t in cloud {
                tag_rows.push(serde_json::json!({ "tag": t.tag, "count": t.count }));
            }
        }
        if let Ok(pairs) = crate::store::all_links(&conn) {
            for (source_id, target_raw, target_slug) in pairs {
                link_rows.push(serde_json::json!({
                    "from": crate::store::note_path(&conn, &source_id).ok().flatten(),
                    "target": target_raw,
                    "slug": target_slug,
                }));
            }
        }
    }

    let config = create_vault(root)?;
    let meta = serde_json::json!({
        "format": "note-app-export/1",
        "exported_at": now_unix(),
        "vault_id": config.vault_id,
        "note_count": notes,
        "attachment_count": attachments,
        "tags": tag_rows,
        "links": link_rows,
        "note": "正文已按原样导出为纯 Markdown；本文件只是可选的索引，删除不影响阅读。",
    });
    fs::write(
        dest_path.join("note-app-export.json"),
        serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("写入导出元数据失败: {e}"))?;

    Ok(ExportReport {
        dest: dest_path.display().to_string(),
        notes,
        attachments,
        tags: tag_rows.len(),
        links: link_rows.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个测试用独立临时目录，测试结束自动清理。
    struct TempVault {
        root: PathBuf,
    }

    impl TempVault {
        fn new(tag: &str) -> Self {
            // 走 test_support：%TEMP% 不可写时自动退到 target/test-tmp
            let root = crate::test_support::temp_root(&format!("vault-{tag}"));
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

    #[test]
    fn create_vault_initializes_sidecar_and_meta() {
        let t = TempVault::new("create");
        let cfg = create_vault(&t.root_str()).unwrap();
        assert!(cfg.vault_id.len() > 0);
        assert!(cfg.device_id.len() > 0);
        assert!(!cfg.e2ee_enabled);
        assert_eq!(cfg.root, t.root_str());

        assert!(t.root.join(SIDECAR_DIR).is_dir());
        assert!(t.root.join(SIDECAR_DIR).join(META_FILE).is_file());

        // 再次打开应复用同一 vault_id（幂等）
        let cfg2 = create_vault(&t.root_str()).unwrap();
        assert_eq!(cfg.vault_id, cfg2.vault_id);
        assert_eq!(cfg.created_at, cfg2.created_at);
    }

    #[test]
    fn sidecar_stays_inside_writable_root() {
        let t = TempVault::new("sidecar-inside");
        let resolved = resolve_sidecar(&t.root).unwrap();
        assert_eq!(resolved, t.root.join(SIDECAR_DIR));
        assert_eq!(sidecar_dir(&t.root), resolved);

        // 侧车就在库内时，配置里不该记录回退位置
        let cfg = create_vault(&t.root_str()).unwrap();
        assert!(cfg.sidecar.is_none());
        // 正常可写目录不该被误判成只读
        assert!(!cfg.read_only);
    }

    #[test]
    fn sidecar_falls_back_when_sidecar_name_is_taken_by_a_file() {
        let t = TempVault::new("sidecar-fallback");
        // 用同名文件占住 `<root>/.note-app`，create_dir_all 必然失败——
        // 等价于「库目录里就是建不出侧车」的现场。
        fs::write(t.root.join(SIDECAR_DIR), b"not a directory").unwrap();

        let resolved = resolve_sidecar(&t.root).unwrap();
        assert_ne!(resolved, t.root.join(SIDECAR_DIR));
        assert!(probe_writable(&resolved).is_ok());
        // 回退决策要能被后续所有 sidecar_dir() 调用看到
        assert_eq!(sidecar_dir(&t.root), resolved);

        // 笔记库仍然可用：meta.json 落在回退目录里，.md 仍在用户选的目录
        let cfg = create_vault(&t.root_str()).unwrap();
        assert_eq!(cfg.sidecar.as_deref(), Some(resolved.display().to_string().as_str()));
        assert!(resolved.join(META_FILE).is_file());

        fs::write(t.root.join("a.md"), "# 甲\n正文\n").unwrap();
        assert_eq!(list_notes(&t.root_str()).unwrap().len(), 1);
        let _ = fs::remove_dir_all(&resolved);
    }

    #[test]
    fn probe_writable_rejects_missing_parent_that_cannot_be_created() {
        let t = TempVault::new("probe-reject");
        // 父路径是文件 ⇒ 子目录无法创建
        let blocker = t.root.join("blocker");
        fs::write(&blocker, b"x").unwrap();
        let err = probe_writable(&blocker.join("child")).unwrap_err();
        assert!(err.contains("无法创建") || err.contains("不可写"), "err = {err}");
    }

    #[test]
    fn read_only_root_still_opens_vault() {
        let t = TempVault::new("read-only");
        // 用同名**目录**占住探测文件的位置：Windows 上往目录路径写文件会报
        // 「拒绝访问」，正好模拟「库根能建目录但写不进文件」。这样不必依赖
        // ACL 操作（CI 与沙箱里都不可靠）就能覆盖只读分支。
        let blocker = t
            .root
            .join(format!("note-app-probe-{}.tmp", std::process::id()));
        fs::create_dir_all(&blocker).unwrap();

        let cfg = create_vault(&t.root_str()).unwrap();
        // 关键：只读不能变成「打不开」——搜索、导出、复制仍然有价值
        assert!(cfg.read_only);
        assert!(cfg.read_only_reason.is_some());
        // 侧车仍在库内（库根本身可写，只是探针文件被占住）
        assert!(cfg.sidecar.is_none());
        assert!(t.root.join(SIDECAR_DIR).join(META_FILE).is_file());
    }

    #[test]
    fn probe_writable_accepts_normal_directory() {        let t = TempVault::new("probe-ok");
        let dir = t.root.join("ok");
        probe_writable(&dir).unwrap();
        assert!(dir.is_dir());
        // 探测文件要清理干净，不能留在用户目录里
        assert!(!fs::read_dir(&dir)
            .unwrap()
            .any(|e| e.unwrap().file_name().to_string_lossy().contains("note-app-probe")));
    }

    #[test]
    fn sidecar_override_does_not_leak_across_vaults() {
        let a = TempVault::new("override-a");
        let b = TempVault::new("override-b");
        let outside = a.root.join("elsewhere");
        set_sidecar_root(&a.root, &outside);

        assert_eq!(sidecar_dir(&a.root), outside);
        // 另一个库仍走默认位置
        assert_eq!(sidecar_dir(&b.root), b.root.join(SIDECAR_DIR));
    }

    #[test]
    fn fallback_sidecar_hosts_index_and_crdt_and_leaves_md_in_place() {
        let t = TempVault::new("sidecar-e2e");
        // 用同名文件占住 `.note-app`，模拟「库目录里建不出侧车」
        fs::write(t.root.join(SIDECAR_DIR), b"blocker").unwrap();
        let resolved = resolve_sidecar(&t.root).unwrap();

        fs::write(t.root.join("a.md"), "# 甲\n正文里有 关键词\n").unwrap();
        // 索引库与 CRDT 快照都必须落在回退目录，而不是库内
        let mut conn = crate::store::open(&t.root_str()).unwrap();
        let id = crate::store::bind_note(&mut conn, "a.md", "甲", "# 甲\n正文里有 关键词\n").unwrap();
        assert!(resolved.join("index.sqlite").is_file());

        crate::sync::init_note(&t.root_str(), &id, "# 甲\n正文里有 关键词\n").unwrap();
        assert!(resolved.join("sync").join(format!("{id}.crdt")).is_file());

        // .md 本体留在用户选的目录（R4）
        assert!(t.root.join("a.md").is_file());
        assert!(!t.root.join("a.md").is_dir());
        let _ = fs::remove_dir_all(&resolved);
    }

    #[test]
    fn resolve_sidecar_keeps_vault_id_when_sidecar_moves() {
        let t = TempVault::new("sidecar-heal");
        // 第一次：侧车名字被文件占住 ⇒ 回退到库外
        fs::write(t.root.join(SIDECAR_DIR), b"blocker").unwrap();
        let fallback = resolve_sidecar(&t.root).unwrap();
        assert_ne!(fallback, t.root.join(SIDECAR_DIR));
        let cfg = create_vault(&t.root_str()).unwrap();
        let vault_id = cfg.vault_id.clone();
        assert_eq!(cfg.sidecar.as_deref(), Some(fallback.display().to_string().as_str()));

        // 第二次（模拟下一次启动）：覆盖表是内存态，进程重启后为空，
        // 只能靠候选里已有的 meta.json 认出来——vault_id 必须保持不变，
        // 否则版本历史与索引会跟着换一套。
        overrides().lock().unwrap().remove(&root_key(&t.root));
        let again = resolve_sidecar(&t.root).unwrap();
        assert_eq!(again, fallback);
        let cfg2 = create_vault(&t.root_str()).unwrap();
        assert_eq!(cfg2.vault_id, vault_id);
        let _ = fs::remove_dir_all(&fallback);
    }

    #[test]
    fn list_notes_collects_md_recursively_and_skips_sidecar() {
        let t = TempVault::new("list");
        create_vault(&t.root_str()).unwrap();

        fs::write(t.root.join("a.md"), "# 标题A\n正文\n").unwrap();
        fs::create_dir_all(t.root.join("sub")).unwrap();
        fs::write(t.root.join("sub").join("b.md"), "无标题正文\n").unwrap();
        // 侧车目录里塞一个 .md，不应被列出
        fs::write(
            t.root.join(SIDECAR_DIR).join("hidden.md"),
            "# 应被忽略\n",
        )
        .unwrap();
        // 非 .md 文件应被忽略
        fs::write(t.root.join("note.txt"), "不是 md\n").unwrap();

        let notes = list_notes(&t.root_str()).unwrap();
        let paths: Vec<&str> = notes.iter().map(|n| n.path.as_str()).collect();
        assert!(paths.contains(&"a.md"));
        assert!(paths.contains(&"sub/b.md"));
        assert!(!paths.contains(&format!("{SIDECAR_DIR}/hidden.md").as_str()));
        assert!(!paths.iter().any(|p| p.ends_with(".txt")));

        // 标题提取：a.md 用首行 # 标题A；b.md 无标题退化文件名 b
        let a = notes.iter().find(|n| n.path == "a.md").unwrap();
        let b = notes.iter().find(|n| n.path == "sub/b.md").unwrap();
        assert_eq!(a.title, "标题A");
        assert_eq!(b.title, "b");
    }

    #[test]
    fn read_and_write_note_roundtrip() {
        let t = TempVault::new("rw");
        create_vault(&t.root_str()).unwrap();

        write_note(&t.root_str(), "x.md", "# 你好\n世界\n").unwrap();
        let content = read_note(&t.root_str(), "x.md").unwrap();
        assert_eq!(content, "# 你好\n世界\n");
        assert!(t.root.join("x.md").is_file());
    }

    #[test]
    fn safe_join_blocks_path_traversal() {
        let t = TempVault::new("traversal");
        create_vault(&t.root_str()).unwrap();
        let root = t.root.clone();

        // 绝对路径拒绝
        assert!(safe_join(&root, "C:/etc/passwd").is_err());
        // 父目录穿越拒绝
        assert!(safe_join(&root, "../escape.md").is_err());
        assert!(safe_join(&root, "a/../../escape.md").is_err());
        // 正常相对路径放行
        assert!(safe_join(&root, "a/b.md").is_ok());

        // 通过 read_note/write_note 走穿越应返回 Err，而非写盘成功
        assert!(write_note(&t.root_str(), "../escape.md", "x").is_err());
        assert!(read_note(&t.root_str(), "../escape.md").is_err());
    }

    #[test]
    fn create_note_sanitizes_and_dedupes() {
        let t = TempVault::new("create_note");
        create_vault(&t.root_str()).unwrap();

        let n1 = create_note(&t.root_str(), "我的:笔记?").unwrap();
        assert_eq!(n1.path, "我的_笔记_.md");
        assert_eq!(read_note(&t.root_str(), &n1.path).unwrap(), "# 我的:笔记?\n\n");

        // 同名再次创建应追加序号
        let n2 = create_note(&t.root_str(), "我的:笔记?").unwrap();
        assert_eq!(n2.path, "我的_笔记_ 2.md");

        // 空标题退化为「未命名」
        let n3 = create_note(&t.root_str(), "   ").unwrap();
        assert_eq!(n3.path, "未命名.md");
    }

    #[test]
    fn extract_title_handles_variants() {
        assert_eq!(extract_title("# 一级\n", "fallback"), "一级");
        assert_eq!(extract_title("## 二级\n", "fallback"), "二级");
        assert_eq!(extract_title("   # 带缩进\n", "fallback"), "带缩进");
        assert_eq!(extract_title("没有标题\n", "fallback"), "fallback");
        assert_eq!(extract_title("#\n正文\n", "fallback"), "fallback"); // 空标题退化
        assert_eq!(extract_title("", "fallback"), "fallback");
    }

    #[test]
    fn set_e2ee_generates_salt_once_and_persists() {
        let t = TempVault::new("e2ee");
        create_vault(&t.root_str()).unwrap();
        assert!(e2ee_salt(&t.root_str()).unwrap().is_none());

        let cfg = set_e2ee(&t.root_str(), true).unwrap();
        assert!(cfg.e2ee_enabled);
        let salt = e2ee_salt(&t.root_str()).unwrap().unwrap();
        assert_eq!(salt.len(), crate::crypto::SALT_LEN);

        // 再次开启不应更换盐（否则已上传密文无法解密）
        let cfg2 = set_e2ee(&t.root_str(), true).unwrap();
        assert_eq!(cfg2.e2ee_salt, cfg.e2ee_salt);
        assert_eq!(e2ee_salt(&t.root_str()).unwrap().unwrap(), salt);

        // 关闭开关但保留盐（可再次开启）
        let cfg3 = set_e2ee(&t.root_str(), false).unwrap();
        assert!(!cfg3.e2ee_enabled);
        assert_eq!(cfg3.e2ee_salt, cfg.e2ee_salt);

        // 重新打开后仍是同一个盐
        let cfg4 = set_e2ee(&t.root_str(), true).unwrap();
        assert_eq!(cfg4.e2ee_salt, cfg.e2ee_salt);
    }

    #[test]
    fn trash_list_and_restore_roundtrip() {
        let t = TempVault::new("trash");
        create_vault(&t.root_str()).unwrap();
        let note = create_note(&t.root_str(), "待删笔记").unwrap();
        write_note(&t.root_str(), &note.path, "# 待删笔记\n\n正文内容\n").unwrap();

        assert!(list_trash(&t.root_str()).unwrap().is_empty());

        trash_note(&t.root_str(), &note.path).unwrap();
        // 库里已经没有这个 .md
        assert!(!t.root.join(&note.path).exists());

        let trash = list_trash(&t.root_str()).unwrap();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].path, "待删笔记.md");
        assert_eq!(trash[0].title, "待删笔记");

        // 还原回原位，正文完整
        let restored = restore_from_trash(&t.root_str(), &trash[0].path).unwrap();
        assert_eq!(restored.path, "待删笔记.md");
        assert_eq!(
            read_note(&t.root_str(), &restored.path).unwrap(),
            "# 待删笔记\n\n正文内容\n"
        );
        assert!(list_trash(&t.root_str()).unwrap().is_empty());
    }

    #[test]
    fn restore_from_trash_does_not_overwrite_existing_note() {
        let t = TempVault::new("trash-conflict");
        create_vault(&t.root_str()).unwrap();
        let note = create_note(&t.root_str(), "冲突").unwrap();
        write_note(&t.root_str(), &note.path, "# 旧内容\n").unwrap();
        trash_note(&t.root_str(), &note.path).unwrap();

        // 删除后又新建了同名笔记
        let fresh = create_note(&t.root_str(), "冲突").unwrap();
        assert_eq!(fresh.path, "冲突.md");
        write_note(&t.root_str(), &fresh.path, "# 新内容\n").unwrap();

        // 还原不得覆盖新笔记，改为追加序号
        let restored = restore_from_trash(&t.root_str(), "冲突.md").unwrap();
        assert_eq!(restored.path, "冲突 2.md");
        assert_eq!(read_note(&t.root_str(), "冲突.md").unwrap(), "# 新内容\n");
        assert_eq!(read_note(&t.root_str(), "冲突 2.md").unwrap(), "# 旧内容\n");
    }

    #[test]
    fn export_vault_copies_md_attachments_and_is_reversible() {
        let t = TempVault::new("export");
        create_vault(&t.root_str()).unwrap();
        let note = create_note(&t.root_str(), "导出测试").unwrap();
        write_note(
            &t.root_str(),
            &note.path,
            "# 导出测试\n\n#项目 见 [[另一篇]]\n",
        )
        .unwrap();
        // 附件
        let attach = t.root.join(ATTACHMENTS_DIR);
        fs::create_dir_all(&attach).unwrap();
        fs::write(attach.join("图.png"), b"fake-png-bytes").unwrap();

        // 建立索引（导出会从索引里取标签与双链）
        let mut conn = crate::store::open(&t.root_str()).unwrap();
        crate::store::bind_note(
            &mut conn,
            &note.path,
            "导出测试",
            "# 导出测试\n\n#项目 见 [[另一篇]]\n",
        )
        .unwrap();
        drop(conn);

        let dest = t.root.parent().unwrap().join("export-dest");
        let _ = fs::remove_dir_all(&dest);
        let report = export_vault(&t.root_str(), &dest.display().to_string()).unwrap();
        assert_eq!(report.notes, 1);
        assert_eq!(report.attachments, 1);

        // 正文按原样导出成纯 .md
        let exported = dest.join("导出测试.md");
        assert!(exported.is_file());
        assert_eq!(
            fs::read_to_string(&exported).unwrap(),
            "# 导出测试\n\n#项目 见 [[另一篇]]\n"
        );
        // 附件被复制
        assert!(dest.join(ATTACHMENTS_DIR).join("图.png").is_file());
        // 元数据文件存在且不含 .note-app 内部状态
        let meta = fs::read_to_string(dest.join("note-app-export.json")).unwrap();
        assert!(meta.contains("note-app-export/1"));
        assert!(!dest.join(SIDECAR_DIR).exists());
        // 标签被记录
        assert!(meta.contains("项目"));

        let _ = fs::remove_dir_all(&dest);
    }

    #[test]
    fn export_vault_rejects_dest_inside_vault() {
        let t = TempVault::new("export-inside");
        create_vault(&t.root_str()).unwrap();
        let inner = t.root.join("backup");
        let err = export_vault(&t.root_str(), &inner.display().to_string()).unwrap_err();
        assert!(err.contains("不能位于笔记库内部"), "实际: {err}");
    }

    #[test]
    fn scan_notes_skips_body_read_and_leaves_title_empty() {
        let t = TempVault::new("scan");
        create_vault(&t.root_str()).unwrap();
        write_note(&t.root_str(), "甲.md", "# 甲的标题\n\n正文很长……").unwrap();
        write_note(&t.root_str(), "子目录/乙.md", "# 乙的标题\n\n更多正文").unwrap();

        let scanned = scan_notes(&t.root_str()).unwrap();
        assert_eq!(scanned.len(), 2);
        // scan_notes 的契约：不读正文，因此标题一律为空
        assert!(scanned.iter().all(|n| n.title.is_empty()));
        // 但指纹与修改时间必须有值，否则索引层无法判断
        assert!(scanned.iter().all(|n| n.src_fp.is_some()));
        assert!(scanned.iter().all(|n| n.modified_at > 0));
    }

    #[test]
    fn list_notes_returns_titles_and_fingerprints() {
        let t = TempVault::new("list-title");
        create_vault(&t.root_str()).unwrap();
        write_note(&t.root_str(), "甲.md", "# 甲\n\n正文").unwrap();

        let notes = list_notes(&t.root_str()).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].title, "甲");
        assert!(notes[0].src_fp.is_some());
    }

    #[test]
    fn list_notes_reuses_indexed_title_without_reading_file() {
        let t = TempVault::new("list-cached-title");
        create_vault(&t.root_str()).unwrap();
        write_note(&t.root_str(), "甲.md", "# 甲\n\n正文").unwrap();

        // 建索引，让 notes 表里留下与磁盘一致的指纹与标题
        let fp = note_fingerprint(&t.root_str(), "甲.md").unwrap();
        let mut conn = crate::store::open(&t.root_str()).unwrap();
        crate::store::bind_note_cached(&mut conn, "甲.md", "甲", "# 甲\n\n正文", Some(&fp)).unwrap();
        drop(conn);

        // 把磁盘上的标题改掉但**不动文件**是不可能的（改了就变指纹），
        // 所以这里验证的是另一件事：指纹一致时标题来自索引缓存而非重新解析。
        let notes = list_notes(&t.root_str()).unwrap();
        assert_eq!(notes[0].title, "甲");
        assert_eq!(notes[0].src_fp.as_deref(), Some(fp.as_str()));
    }

    #[test]
    fn note_fingerprint_changes_when_content_changes() {
        let t = TempVault::new("fp-change");
        create_vault(&t.root_str()).unwrap();
        write_note(&t.root_str(), "甲.md", "# 甲\n\n第一版").unwrap();
        let fp1 = note_fingerprint(&t.root_str(), "甲.md").unwrap();

        write_note(&t.root_str(), "甲.md", "# 甲\n\n第二版内容更长一些").unwrap();
        let fp2 = note_fingerprint(&t.root_str(), "甲.md").unwrap();
        assert_ne!(fp1, fp2, "内容变化必须导致指纹变化");
    }

    #[test]
    fn note_fingerprint_missing_file_is_none() {
        let t = TempVault::new("fp-missing");
        create_vault(&t.root_str()).unwrap();
        assert!(note_fingerprint(&t.root_str(), "不存在.md").is_none());
    }

    #[test]
    fn read_head_truncates_multibyte_safely() {
        let t = TempVault::new("head");
        create_vault(&t.root_str()).unwrap();
        // 造一个超过 8 KB 的中文文件：截断点必然落在某个三字节字符中间
        let body = format!("# 长标题\n\n{}", "中文内容".repeat(3000));
        write_note(&t.root_str(), "长.md", &body).unwrap();

        let head = read_head(&t.root.join("长.md"));
        // 不 panic、不产生替换字符成片，且能正常提取标题
        assert_eq!(extract_title(&head, "回退"), "长标题");
    }
}
