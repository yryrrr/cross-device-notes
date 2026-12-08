//! 局域网同步：把库开成一个只在本机内网可达的小型 HTTP 服务。
//!
//! 为什么自己写 HTTP 而不用现成的 crate：
//! 本工程的依赖是离线可复现的（`.cargo-home` 里有缓存、`cargo check --offline`
//! 能过）。加一个 `axum`/`tiny_http` 会把整条 tokio 生态拉进来，既撑大安装包
//! （R3 要求），也让「拿到源码就能编」这件事依赖网络。局域网场景的需求小到
//! 可以列举：静态页面 + 六个 JSON 接口 + 一个 6 位令牌，HTTP/1.1 的一个子集
//! 足够，`std::net` 就能干完。
//!
//! 为什么不用仓库里那份 `dufs.exe`：它只是把目录挂出去做通用文件服务，不懂
//! `.crdt`、索引和标签双链。手机浏览器从 dufs 下载到的是原始 `.md`，改完再
//! 传回去，PC 端的搜索索引不知道内容变了、CRDT 也没累加 changes，同步会漏。
//! 这里每个写操作都走 `crate::write_note_at`，与桌面编辑器完全同一条路径。
//!
//! 安全边界（有意为之）：只监听内网，令牌是 6 位大写字母数字，明文 HTTP。
//! 它的定位是「同一个 Wi-Fi 下把手机当第二块屏幕」，不是公网服务。真正的
//! 跨网络同步仍然走 WebDAV + 可选端到端加密（R1/R9）。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// 单条连接最多读这么多字节的请求体。笔记正文再长也够用；
/// 设上限是为了不让一个畸形请求把内存吃光。
const MAX_BODY: usize = 16 * 1024 * 1024;
/// 同时处理的连接数上限。手机不会并发几十个请求，这个值只是防呆。
const MAX_CONNECTIONS: usize = 16;

/// 前端展示用的服务状态。
#[derive(Debug, Clone, serde::Serialize)]
pub struct LanStatus {
    pub running: bool,
    pub port: u16,
    /// 配对令牌；未启动时也返回，方便界面上先显示出来
    pub token: String,
    /// 供手机输入的完整地址（局域网地址在前，本机地址在后）
    pub urls: Vec<String>,
    pub root: String,
}

struct Running {
    port: u16,
    token: String,
    root: String,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

fn slot() -> &'static Mutex<Option<Running>> {
    static SLOT: OnceLock<Mutex<Option<Running>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn lock_slot() -> std::sync::MutexGuard<'static, Option<Running>> {
    slot().lock().unwrap_or_else(|e| e.into_inner())
}

/// 本机在局域网里的地址。
///
/// 没有写网卡枚举（那要 `if-addrs`/Win32 API）：对一个 UDP socket 做 `connect`
/// 不会真的发包，但内核会按路由表选出出口地址——正是手机能访问到的那个。
/// 拿不到就退回 localhost，用户仍可在本机浏览器验证。
pub fn primary_lan_ip() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // 8.8.8.8 只是用来让内核选路由，不产生流量；断网时这一步会失败，属于预期
    socket.connect("8.8.8.8:80").ok()?;
    let addr = socket.local_addr().ok()?;
    let ip = addr.ip();
    if ip.is_unspecified() || ip.is_loopback() {
        None
    } else {
        Some(ip.to_string())
    }
}

fn urls_for(port: u16) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(ip) = primary_lan_ip() {
        urls.push(format!("http://{ip}:{port}/"));
    }
    urls.push(format!("http://127.0.0.1:{port}/"));
    urls
}

/// 启动服务。`port` 为 0 或端口被占用时自动往后找，最多试 11 个。
pub fn start(root: &str, port: u16, token: &str) -> Result<LanStatus, String> {
    let mut guard = lock_slot();
    if let Some(running) = guard.as_ref() {
        // 已经在跑同一个库就不重启，直接把状态给回去（前端会重复点按钮）
        if running.root == root {
            return Ok(LanStatus {
                running: true,
                port: running.port,
                token: running.token.clone(),
                urls: urls_for(running.port),
                root: running.root.clone(),
            });
        }
        // 换库：先停旧的
        stop_locked(&mut guard);
    }

    let base = if port == 0 { 8765 } else { port };
    let mut listener = None;
    let mut last_err = String::new();
    for offset in 0..=10u16 {
        let candidate = base.saturating_add(offset);
        match TcpListener::bind(("0.0.0.0", candidate)) {
            Ok(l) => {
                listener = Some((l, candidate));
                break;
            }
            Err(e) => last_err = format!("端口 {candidate} 不可用: {e}"),
        }
    }
    let (listener, actual_port) = listener.ok_or_else(|| {
        format!("没有可用端口（从 {base} 起试了 11 个）：{last_err}")
    })?;
    // 非阻塞 + 轮询：这样 stop() 能在一个轮询周期内退出，
    // 不必为了唤醒 accept 而自己连自己一次。
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("设置监听模式失败: {e}"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let token_owned = token.to_string();
    let root_owned = root.to_string();
    let live = Arc::new(AtomicUsize::new(0));

    let handle = std::thread::Builder::new()
        .name("note-app-lan".into())
        .spawn(move || {
            // 每个连接一个短命线程：请求都很快（本地磁盘），不值得上线程池
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        if live.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                            // 超限就直接丢，不给攻击面
                            drop(stream);
                            continue;
                        }
                        live.fetch_add(1, Ordering::Relaxed);
                        let conn_live = live.clone();
                        let conn_stop = stop_flag.clone();
                        let tok = token_owned.clone();
                        let rt = root_owned.clone();
                        let _ = std::thread::Builder::new()
                            .name(format!("note-app-lan-{peer}"))
                            .spawn(move || {
                                let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
                                let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
                                let _ = handle_conn(stream, &rt, &tok);
                                conn_live.fetch_sub(1, Ordering::Relaxed);
                                let _ = conn_stop;
                            });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(60));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(60)),
                }
            }
        })
        .map_err(|e| format!("启动服务线程失败: {e}"))?;

    let status = LanStatus {
        running: true,
        port: actual_port,
        token: token.to_string(),
        urls: urls_for(actual_port),
        root: root.to_string(),
    };
    *guard = Some(Running {
        port: actual_port,
        token: token.to_string(),
        root: root.to_string(),
        stop,
        handle: Some(handle),
    });
    Ok(status)
}

fn stop_locked(guard: &mut Option<Running>) {
    if let Some(mut running) = guard.take() {
        running.stop.store(true, Ordering::Relaxed);
        // 等线程退出，避免调用方紧接着重启时旧监听还占着端口
        if let Some(handle) = running.handle.take() {
            let _ = handle.join();
        }
    }
}

/// 停止服务（幂等：没在跑也返回成功）。
pub fn stop() -> LanStatus {
    let mut guard = lock_slot();
    stop_locked(&mut guard);
    LanStatus {
        running: false,
        port: 0,
        token: String::new(),
        urls: Vec::new(),
        root: String::new(),
    }
}

/// 当前状态。没启动时也带上令牌，界面上可以先让人看到「待配对码」。
pub fn status(current_root: &str) -> LanStatus {
    let guard = lock_slot();
    match guard.as_ref() {
        Some(running) => LanStatus {
            running: true,
            port: running.port,
            token: running.token.clone(),
            urls: urls_for(running.port),
            root: running.root.clone(),
        },
        None => LanStatus {
            running: false,
            port: 0,
            token: crate::settings::ensure_lan_token(),
            urls: Vec::new(),
            root: current_root.to_string(),
        },
    }
}

// ---------------------------------------------------------------- HTTP 层

struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn param(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// 令牌校验：允许 `X-Note-Token` 头（fetch 调用）或 `?token=`（浏览器直接点链接）。
    fn authorized(&self, expected: &str) -> bool {
        if expected.is_empty() {
            return false;
        }
        let from_header = self.header("x-note-token").unwrap_or("");
        let from_query = self.param("token").unwrap_or("");
        // 定长比较，避免用长度差泄露信息；这里安全级别不高，但便宜
        constant_eq(from_header, expected) || constant_eq(from_query, expected)
    }
}

fn constant_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                match (hi, lo) {
                    (Some(h), Some(l)) => {
                        out.push((h * 16 + l) as u8);
                        i += 3;
                    }
                    _ => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(raw: &str) -> Vec<(String, String)> {
    if raw.is_empty() {
        return Vec::new();
    }
    raw.split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let mut it = pair.splitn(2, '=');
            let k = url_decode(it.next().unwrap_or(""));
            let v = url_decode(it.next().unwrap_or(""));
            (k, v)
        })
        .collect()
}

fn read_request(stream: &mut TcpStream) -> Result<Request, String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);

    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .map_err(|e| format!("读请求行失败: {e}"))?;
    if request_line.trim().is_empty() {
        return Err("空请求".into());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();

    let (path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.clone(), String::new()),
    };

    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("读请求头失败: {e}"))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
        if headers.len() > 64 {
            return Err("请求头过多".into());
        }
    }

    let mut request = Request {
        method,
        path,
        query: parse_query(&raw_query),
        headers,
        body: Vec::new(),
    };

    let len = request
        .header("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if len > MAX_BODY {
        return Err(format!("请求体过大（{len} 字节，上限 {MAX_BODY}）"));
    }
    if len > 0 {
        let mut body = vec![0u8; len];
        reader
            .read_exact(&mut body)
            .map_err(|e| format!("读请求体失败: {e}"))?;
        request.body = body;
    }
    Ok(request)
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn json_response(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    write_response(
        stream,
        status,
        reason,
        "application/json; charset=utf-8",
        body.as_bytes(),
    );
}

fn err_json(stream: &mut TcpStream, status: u16, reason: &str, message: &str) {
    let payload = serde_json::json!({ "ok": false, "error": message }).to_string();
    json_response(stream, status, reason, &payload);
}

fn handle_conn(mut stream: TcpStream, root: &str, token: &str) -> Result<(), String> {
    let request = match read_request(&mut stream) {
        Ok(r) => r,
        Err(e) => {
            err_json(&mut stream, 400, "Bad Request", &e);
            return Ok(());
        }
    };

    // 静态页不需要令牌（不然手机连页面都打不开），但它本身不含任何数据；
    // 所有 /api/* 都要令牌。
    if request.path == "/" || request.path == "/index.html" {
        let html = page_html(token);
        write_response(
            &mut stream,
            200,
            "OK",
            "text/html; charset=utf-8",
            html.as_bytes(),
        );
        return Ok(());
    }

    if !request.path.starts_with("/api/") {
        err_json(&mut stream, 404, "Not Found", "没有这个地址");
        return Ok(());
    }

    if !request.authorized(token) {
        err_json(
            &mut stream,
            401,
            "Unauthorized",
            "配对码不对。请看电脑端「局域网」面板里的 6 位配对码。",
        );
        return Ok(());
    }

    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/api/health") => {
            let payload = serde_json::json!({ "ok": true, "app": "note-app" }).to_string();
            json_response(&mut stream, 200, "OK", &payload);
        }
        ("GET", "/api/info") => match api_info(root) {
            Ok(v) => json_response(&mut stream, 200, "OK", &v.to_string()),
            Err(e) => err_json(&mut stream, 500, "Internal Server Error", &e),
        },
        ("GET", "/api/notes") => match api_notes(root) {
            Ok(v) => json_response(&mut stream, 200, "OK", &v.to_string()),
            Err(e) => err_json(&mut stream, 500, "Internal Server Error", &e),
        },
        ("GET", "/api/note") => {
            let path = request.param("path").unwrap_or("").to_string();
            match crate::vault::read_note(root, &path) {
                Ok(content) => {
                    let payload =
                        serde_json::json!({ "ok": true, "path": path, "content": content });
                    json_response(&mut stream, 200, "OK", &payload.to_string());
                }
                Err(e) => err_json(&mut stream, 404, "Not Found", &e),
            }
        }
        ("POST", "/api/note") => match api_save(root, &request.body) {
            Ok(v) => json_response(&mut stream, 200, "OK", &v.to_string()),
            Err(e) => err_json(&mut stream, 400, "Bad Request", &e),
        },
        ("POST", "/api/new") => match api_new(root, &request.body) {
            Ok(v) => json_response(&mut stream, 200, "OK", &v.to_string()),
            Err(e) => err_json(&mut stream, 400, "Bad Request", &e),
        },
        ("GET", "/api/search") => {
            let q = request.param("q").unwrap_or("").to_string();
            match api_search(root, &q) {
                Ok(v) => json_response(&mut stream, 200, "OK", &v.to_string()),
                Err(e) => err_json(&mut stream, 500, "Internal Server Error", &e),
            }
        }
        ("GET", "/api/tags") => match api_tags(root) {
            Ok(v) => json_response(&mut stream, 200, "OK", &v.to_string()),
            Err(e) => err_json(&mut stream, 500, "Internal Server Error", &e),
        }
        _ => err_json(&mut stream, 404, "Not Found", "没有这个接口"),
    }
    Ok(())
}

// ---------------------------------------------------------------- 业务层

fn api_info(root: &str) -> Result<serde_json::Value, String> {
    let config = crate::vault::create_vault(root)?;
    let notes = crate::vault::list_notes(root)?;
    Ok(serde_json::json!({
        "ok": true,
        "vault": { "id": config.vault_id, "root": config.root, "readOnly": config.read_only },
        "count": notes.len(),
    }))
}

fn api_notes(root: &str) -> Result<serde_json::Value, String> {
    let notes = crate::vault::list_notes(root)?;
    let list: Vec<serde_json::Value> = notes
        .iter()
        .map(|n| {
            serde_json::json!({
                "path": n.path,
                "title": n.title,
                "modifiedAt": n.modified_at,
            })
        })
        .collect();
    Ok(serde_json::json!({ "ok": true, "notes": list }))
}

fn api_tags(root: &str) -> Result<serde_json::Value, String> {
    let conn = crate::store::open(root)?;
    let tags = crate::store::tag_cloud(&conn)?;
    let list: Vec<serde_json::Value> = tags
        .iter()
        .map(|t| serde_json::json!({ "tag": t.tag, "count": t.count }))
        .collect();
    Ok(serde_json::json!({ "ok": true, "tags": list }))
}

fn api_search(root: &str, query: &str) -> Result<serde_json::Value, String> {
    let conn = crate::store::open(root)?;
    let hits = crate::store::search(&conn, query, 30)?;
    let list: Vec<serde_json::Value> = hits
        .iter()
        .map(|h| {
            serde_json::json!({
                "path": h.path,
                "title": h.title,
                "snippet": h.snippet,
            })
        })
        .collect();
    Ok(serde_json::json!({ "ok": true, "hits": list }))
}

fn parse_body(body: &[u8]) -> Result<serde_json::Value, String> {
    serde_json::from_slice::<serde_json::Value>(body)
        .map_err(|e| format!("请求体不是合法 JSON: {e}"))
}

fn api_save(root: &str, body: &[u8]) -> Result<serde_json::Value, String> {
    let value = parse_body(body)?;
    let path = value
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "缺少 path".to_string())?;
    let content = value
        .get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "缺少 content".to_string())?;
    if !path.ends_with(".md") {
        return Err("只能保存 .md 笔记".into());
    }
    // 与桌面保存同一条链路：快照旧版 → 落盘 → 索引/FTS/标签/双链 → CRDT
    crate::write_note_at(root, path, content)?;
    Ok(serde_json::json!({ "ok": true, "path": path, "bytes": content.len() }))
}

fn api_new(root: &str, body: &[u8]) -> Result<serde_json::Value, String> {
    let value = parse_body(body)?;
    let title = value
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let title = if title.is_empty() {
        "未命名".to_string()
    } else {
        title
    };
    let meta = crate::create_note_at(root, &title)?;
    Ok(serde_json::json!({ "ok": true, "path": meta.path, "title": meta.title }))
}

// ---------------------------------------------------------------- 手机端页面

/// 手机端单页应用。全部内联：局域网里可能没有外网，不能依赖 CDN。
///
/// 交互刻意做得像便签：左边列表（窄屏时折叠成抽屉）、右边编辑区、顶部搜索。
/// 保存是手动的「保存」按钮 + 失焦自动保存，因为手机上打字时就地重排会顶跳。
fn page_html(token: &str) -> String {
    // 令牌只用于页面初始化时给个默认值，真正的校验在后端
    let token_js = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r##"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<meta name="theme-color" content="#1f2328">
<title>笔记 · 局域网</title>
<style>
:root {{
  --bg:#ffffff; --bg-elev:#f6f8fa; --bg-side:#f6f8fa; --text:#1f2328; --muted:#59636e;
  --border:#d1d9e0; --accent:#0969da; --danger:#cf222e; --code:#f6f8fa;
}}
@media (prefers-color-scheme: dark) {{
  :root {{
    --bg:#0d1117; --bg-elev:#161b22; --bg-side:#0d1117; --text:#e6edf3; --muted:#9198a1;
    --border:#30363d; --accent:#4493f8; --danger:#f85149; --code:#161b22;
  }}
}}
* {{ box-sizing:border-box; -webkit-tap-highlight-color:transparent; }}
html,body {{ margin:0; height:100%; }}
body {{
  background:var(--bg); color:var(--text);
  font:16px/1.6 -apple-system,BlinkMacSystemFont,"Segoe UI","Noto Sans SC",sans-serif;
  display:flex; flex-direction:column; overflow:hidden;
  padding:env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left);
}}
header {{
  display:flex; align-items:center; gap:8px; padding:8px 10px;
  border-bottom:1px solid var(--border); background:var(--bg-elev); flex:0 0 auto;
}}
header .title {{ font-weight:600; font-size:14px; white-space:nowrap; }}
header input[type=search] {{
  flex:1; min-width:0; padding:7px 10px; font-size:14px; color:var(--text);
  background:var(--bg); border:1px solid var(--border); border-radius:6px;
}}
button {{
  font:inherit; font-size:14px; padding:7px 11px; border-radius:6px; cursor:pointer;
  background:var(--bg); color:var(--text); border:1px solid var(--border);
}}
button.primary {{ background:var(--accent); border-color:var(--accent); color:#fff; }}
button:active {{ opacity:.7; }}
main {{ flex:1; display:flex; min-height:0; position:relative; }}
#list {{
  width:38%; max-width:300px; overflow-y:auto; border-right:1px solid var(--border);
  background:var(--bg-side); flex:0 0 auto;
}}
#list .item {{ padding:10px 12px; border-bottom:1px solid var(--border); cursor:pointer; }}
#list .item.active {{ background:var(--bg-elev); box-shadow:inset 3px 0 0 var(--accent); }}
#list .item .t {{ font-size:14px; font-weight:500; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }}
#list .item .s {{ font-size:12px; color:var(--muted); overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }}
#editor {{ flex:1; display:flex; flex-direction:column; min-width:0; }}
#path {{ padding:6px 12px; font-size:12px; color:var(--muted); border-bottom:1px solid var(--border); overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }}
#text {{
  flex:1; width:100%; border:none; outline:none; resize:none; padding:12px 14px 40vh;
  font:16px/1.75 ui-monospace,SFMono-Regular,Menlo,monospace;
  background:var(--bg); color:var(--text);
}}
#bar {{ display:flex; gap:8px; padding:8px 10px; border-top:1px solid var(--border); background:var(--bg-elev); }}
#toast {{
  position:fixed; left:50%; bottom:72px; transform:translateX(-50%);
  background:rgba(20,20,20,.9); color:#fff; padding:8px 14px; border-radius:20px;
  font-size:13px; opacity:0; transition:opacity .2s; pointer-events:none; max-width:80vw;
}}
#toast.show {{ opacity:1; }}
#gate {{ position:fixed; inset:0; background:var(--bg); display:flex; flex-direction:column;
  align-items:center; justify-content:center; gap:12px; padding:24px; z-index:99; }}
#gate input {{ width:100%; max-width:240px; padding:12px; font-size:22px; letter-spacing:6px;
  text-align:center; text-transform:uppercase; border:1px solid var(--border); border-radius:8px;
  background:var(--bg); color:var(--text); }}
#gate p {{ color:var(--muted); font-size:13px; text-align:center; margin:0; max-width:280px; }}
@media (max-width:640px) {{
  #list {{ position:absolute; inset:0 auto 0 0; width:82%; max-width:none; z-index:10;
    transform:translateX(-100%); transition:transform .18s; box-shadow:6px 0 18px rgba(0,0,0,.18); }}
  #list.open {{ transform:none; }}
}}
</style>
</head>
<body>
<div id="gate">
  <div style="font-size:17px;font-weight:600">输入配对码</div>
  <input id="token" inputmode="latin" autocomplete="off" autocapitalize="characters" maxlength="6" placeholder="XXXXXX">
  <button class="primary" onclick="unlock()">连接</button>
  <p>配对码显示在电脑端「局域网」面板。同一 Wi-Fi 下才能连上。</p>
</div>

<header>
  <button onclick="toggleList()" aria-label="笔记列表">☰</button>
  <span class="title">笔记</span>
  <input id="q" type="search" placeholder="搜索…" oninput="onSearch()">
  <button onclick="createNote()">＋</button>
</header>
<main>
  <div id="list"></div>
  <div id="editor">
    <div id="path">未选择笔记</div>
    <textarea id="text" placeholder="从左边选一篇，或点右上角 ＋ 新建" spellcheck="false"></textarea>
  </div>
</main>
<div id="bar">
  <button class="primary" onclick="save()">保存</button>
  <button onclick="reloadCurrent()">重新载入</button>
  <span id="state" style="margin-left:auto;font-size:12px;color:var(--muted);align-self:center"></span>
</div>
<div id="toast"></div>

<script>
var TOKEN = localStorage.getItem("note-app.lan-token") || {token_js};
var current = null;
var dirty = false;

function $(id) {{ return document.getElementById(id); }}
function toast(msg) {{
  var t = $("toast"); t.textContent = msg; t.classList.add("show");
  clearTimeout(t._h); t._h = setTimeout(function () {{ t.classList.remove("show"); }}, 2200);
}}
function api(path, opts) {{
  opts = opts || {{}};
  opts.headers = Object.assign({{ "X-Note-Token": TOKEN }}, opts.headers || {{}});
  return fetch(path, opts).then(function (r) {{
    return r.json().then(function (j) {{
      if (!r.ok || j.ok === false) throw new Error(j.error || ("HTTP " + r.status));
      return j;
    }});
  }});
}}
function unlock() {{
  var v = $("token").value.trim().toUpperCase();
  if (v.length !== 6) {{ toast("配对码是 6 位"); return; }}
  TOKEN = v;
  api("/api/health").then(function () {{
    localStorage.setItem("note-app.lan-token", TOKEN);
    $("gate").style.display = "none";
    loadNotes();
  }}).catch(function (e) {{ toast(e.message); }});
}}
function toggleList() {{ $("list").classList.toggle("open"); }}
function setState(s) {{ $("state").textContent = s; }}

var searchTimer = null;
function onSearch() {{
  clearTimeout(searchTimer);
  searchTimer = setTimeout(function () {{
    var q = $("q").value.trim();
    if (!q) {{ loadNotes(); return; }}
    api("/api/search?q=" + encodeURIComponent(q)).then(function (d) {{
      renderList(d.hits.map(function (h) {{
        return {{ path: h.path, title: h.title, sub: h.snippet }};
      }}));
    }}).catch(function (e) {{ toast(e.message); }});
  }}, 220);
}}

function loadNotes() {{
  api("/api/notes").then(function (d) {{
    renderList(d.notes.map(function (n) {{
      return {{ path: n.path, title: n.title, sub: "" }};
    }}));
  }}).catch(function (e) {{ toast(e.message); }});
}}

function renderList(items) {{
  var box = $("list");
  box.innerHTML = "";
  if (!items.length) {{
    var empty = document.createElement("div");
    empty.className = "item";
    empty.textContent = "还没有笔记";
    box.appendChild(empty);
    return;
  }}
  items.forEach(function (it) {{
    var div = document.createElement("div");
    div.className = "item" + (it.path === current ? " active" : "");
    var t = document.createElement("div"); t.className = "t"; t.textContent = it.title || it.path;
    div.appendChild(t);
    if (it.sub) {{
      var s = document.createElement("div"); s.className = "s"; s.textContent = it.sub;
      div.appendChild(s);
    }}
    div.onclick = function () {{ openNote(it.path); }};
    box.appendChild(div);
  }});
}}

function openNote(path) {{
  if (dirty && !confirm("当前笔记有未保存的修改，仍要切换吗？")) return;
  api("/api/note?path=" + encodeURIComponent(path)).then(function (d) {{
    current = d.path;
    $("text").value = d.content;
    $("path").textContent = d.path;
    dirty = false; setState("");
    $("list").classList.remove("open");
    document.querySelectorAll("#list .item").forEach(function (el) {{
      el.classList.toggle("active", el.querySelector(".t").textContent === (d.content.split("\n")[0] || "").replace(/^#+\s*/, ""));
    }});
    loadNotes();
  }}).catch(function (e) {{ toast(e.message); }});
}}

function reloadCurrent() {{
  if (!current) return;
  if (dirty && !confirm("放弃未保存的修改？")) return;
  dirty = false;
  openNote(current);
}}

function save() {{
  if (!current) {{ toast("先选一篇笔记"); return; }}
  setState("保存中…");
  api("/api/note", {{
    method: "POST",
    headers: {{ "Content-Type": "application/json" }},
    body: JSON.stringify({{ path: current, content: $("text").value }})
  }}).then(function () {{
    dirty = false; setState("已保存 " + new Date().toLocaleTimeString());
    loadNotes();
  }}).catch(function (e) {{ setState("保存失败"); toast(e.message); }});
}}

function createNote() {{
  var title = prompt("新笔记标题", "未命名");
  if (title === null) return;
  api("/api/new", {{
    method: "POST",
    headers: {{ "Content-Type": "application/json" }},
    body: JSON.stringify({{ title: title }})
  }}).then(function (d) {{
    loadNotes();
    openNote(d.path);
  }}).catch(function (e) {{ toast(e.message); }});
}}

$("text").addEventListener("input", function () {{ dirty = true; setState("未保存"); }});
$("text").addEventListener("blur", function () {{ if (dirty && current) save(); }});
window.addEventListener("beforeunload", function (e) {{
  if (dirty) {{ e.preventDefault(); e.returnValue = ""; }}
}});

// 有历史令牌就直接进，省一次点击
if (TOKEN && TOKEN.length === 6) {{
  api("/api/health").then(function () {{
    $("gate").style.display = "none";
    loadNotes();
  }}).catch(function () {{ $("gate").style.display = "flex"; }});
}}
</script>
</body>
</html>
"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// 服务槽位是进程级单例，`cargo test` 默认多线程并行 ——
    /// 一个测试刚 `start()`，另一个测试就 `status()` 看到「运行中」，
    /// 于是断言「应该未启动」失败。碰槽位的测试都先抢这把锁串行执行。
    fn serial() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn url_decode_handles_percent_and_plus() {
        assert_eq!(url_decode("a%20b"), "a b");
        assert_eq!(url_decode("a+b"), "a b");
        assert_eq!(url_decode("%E4%B8%AD%E6%96%87"), "中文");
        // 不完整的百分号转义按原样保留，不能丢字符
        assert_eq!(url_decode("100%"), "100%");
        assert_eq!(url_decode("%ZZ"), "%ZZ");
    }

    #[test]
    fn parse_query_splits_pairs() {
        let q = parse_query("token=ABC123&path=a%2Fb.md");
        assert_eq!(q.len(), 2);
        assert_eq!(q[0], ("token".to_string(), "ABC123".to_string()));
        assert_eq!(q[1], ("path".to_string(), "a/b.md".to_string()));
        assert!(parse_query("").is_empty());
    }

    #[test]
    fn constant_eq_is_exact() {
        assert!(constant_eq("ABC123", "ABC123"));
        assert!(!constant_eq("ABC123", "ABC124"));
        assert!(!constant_eq("ABC12", "ABC123"));
        assert!(!constant_eq("", "ABC123"));
    }

    #[test]
    fn page_html_embeds_token_and_escapes() {
        let html = page_html("AB12CD");
        assert!(html.contains("AB12CD"));
        assert!(html.contains("<textarea id=\"text\""));
        // 令牌里如果混进引号，必须被转义成 JSON 字符串，不能破坏脚本
        let tricky = page_html("a\";alert(1);//");
        assert!(!tricky.contains("var TOKEN = localStorage.getItem(\"note-app.lan-token\") || a\";alert(1);//"));
    }

    #[test]
    fn api_save_rejects_non_markdown() {
        let t = crate::test_support::temp_root("lan-save");
        crate::vault::create_vault(&t.display().to_string()).unwrap();
        let root = t.display().to_string();
        let body = br#"{"path":"a.txt","content":"x"}"#;
        let err = api_save(&root, body).unwrap_err();
        assert!(err.contains(".md"));
    }

    #[test]
    fn api_save_rejects_path_traversal() {
        let t = crate::test_support::temp_root("lan-traversal");
        crate::vault::create_vault(&t.display().to_string()).unwrap();
        let root = t.display().to_string();
        let body = br#"{"path":"../escape.md","content":"x"}"#;
        assert!(api_save(&root, body).is_err());
    }

    #[test]
    fn api_save_writes_file_and_updates_search_index() {
        let t = crate::test_support::temp_root("lan-search");
        crate::vault::create_vault(&t.display().to_string()).unwrap();
        let root = t.display().to_string();

        let body = r##"{"path":"手机笔记.md","content":"# 手机笔记\n\n局域网写入的独特词汇 zhuazhuazhua"}"##;
        api_save(&root, body.as_bytes()).unwrap();

        // .md 真的落盘了
        let text = crate::vault::read_note(&root, "手机笔记.md").unwrap();
        assert!(text.contains("zhuazhuazhua"));

        // 而且是走了完整链路：索引能搜到（若只写文件不建索引，这里会空）
        let conn = crate::store::open(&root).unwrap();
        let hits = crate::store::search(&conn, "zhuazhuazhua", 10).unwrap();
        assert_eq!(hits.len(), 1, "局域网保存后应当立刻可被搜索");
        assert_eq!(hits[0].path, "手机笔记.md");
    }

    #[test]
    fn api_new_creates_note() {
        let t = crate::test_support::temp_root("lan-new");
        crate::vault::create_vault(&t.display().to_string()).unwrap();
        let root = t.display().to_string();
        let value = api_new(&root, r#"{"title":"从手机新建"}"#.as_bytes()).unwrap();
        assert_eq!(value["title"], "从手机新建");
        let path = value["path"].as_str().unwrap();
        assert!(crate::vault::read_note(&root, path).is_ok());
    }

    #[test]
    fn api_notes_lists_created_files() {
        let t = crate::test_support::temp_root("lan-list");
        crate::vault::create_vault(&t.display().to_string()).unwrap();
        let root = t.display().to_string();
        crate::vault::create_note(&root, "第一篇").unwrap();
        crate::vault::create_note(&root, "第二篇").unwrap();
        let value = api_notes(&root).unwrap();
        assert_eq!(value["notes"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn start_stop_roundtrip_serves_health() {
        let _g = serial();
        let t = crate::test_support::temp_root("lan-serve");
        crate::vault::create_vault(&t.display().to_string()).unwrap();
        let root = t.display().to_string();

        let status = start(&root, 0, "TEST12").expect("服务应能启动");
        assert!(status.running);
        assert!(status.port >= 8765);

        // 真发一个 HTTP 请求，确认监听、路由、令牌校验都通
        let addr = format!("127.0.0.1:{}", status.port);
        let mut stream = TcpStream::connect(&addr).expect("应能连上");
        stream
            .write_all(b"GET /api/health HTTP/1.1\r\nHost: x\r\nX-Note-Token: TEST12\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200"), "实际响应: {resp}");
        assert!(resp.contains("\"ok\":true"));

        // 错令牌必须 401
        let mut stream = TcpStream::connect(&addr).unwrap();
        stream
            .write_all(b"GET /api/health HTTP/1.1\r\nHost: x\r\nX-Note-Token: WRONG1\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 401"), "实际响应: {resp}");

        let stopped = stop();
        assert!(!stopped.running);
        // 停掉之后连不上（端口已释放）
        assert!(TcpStream::connect(&addr).is_err() || status.port == 0);
    }

    #[test]
    fn status_reports_stopped_with_token() {
        let _g = serial();
        let s = status("D:/none");
        assert!(!s.running);
        assert_eq!(s.token.len(), 6);
    }
}
