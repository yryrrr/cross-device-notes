//! 本机设置：记住上次打开的库、主题、局域网同步配置。
//!
//! 为什么不用前端的 `localStorage`：它绑在 WebView2 的 user data 目录上。
//! 换一个 exe 位置、清一次 WebView2 缓存、或者重新打包时清掉 `webview2-data/`，
//! 主题和库的记忆就一起没了（这正是"每次打开都要重新选"的根源之一）。
//! 放到 exe 旁边的 JSON 里，配置跟着这台机器走，重装 exe 也不丢。
//!
//! 位置探测顺序与 `pick_webview_data_dir()` 一致：exe 同目录 → `%LOCALAPPDATA%`
//! → 临时目录。便携版就落在自己的文件夹旁边；装到 Program Files 时自动退到
//! 用户目录（那里可写）。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const SETTINGS_FILE: &str = "note-app-settings.json";
const RECENT_MAX: usize = 12;

/// 落盘的设置。所有字段都有 `#[serde(default)]`：
/// 旧版本写的文件缺字段、或者手改坏了，都退化成默认值而不是报错。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 上次打开的库根目录；启动时若目录仍在就直接打开
    pub last_vault: Option<String>,
    /// 主题 id（见前端 themes.ts）
    pub theme: String,
    /// 最近打开的笔记（相对库根路径，新的在前）
    pub recent: Vec<String>,
    /// 局域网同步：是否在启动时自动开启
    pub lan_enabled: bool,
    /// 局域网同步端口（0 表示自动挑一个）
    pub lan_port: u16,
    /// 配对令牌；空则由后端生成后写回
    pub lan_token: String,
    /// 正文字号缩放（1.0 = 默认），给「看起来舒服」留一个旋钮
    pub font_scale: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            last_vault: None,
            theme: "github".to_string(),
            recent: Vec::new(),
            lan_enabled: false,
            lan_port: 8765,
            lan_token: String::new(),
            font_scale: 1.0,
        }
    }
}

/// 进程内的缓存：读一次就够，之后都走这个，避免每次取设置都碰磁盘。
fn cache() -> &'static Mutex<Option<Settings>> {
    static CACHE: OnceLock<Mutex<Option<Settings>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// 显式指定的设置目录。移动端在 `setup_app` 里注入 `app_data_dir`。
///
/// 为什么移动端必须显式注入：桌面那三个候选目录（exe 同目录 / `%LOCALAPPDATA%`
/// / 临时目录）在 Android 上全都不可写 —— APK 的安装目录是只读的，
/// 而 `LOCALAPPDATA` 这个环境变量根本不存在，`temp_dir()` 落在 `/data/local/tmp`
/// 也不是本应用的私有目录。探测全失败时会退化成相对路径 `note-app-settings.json`，
/// 相对路径的 cwd 是 `/`，写不进去 —— 结果就是**每次启动都忘掉主题和上次的库**。
/// 这和桌面端 §25.1 修掉的是同一个 bug，只是换了平台换了一种表现。
static BASE_DIR: OnceLock<PathBuf> = OnceLock::new();

fn base_dir_override() -> Option<&'static Path> {
    BASE_DIR.get().map(|p| p.as_path())
}

/// 指定设置文件所在目录（进程内只能设一次，重复调用忽略）。
/// 顺带清掉已缓存的设置：基目录变了，旧缓存就是别的目录的值了。
pub fn set_base_dir(dir: impl Into<PathBuf>) {
    let dir = dir.into();
    if BASE_DIR.set(dir).is_err() {
        return;
    }
    if let Ok(mut guard) = cache().lock() {
        *guard = None;
    }
}

/// 配置文件路径。每次调用都重新探测，因为 exe 位置在理论上可能变（便携版被移动）。
pub fn settings_path() -> PathBuf {
    resolve_settings_path(base_dir_override())
}

/// 纯路径推导：`base` 给了就直接用它，否则按候选顺序探测。
/// 抽成纯函数是为了能单测「注入生效」而不碰进程级的 `OnceLock`
/// （那个只能设一次，测试里设了会污染其他用例）。
fn resolve_settings_path(base: Option<&Path>) -> PathBuf {
    if let Some(dir) = base {
        let _ = std::fs::create_dir_all(dir);
        return dir.join(SETTINGS_FILE);
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    {
        candidates.push(dir);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("com.www.app"));
    }
    candidates.push(std::env::temp_dir().join("com.www.app"));

    for dir in candidates {
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        // 建目录成功不代表能写文件，真写一次探针再删
        let probe = dir.join(".settings-write-probe");
        if std::fs::write(&probe, b"probe").is_ok() {
            let _ = std::fs::remove_file(&probe);
            return dir.join(SETTINGS_FILE);
        }
    }
    PathBuf::from(SETTINGS_FILE)
}

fn read_from_disk(path: &Path) -> Settings {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Settings::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// 取当前设置（首次调用读盘，之后走缓存）。
pub fn load() -> Settings {
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = guard.as_ref() {
        return s.clone();
    }
    let settings = read_from_disk(&settings_path());
    *guard = Some(settings.clone());
    settings
}

/// 改一处设置并落盘。写盘失败不报错——本次运行里内存中的值已生效，
/// 用户不该因为「配置文件写不进去」就用不了程序。
pub fn update<F: FnOnce(&mut Settings)>(f: F) -> Settings {
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    let mut settings = match guard.as_ref() {
        Some(s) => s.clone(),
        None => read_from_disk(&settings_path()),
    };
    f(&mut settings);
    let _ = write_to_disk(&settings_path(), &settings);
    *guard = Some(settings.clone());
    settings
}

/// 只想读不想改的场景（前端拉设置）走这里，语义比 `load()` 更明确。
pub fn snapshot() -> Settings {
    load()
}

fn write_to_disk(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let text = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("序列化设置失败: {e}"))?;
    // 先写临时文件再改名：中途崩溃不会留下半截 JSON 把设置读废。
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text.as_bytes()).map_err(|e| format!("写设置失败: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("替换设置文件失败: {e}"))
}

/// 记一条「最近打开」。同一条会被移到最前，避免重复。
pub fn remember_recent(path: &str) -> Settings {
    update(|s| {
        s.recent.retain(|p| p != path);
        s.recent.insert(0, path.to_string());
        s.recent.truncate(RECENT_MAX);
    })
}

/// 取或生成局域网配对令牌：6 位大写字母 + 数字，去掉容易看错的 0/O/1/I。
pub fn ensure_lan_token() -> String {
    let existing = load().lan_token;
    if existing.len() == 6 && existing.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return existing;
    }
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut token = String::with_capacity(6);
    // 用系统时间做种子再混一个地址熵：这里不需要密码学强度，
    // 令牌只防同网段误连，真正的数据安全靠局域网本身边界。
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        ^ (&"token" as *const &str as usize as u64);
    for _ in 0..6 {
        // xorshift64*
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        let idx = (seed.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % ALPHABET.len();
        token.push(ALPHABET[idx] as char);
    }
    update(|s| s.lan_token = token.clone());
    token
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_settings_path(tag: &str) -> PathBuf {
        crate::test_support::temp_root(&format!("settings-{tag}")).join(SETTINGS_FILE)
    }

    #[test]
    fn defaults_when_file_missing() {
        let s = read_from_disk(&tmp_settings_path("missing"));
        assert_eq!(s.theme, "github");
        assert!(s.last_vault.is_none());
        assert!(s.recent.is_empty());
        assert_eq!(s.lan_port, 8765);
    }

    #[test]
    fn roundtrip_preserves_fields() {
        let path = tmp_settings_path("roundtrip");
        let mut s = Settings::default();
        s.last_vault = Some("D:/notes".into());
        s.theme = "nocturne".into();
        s.recent = vec!["a.md".into(), "b.md".into()];
        s.lan_port = 8801;
        write_to_disk(&path, &s).unwrap();

        let back = read_from_disk(&path);
        assert_eq!(back.last_vault.as_deref(), Some("D:/notes"));
        assert_eq!(back.theme, "nocturne");
        assert_eq!(back.recent, vec!["a.md".to_string(), "b.md".to_string()]);
        assert_eq!(back.lan_port, 8801);
    }

    #[test]
    fn corrupted_file_falls_back_to_defaults() {
        let path = tmp_settings_path("corrupt");
        std::fs::write(&path, b"{ this is not json").unwrap();
        let s = read_from_disk(&path);
        assert_eq!(s.theme, "github");
    }

    #[test]
    fn partial_file_uses_defaults_for_missing_fields() {
        let path = tmp_settings_path("partial");
        std::fs::write(&path, br#"{"theme":"night"}"#).unwrap();
        let s = read_from_disk(&path);
        assert_eq!(s.theme, "night");
        // 未出现的字段走默认值，而不是让整个文件解析失败
        assert_eq!(s.lan_port, 8765);
        assert_eq!(s.font_scale, 1.0);
    }

    #[test]
    fn remember_recent_moves_to_front_and_dedupes() {
        // 直接测纯逻辑：不进全局缓存，避免与其他测试抢同一份设置
        let mut recent: Vec<String> = Vec::new();
        let push = |path: &str, recent: &mut Vec<String>| {
            recent.retain(|p| p != path);
            recent.insert(0, path.to_string());
            recent.truncate(RECENT_MAX);
        };
        push("a.md", &mut recent);
        push("b.md", &mut recent);
        push("a.md", &mut recent);
        assert_eq!(recent, vec!["a.md".to_string(), "b.md".to_string()]);
    }

    #[test]
    fn token_is_six_ascii_and_stable_when_valid() {
        let token = ensure_lan_token();
        assert_eq!(token.len(), 6);
        assert!(token.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
        // 第二次必须拿到同一个（存在设置里）
        assert_eq!(ensure_lan_token(), token);
    }

    #[test]
    fn injected_base_dir_wins_over_probing() {
        // 移动端就是这么用的：注入 app 私有目录，绕开桌面那三个不可写的候选。
        let dir = crate::test_support::temp_root("settings-basedir");
        let path = resolve_settings_path(Some(&dir));
        assert_eq!(path, dir.join(SETTINGS_FILE));

        // 目录不存在时顺手建出来，调用方拿来就能写
        let deep = dir.join("nested/child");
        let path = resolve_settings_path(Some(&deep));
        assert!(deep.is_dir(), "注入的目录应被创建");
        assert_eq!(path, deep.join(SETTINGS_FILE));

        // 往注入路径写一次再读回，确认真的落在那里
        let mut s = Settings::default();
        s.theme = "whitety".into();
        write_to_disk(&path, &s).unwrap();
        assert_eq!(read_from_disk(&path).theme, "whitety");
    }
}
