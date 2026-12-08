//! 测试用的临时目录工厂。
//!
//! 为什么不直接用 `std::env::temp_dir()`：在容器或受限沙箱里，进程可能被放进
//! 较低完整性级别运行，此时对 `%TEMP%` 建目录会拿到 `os error 5 拒绝访问`，
//! 于是整批测试全都红——看起来像功能坏了，实际只是没地方放临时文件。
//! 这里先试系统临时目录，失败就退到 crate 的 `target/test-tmp/`：
//! 它一定跟随工作区，可写性有保证。
//!
//! 只用于测试，不进发布产物。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 建一个全局唯一的临时目录并返回路径。调用方负责用完删除。
pub fn temp_root(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = format!("note-app-{tag}-{nanos}-{seq}");

    let mut last_err = String::new();
    for base in candidates() {
        let dir = base.join(&name);
        match std::fs::create_dir_all(&dir) {
            Ok(()) => return dir,
            Err(e) => last_err = format!("{}: {e}", dir.display()),
        }
    }
    panic!("无法创建测试临时目录（系统临时目录与 target/ 都不可写）：{last_err}");
}

fn candidates() -> Vec<PathBuf> {
    let mut bases = vec![std::env::temp_dir()];
    bases.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp"),
    );
    bases
}
