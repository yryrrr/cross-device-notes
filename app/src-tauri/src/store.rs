//! SQLite 持久化层（R7 全文搜索 + note_id 身份映射地基）。
//!
//! 单文件数据库 `.note-app/index.sqlite`，同时承担两个职责：
//!
//! 1. **note_id 身份映射**（R1 同步地基）：每篇笔记一个跨设备稳定的 UUID，
//!    与相对路径 `.md` 的映射关系持久化在这里（`notes` 表）。
//! 2. **全文搜索**（R7）：FTS5 + trigram 分词器覆盖标题与正文（`notes_fts` 表）。
//!
//! 设计要点：
//! - 数据库完全在 `.note-app/` 侧车内，删除后不影响 `.md` 正文（R4 底线）。
//! - 每次命令临时 `Connection::open`，避免跨线程共享连接的 Mutex 复杂度；
//!   万级笔记下 SQLite 打开开销可忽略（本地单文件，微秒级）。
//! - FTS5 用 trigram 分词器（SQLite ≥3.34 内置），对中文按连续三字切分；
//!   对 <3 字符的查询退化为 `LIKE` 兜底（trigram 无法生成 <3 字的 token）。

use rusqlite::{params, Connection};
use serde::Serialize;
use std::path::PathBuf;

/// 索引数据库文件名
pub const INDEX_DB: &str = "index.sqlite";

/// 搜索结果条目
#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    /// 相对库根的 `.md` 路径
    pub path: String,
    /// 笔记标题
    pub title: String,
    /// 命中片段（正文中围绕关键词的一小段）
    pub snippet: String,
}

/// 数据库文件路径：<root>/.note-app/index.sqlite
/// （库目录不可写时侧车会回退到别处，见 `vault::resolve_sidecar`）
pub fn db_path(root: &PathBuf) -> PathBuf {
    crate::vault::sidecar_dir(root).join(INDEX_DB)
}

/// 打开（或创建）索引数据库，并确保表结构存在。
pub fn open(root: &str) -> Result<Connection, String> {
    let root_path = PathBuf::from(root);
    // 侧车目录可能因库目录不可写而回退（vault::resolve_sidecar），
    // 这里确保回退决策已登记，db_path 才会指向真正可写的位置。
    crate::vault::resolve_sidecar(&root_path)?;
    let path = db_path(&root_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建侧车目录失败: {e}"))?;
    }
    let conn = Connection::open(&path).map_err(|e| format!("打开索引数据库失败: {e}"))?;
    tune(&conn)?;
    init_schema(&conn)?;
    Ok(conn)
}

/// 在一个事务里跑一批索引写入。
///
/// M5 实测：万篇笔记建索引时如果每条语句各自提交，SQLite 要做上万次
/// 事务收尾；包成一个大事务后同一批工作快数倍。失败时回滚，索引库是
/// 派生数据，回滚的代价只是下次重建。
pub fn bulk<F, T>(conn: &mut Connection, f: F) -> Result<T, String>
where
    F: FnOnce(&mut Connection) -> Result<T, String>,
{
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| format!("开启索引事务失败: {e}"))?;
    match f(conn) {
        Ok(value) => {
            conn.execute_batch("COMMIT")
                .map_err(|e| format!("提交索引事务失败: {e}"))?;
            Ok(value)
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

/// 索引库调优（M5 实测：万级库首轮建索引从 114 s 降到秒级）。
///
/// 这个库是可以随时 drop 重建的派生数据（`.md` 才是真相），因此：
/// - `journal_mode=WAL`：写不再需要独占锁，同步/搜索可交错；
/// - `synchronous=NORMAL`：WAL 下只在检查点刷盘，避免每条 INSERT 一次 fsync
///   —— 实测原设置下建一万篇索引要 4 万多次 fsync，占了绝大部分时间；
/// - `temp_store=MEMORY` + 16 MB 页缓存：给 FTS5 的 trigram 排序用。
fn tune(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA temp_store = MEMORY;
        PRAGMA cache_size = -16000;
        "#,
    )
    .map_err(|e| format!("配置索引数据库失败: {e}"))?;
    Ok(())
}

fn init_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS notes (
            note_id    TEXT PRIMARY KEY,
            path       TEXT NOT NULL UNIQUE,
            deleted    INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );

        -- FTS5 全文索引：trigram 分词器同时覆盖中文（连续三字）与英文。
        -- note_id UNINDEXED 仅作为回查主键，不参与匹配。
        CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(
            note_id UNINDEXED,
            title,
            body,
            tokenize = 'trigram'
        );

        -- R8 标签索引：从正文 `#tag` 解析而来，可随时 drop 重建（不是真相）。
        CREATE TABLE IF NOT EXISTS note_tags (
            tag     TEXT NOT NULL,
            note_id TEXT NOT NULL,
            PRIMARY KEY (tag, note_id)
        );
        CREATE INDEX IF NOT EXISTS idx_note_tags_note ON note_tags(note_id);

        -- R8 双链索引：source 指向 target 的归一化 slug，可随时 drop 重建。
        CREATE TABLE IF NOT EXISTS note_links (
            source_id   TEXT NOT NULL,
            target_slug TEXT NOT NULL,
            target_raw  TEXT NOT NULL,
            PRIMARY KEY (source_id, target_slug)
        );
        CREATE INDEX IF NOT EXISTS idx_note_links_target ON note_links(target_slug);
        "#,
    )
    .map_err(|e| format!("初始化索引表结构失败: {e}"))?;

    // M5 性能：`src_fp` 记录索引对应的源文件指纹（`{size}-{mtime_nanos}`）。
    // 有了它，「重建索引」就变成「只重建指纹变了的那些笔记」，万级库上同步不再
    // 逐篇读盘重算 FTS —— 这是 M5 消除 O(笔记数 × 正文长度) 热点的核心。
    // 老库升级：列不存在就补上（ADD COLUMN 不丢数据），已有行的 src_fp 为 NULL，
    // 首次索引时会因为「指纹不匹配」重建一次，之后即稳定。
    ensure_column(conn, "notes", "src_fp", "TEXT")?;
    Ok(())
}

/// 幂等地给已有表补列（老库平滑升级）。
fn ensure_column(conn: &Connection, table: &str, column: &str, decl: &str) -> Result<(), String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|e| format!("读取表结构失败: {e}"))?;
    let existing: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| format!("读取表结构失败: {e}"))?
        .filter_map(|r| r.ok())
        .collect();
    if existing.iter().any(|c| c == column) {
        return Ok(());
    }
    conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))
        .map_err(|e| format!("为 {table} 添加 {column} 列失败: {e}"))
}

/// 为一条笔记确保 note_id 存在：已存在则返回既有 ID，否则生成新 UUID 并持久化。
pub fn ensure_note(conn: &mut Connection, path: &str) -> Result<String, String> {
    if let Some(id) = note_id(conn, path)? {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO notes (note_id, path, deleted, updated_at) VALUES (?1, ?2, 0, 0)",
        params![id, path],
    )
    .map_err(|e| format!("写入笔记映射失败: {e}"))?;
    Ok(id)
}

/// 索引里记录的 (path, note_id, src_fp, title) 四元组，供 `vault::list_notes`
/// 复用缓存标题（避免为了取标题把整个库的正文都读一遍）。
///
/// 与 `note_index_state` 的区别：这里额外带标题，但标题来自 FTS 表，
/// 对墓碑笔记可能为空（墓碑的 FTS 行已被删除）。
pub fn note_meta_index(
    conn: &Connection,
) -> Result<Vec<(String, String, Option<String>, String)>, String> {
    let mut stmt = conn
        .prepare(
            r#"
            SELECT n.path, n.note_id, n.src_fp, COALESCE(f.title, '')
            FROM notes n
            LEFT JOIN notes_fts f ON f.note_id = n.note_id
            "#,
        )
        .map_err(|e| format!("枚举索引元数据失败: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|e| format!("枚举索引元数据失败: {e}"))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取索引元数据失败: {e}"))?);
    }
    Ok(out)
}

/// 按路径查 note_id。
pub fn note_id(conn: &Connection, path: &str) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT note_id FROM notes WHERE path = ?1",
        params![path],
        |row| row.get::<_, String>(0),
    )
    .map(Some)
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(format!("查询 note_id 失败: {other}")),
    })
}

/// 用**指定**的 note-id 建立映射（adopt 远端笔记时保留其跨设备稳定 id）。
pub fn insert_note_with_id(
    conn: &Connection,
    id: &str,
    path: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO notes (note_id, path, deleted, updated_at) VALUES (?1, ?2, 0, 0)
         ON CONFLICT(note_id) DO NOTHING",
        params![id, path],
    )
    .map_err(|e| format!("写入笔记映射失败: {e}"))?;
    Ok(())
}

/// 按 note_id 反查路径（用于同步合并后定位 .md / 回收站还原）。
pub fn note_path(conn: &Connection, id: &str) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT path FROM notes WHERE note_id = ?1",
        params![id],
        |row| row.get::<_, String>(0),
    )
    .map(Some)
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(format!("反查 note 路径失败: {other}")),
    })
}

/// 为一条笔记确保 note_id 存在，并同步刷新其 FTS / 标签 / 双链索引。
///
/// M5 之后生产代码一律走 `bind_note_cached`（可按源文件指纹跳过重建），
/// 这个「无条件重建」的版本只保留给单测做索引断言用。
#[cfg(test)]
pub fn bind_note(
    conn: &mut Connection,
    path: &str,
    title: &str,
    body: &str,
) -> Result<String, String> {
    let id = ensure_note(conn, path)?;
    upsert_fts(conn, &id, title, body)?;

    // R8：标签与双链索引随正文一起刷新（纯解析，无额外状态）
    let tags = crate::links::extract_tags(body);
    upsert_tags(conn, &id, &tags)?;
    let links = crate::links::extract_wikilinks(body);
    upsert_links(conn, &id, &links)?;

    Ok(id)
}

/// 索引状态快照：(path, note_id, src_fp)。
///
/// 同步前一次性取出，用于判断「这篇笔记的索引是否还对得上源文件」——
/// 避免为每篇笔记单独查库（万级库上是十万次查询与一万次查询的差别）。
pub fn note_index_state(conn: &Connection) -> Result<Vec<(String, String, Option<String>)>, String> {
    let mut stmt = conn
        .prepare("SELECT path, note_id, src_fp FROM notes")
        .map_err(|e| format!("枚举索引状态失败: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|e| format!("枚举索引状态失败: {e}"))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取索引状态失败: {e}"))?);
    }
    Ok(out)
}

/// 读一篇笔记索引当前的源文件指纹（`None` = 从未建立或有记录但无指纹）。
pub fn note_source_fp(conn: &Connection, id: &str) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT src_fp FROM notes WHERE note_id = ?1",
        params![id],
        |row| row.get::<_, Option<String>>(0),
    )
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(format!("查询源文件指纹失败: {other}")),
    })
}

/// 写入索引对应的源文件指纹。
fn set_source_fp(conn: &Connection, id: &str, fp: Option<&str>) -> Result<(), String> {
    conn.execute(
        "UPDATE notes SET src_fp = ?2, updated_at = strftime('%s','now') WHERE note_id = ?1",
        params![id, fp],
    )
    .map_err(|e| format!("写入源文件指纹失败: {e}"))?;
    Ok(())
}

/// 按指纹条件刷新索引：源文件未变则**完全跳过**（不重算 FTS、不重解析标签双链）。
///
/// 返回 `(note_id, 是否真的重建了索引)`。`src_fp` 为 `None` 时退化为无条件重建，
/// 调用方语义不变（用于「内容确实改过」的保存路径）。
///
/// 这是 M5 的关键优化：同步前逐篇 `bind_note` 是 O(笔记数 × 正文长度)，
/// 万级库上每次同步都要把整个库重新解析一遍；改成指纹比对后，稳态下
/// 同步前索引步骤的代价只剩「扫目录 + 一次 SQL 查询」。
pub fn bind_note_cached(
    conn: &mut Connection,
    path: &str,
    title: &str,
    body: &str,
    src_fp: Option<&str>,
) -> Result<(String, bool), String> {
    let id = ensure_note(conn, path)?;
    if let Some(fp) = src_fp {
        if note_source_fp(conn, &id)?.as_deref() == Some(fp) {
            return Ok((id, false));
        }
    }
    upsert_fts(conn, &id, title, body)?;
    let tags = crate::links::extract_tags(body);
    upsert_tags(conn, &id, &tags)?;
    let links = crate::links::extract_wikilinks(body);
    upsert_links(conn, &id, &links)?;
    set_source_fp(conn, &id, src_fp)?;
    Ok((id, true))
}

/// 全部笔记的 (note_id, path, deleted) 清单，供同步枚举（含已删除的墓碑笔记）。
pub fn all_note_ids(conn: &Connection) -> Result<Vec<(String, String, bool)>, String> {
    let mut stmt = conn
        .prepare("SELECT note_id, path, deleted FROM notes")
        .map_err(|e| format!("枚举笔记失败: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)? != 0,
            ))
        })
        .map_err(|e| format!("枚举笔记失败: {e}"))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取笔记条目失败: {e}"))?);
    }
    Ok(out)
}

/// 更新（或插入）一篇笔记的 FTS 索引。
pub fn upsert_fts(conn: &Connection, id: &str, title: &str, body: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM notes_fts WHERE note_id = ?1",
        params![id],
    )
    .map_err(|e| format!("清除旧索引失败: {e}"))?;
    conn.execute(
        "INSERT INTO notes_fts (note_id, title, body) VALUES (?1, ?2, ?3)",
        params![id, title, body],
    )
    .map_err(|e| format!("写入全文索引失败: {e}"))?;
    Ok(())
}

// ---------- R8 标签与双链索引 ----------

/// 一个标签及其笔记数（标签聚合视图用）。
#[derive(Debug, Clone, Serialize)]
pub struct TagCount {
    pub tag: String,
    pub count: usize,
}

/// 反链条目：谁链接到了当前笔记。
#[derive(Debug, Clone, Serialize)]
pub struct Backlink {
    /// 来源笔记相对路径
    pub path: String,
    /// 来源笔记标题
    pub title: String,
    /// 来源里写的原始目标文本
    pub raw: String,
}

/// 替换一篇笔记的标签索引（先删后插，幂等）。
pub fn upsert_tags(conn: &Connection, note_id: &str, tags: &[String]) -> Result<(), String> {
    conn.execute("DELETE FROM note_tags WHERE note_id = ?1", params![note_id])
        .map_err(|e| format!("清除旧标签索引失败: {e}"))?;
    for tag in tags {
        conn.execute(
            "INSERT OR IGNORE INTO note_tags (tag, note_id) VALUES (?1, ?2)",
            params![tag, note_id],
        )
        .map_err(|e| format!("写入标签索引失败: {e}"))?;
    }
    Ok(())
}

/// 替换一篇笔记的双链索引（先删后插，幂等）。
pub fn upsert_links(
    conn: &Connection,
    source_id: &str,
    links: &[crate::links::WikiLink],
) -> Result<(), String> {
    conn.execute(
        "DELETE FROM note_links WHERE source_id = ?1",
        params![source_id],
    )
    .map_err(|e| format!("清除旧双链索引失败: {e}"))?;
    for link in links {
        conn.execute(
            "INSERT OR IGNORE INTO note_links (source_id, target_slug, target_raw)
             VALUES (?1, ?2, ?3)",
            params![source_id, link.slug, link.target],
        )
        .map_err(|e| format!("写入双链索引失败: {e}"))?;
    }
    Ok(())
}

/// 标签聚合视图：按引用笔记数倒序，返回全部标签。
pub fn tag_cloud(conn: &Connection) -> Result<Vec<TagCount>, String> {
    let mut stmt = conn
        .prepare(
            r#"
            SELECT t.tag, COUNT(*) AS c
            FROM note_tags t
            JOIN notes n ON n.note_id = t.note_id
            WHERE n.deleted = 0
            GROUP BY t.tag
            ORDER BY c DESC, t.tag ASC
            "#,
        )
        .map_err(|e| format!("准备标签聚合查询失败: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(TagCount {
                tag: row.get(0)?,
                count: row.get::<_, i64>(1)? as usize,
            })
        })
        .map_err(|e| format!("执行标签聚合查询失败: {e}"))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取标签聚合结果失败: {e}"))?);
    }
    Ok(out)
}

/// 某个标签下的全部笔记（按标题排序）。
pub fn notes_by_tag(conn: &Connection, tag: &str) -> Result<Vec<SearchHit>, String> {
    let mut stmt = conn
        .prepare(
            r#"
            SELECT n.path, COALESCE(f.title, ''), COALESCE(f.body, '')
            FROM note_tags t
            JOIN notes n ON n.note_id = t.note_id
            LEFT JOIN notes_fts f ON f.note_id = t.note_id
            WHERE t.tag = ?1 AND n.deleted = 0
            ORDER BY f.title ASC
            "#,
        )
        .map_err(|e| format!("准备标签查询失败: {e}"))?;
    let rows = stmt
        .query_map(params![tag], |row| {
            let path: String = row.get(0)?;
            let title: String = row.get(1)?;
            let body: String = row.get(2)?;
            Ok((path, title, body))
        })
        .map_err(|e| format!("执行标签查询失败: {e}"))?;
    let mut out = Vec::new();
    for r in rows {
        let (path, title, body) = r.map_err(|e| format!("读取标签查询结果失败: {e}"))?;
        let snippet: String = body.chars().take(80).collect();
        out.push(SearchHit {
            path,
            title,
            snippet,
        });
    }
    Ok(out)
}

/// 导出全部双链记录：`(source_id, target_raw, target_slug)`。
pub fn all_links(conn: &Connection) -> Result<Vec<(String, String, String)>, String> {
    let mut stmt = conn
        .prepare("SELECT source_id, target_raw, target_slug FROM note_links")
        .map_err(|e| format!("准备双链导出查询失败: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| format!("执行双链导出查询失败: {e}"))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取双链导出结果失败: {e}"))?);
    }
    Ok(out)
}

/// 反链：所有链接到 `slug` 的笔记。
///
/// `slug` 来自 `links::normalize_target`。匹配规则同时接受「按标题 slug」与
/// 「按笔记文件名 slug」，因为用户写 `[[会议记录]]` 时通常指的是标题或文件名。
pub fn backlinks(conn: &Connection, slug: &str) -> Result<Vec<Backlink>, String> {
    let mut stmt = conn
        .prepare(
            r#"
            SELECT n.path, COALESCE(f.title, ''), l.target_raw
            FROM note_links l
            JOIN notes n ON n.note_id = l.source_id
            LEFT JOIN notes_fts f ON f.note_id = l.source_id
            WHERE l.target_slug = ?1 AND n.deleted = 0
            ORDER BY f.title ASC
            "#,
        )
        .map_err(|e| format!("准备反链查询失败: {e}"))?;
    let rows = stmt
        .query_map(params![slug], |row| {
            Ok(Backlink {
                path: row.get(0)?,
                title: row.get(1)?,
                raw: row.get(2)?,
            })
        })
        .map_err(|e| format!("执行反链查询失败: {e}"))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取反链结果失败: {e}"))?);
    }
    Ok(out)
}

/// 按标题或文件名 slug 反查笔记路径（把 `[[链接]]` 解析成可打开的目标）。
pub fn resolve_link(conn: &Connection, slug: &str) -> Result<Option<String>, String> {
    let mut stmt = conn
        .prepare(
            r#"
            SELECT n.path, COALESCE(f.title, '')
            FROM notes n
            LEFT JOIN notes_fts f ON f.note_id = n.note_id
            WHERE n.deleted = 0
            "#,
        )
        .map_err(|e| format!("准备链接解析查询失败: {e}"))?;
    let rows = stmt
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
        .map_err(|e| format!("执行链接解析查询失败: {e}"))?;

    let mut by_title: Option<String> = None;
    let mut by_file: Option<String> = None;
    for r in rows {
        let (path, title) = r.map_err(|e| format!("读取链接解析结果失败: {e}"))?;
        if by_title.is_none() && crate::links::normalize_target(&title) == slug {
            by_title = Some(path.clone());
        }
        if by_file.is_none() {
            let stem = path
                .rsplit('/')
                .next()
                .unwrap_or(&path)
                .strip_suffix(".md")
                .unwrap_or(&path);
            if crate::links::normalize_target(stem) == slug {
                by_file = Some(path.clone());
            }
        }
    }
    Ok(by_title.or(by_file))
}

/// 标记一篇笔记为已删除（软删除墓碑的本地持久化位）。
pub fn mark_deleted(conn: &Connection, id: &str) -> Result<(), String> {
    conn.execute(
        "UPDATE notes SET deleted = 1, updated_at = strftime('%s','now') WHERE note_id = ?1",
        params![id],
    )
    .map_err(|e| format!("标记删除失败: {e}"))?;
    // 从全文索引中移除，避免搜到已删除笔记
    conn.execute("DELETE FROM notes_fts WHERE note_id = ?1", params![id])
        .map_err(|e| format!("移除已删除笔记索引失败: {e}"))?;
    // R8：墓碑笔记同时从标签/双链索引移除，避免聚合视图出现已删除笔记
    conn.execute("DELETE FROM note_tags WHERE note_id = ?1", params![id])
        .map_err(|e| format!("移除已删除笔记标签失败: {e}"))?;
    conn.execute(
        "DELETE FROM note_links WHERE source_id = ?1",
        params![id],
    )
    .map_err(|e| format!("移除已删除笔记双链失败: {e}"))?;
    Ok(())
}

/// 查询一篇笔记是否已删除。
///
/// 目前仅单测使用（生产路径走 `sync::is_deleted` 读 CRDT 墓碑）。
#[allow(dead_code)]
pub fn is_deleted(conn: &Connection, id: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT deleted FROM notes WHERE note_id = ?1",
        params![id],
        |row| row.get::<_, i64>(0),
    )
    .map(|d| d != 0)
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(false),
        other => Err(format!("查询删除状态失败: {other}")),
    })
}

/// FTS5 查询需要转义特殊字符；把查询整体包成短语查询。
fn fts_query(q: &str) -> String {
    // 双引号内是短语，内部双引号按 FTS5 规则转义为 ""
    format!("\"{}\"", q.replace('"', "\"\""))
}

/// 全文搜索。覆盖标题 + 正文，返回按匹配质量排序的结果。
/// 查询 <3 字符时 trigram 无法生成 token，退化为 LIKE 兜底。
pub fn search(conn: &Connection, query: &str, limit: usize) -> Result<Vec<SearchHit>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let hits = if q.chars().count() >= 3 {
        search_fts(conn, q, limit)?
    } else {
        search_like(conn, q, limit)?
    };
    Ok(hits)
}

fn search_fts(conn: &Connection, q: &str, limit: usize) -> Result<Vec<SearchHit>, String> {
    let mut stmt = conn
        .prepare(
            r#"
            SELECT f.note_id, f.title, snippet(notes_fts, 2, '', '', '…', 24) AS snip,
                   n.path
            FROM notes_fts f
            LEFT JOIN notes n ON n.note_id = f.note_id
            WHERE notes_fts MATCH ?1
              AND (n.deleted = 0 OR n.deleted IS NULL)
            ORDER BY bm25(notes_fts)
            LIMIT ?2
            "#,
        )
        .map_err(|e| format!("准备搜索语句失败: {e}"))?;

    let rows = stmt
        .query_map(params![fts_query(q), limit as i64], |row| {
            let title: String = row.get(1).unwrap_or_default();
            let snippet: String = row.get(2).unwrap_or_default();
            let path: String = row.get(3).unwrap_or_default();
            Ok((title, snippet, path))
        })
        .map_err(|e| format!("执行搜索失败: {e}"))?;

    let mut out = Vec::new();
    for r in rows {
        let (title, snippet, path) = r.map_err(|e| format!("读取搜索结果失败: {e}"))?;
        out.push(SearchHit {
            path,
            title,
            snippet,
        });
    }
    Ok(out)
}

fn search_like(conn: &Connection, q: &str, limit: usize) -> Result<Vec<SearchHit>, String> {
    // 短查询走 LIKE：覆盖中文 1~2 字等 trigram 无法命中的场景。
    // 只查标题与正文里确实含该子串的记录；正文需从 FTS 表取不到，改从 .md 读太重，
    // 这里退而求其次：LIKE 命中标题（notes_fts.title）为主，正文命中由后续 M1 增强。
    // 实际上 FTS 表存了 body，可直接 LIKE body。
    let like = format!("%{q}%");
    let mut stmt = conn
        .prepare(
            r#"
            SELECT f.note_id, f.title, f.body, n.path
            FROM notes_fts f
            LEFT JOIN notes n ON n.note_id = f.note_id
            WHERE (f.title LIKE ?1 OR f.body LIKE ?1)
              AND (n.deleted = 0 OR n.deleted IS NULL)
            LIMIT ?2
            "#,
        )
        .map_err(|e| format!("准备兜底搜索失败: {e}"))?;

    let rows = stmt
        .query_map(params![like, limit as i64], |row| {
            let title: String = row.get(1).unwrap_or_default();
            let body: String = row.get(2).unwrap_or_default();
            let path: String = row.get(3).unwrap_or_default();
            Ok((title, body, path))
        })
        .map_err(|e| format!("执行兜底搜索失败: {e}"))?;

    let mut out = Vec::new();
    for r in rows {
        let (title, body, path) = r.map_err(|e| format!("读取兜底搜索失败: {e}"))?;
        let snippet = snippet_around(&body, q, 24);
        out.push(SearchHit {
            path,
            title,
            snippet,
        });
    }
    Ok(out)
}

/// 从正文截取关键词附近的一小段（CJK 友好的简单 snippet）。
fn snippet_around(body: &str, q: &str, radius: usize) -> String {
    let Some(pos) = body.find(q) else {
        // 找不到（例如大小写差异），取开头一段
        let head: String = body.chars().take(radius).collect();
        return head;
    };
    let start = body[..pos].chars().count().saturating_sub(radius);
    let start_byte = body
        .char_indices()
        .nth(start)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let end = body[..pos].chars().count() + q.chars().count() + radius;
    let end_byte = body
        .char_indices()
        .nth(end)
        .map(|(i, _)| i)
        .unwrap_or(body.len());
    body[start_byte..end_byte].to_string()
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
            let root = crate::test_support::temp_root(&format!("store-{tag}"));
            Self { root }
        }
        fn root_str(&self) -> String {
            self.root.display().to_string()
        }
    }

    impl Drop for TempVault {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn seed(conn: &mut Connection, path: &str, title: &str, body: &str) -> String {
        let id = ensure_note(conn, path).unwrap();
        upsert_fts(conn, &id, title, body).unwrap();
        id
    }

    #[test]
    fn ensure_note_is_idempotent() {
        let t = TempVault::new("idempotent");
        let mut conn = open(&t.root_str()).unwrap();
        let id1 = ensure_note(&mut conn, "a.md").unwrap();
        let id2 = ensure_note(&mut conn, "a.md").unwrap();
        assert_eq!(id1, id2);
        assert_eq!(note_path(&conn, &id1).unwrap().as_deref(), Some("a.md"));
    }

    #[test]
    fn search_finds_cjk_by_trigram() {
        let t = TempVault::new("cjk");
        let mut conn = open(&t.root_str()).unwrap();
        seed(&mut conn, "a.md", "会议记录", "# 会议记录\n\n今天讨论了产品路线图");
        seed(&mut conn, "b.md", "购物清单", "# 购物清单\n\n牛奶 鸡蛋 面包");

        // 3 字查询走 trigram
        let hits = search(&conn, "产品路线", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "a.md");

        // 标题命中
        let hits = search(&conn, "会议记录", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "a.md");
    }

    /// FTS 命中时摘要要取自**正文**，不能取自标题。
    ///
    /// `snippet(notes_fts, 1, …)` 的第 1 列是 title，正文是第 2 列。取错列时
    /// 搜索结果每条摘要都等于标题，用户看不到关键词上下文，也没法判断该点哪条。
    #[test]
    fn search_snippet_comes_from_body_not_title() {
        let t = TempVault::new("snippet-col");
        let mut conn = open(&t.root_str()).unwrap();
        seed(
            &mut conn,
            "a.md",
            "周报",
            "# 周报\n\n上周用 harbor 部署了新的采集服务，回归通过",
        );

        let hits = search(&conn, "harbor", 10).unwrap();
        assert_eq!(hits.len(), 1);
        let snip = &hits[0].snippet;
        assert!(snip.contains("harbor"), "摘要里应有命中词，实际: {snip}");
        // 摘要必须来自正文：正文独有的词能出现，标题本身不该是整段摘要
        assert_ne!(snip.trim(), "周报", "摘要不该取成标题");
    }

    #[test]
    fn search_short_query_falls_back_to_like() {
        let t = TempVault::new("short");
        let mut conn = open(&t.root_str()).unwrap();
        seed(&mut conn, "a.md", "世界", "# 世界\n\n你好世界");
        seed(&mut conn, "b.md", "其他", "# 其他\n\n无关内容");

        // 2 字查询走 LIKE 兜底
        let hits = search(&conn, "世界", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "a.md");
    }

    #[test]
    fn search_excludes_deleted() {
        let t = TempVault::new("deleted");
        let mut conn = open(&t.root_str()).unwrap();
        let id = seed(&mut conn, "a.md", "待删除", "# 待删除\n\n秘密内容");
        mark_deleted(&conn, &id).unwrap();

        let hits = search(&conn, "秘密内容", 10).unwrap();
        assert!(hits.is_empty());
        assert!(is_deleted(&conn, &id).unwrap());
    }

    #[test]
    fn fts_query_escapes_quotes() {
        assert_eq!(fts_query("普通"), "\"普通\"");
        assert_eq!(fts_query("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn snippet_around_returns_context() {
        let body = "这是一段很长的正文，用来测试关键词定位，后面还有更多内容";
        let snip = snippet_around(body, "关键词", 10);
        assert!(snip.contains("关键词"));
    }

    #[test]
    fn bind_note_indexes_tags_and_links() {
        let t = TempVault::new("bind-tags");
        let mut conn = open(&t.root_str()).unwrap();

        bind_note(&mut conn, "a.md", "笔记A", "# 笔记A\n\n#工作 和 #学习\n见 [[笔记B]]").unwrap();
        bind_note(&mut conn, "b.md", "笔记B", "# 笔记B\n\n正文 #工作").unwrap();

        let cloud = tag_cloud(&conn).unwrap();
        let work = cloud.iter().find(|c| c.tag == "工作").unwrap();
        assert_eq!(work.count, 2);
        let study = cloud.iter().find(|c| c.tag == "学习").unwrap();
        assert_eq!(study.count, 1);

        // 反链：笔记B 被 笔记A 链接
        let backs = backlinks(&conn, "笔记b").unwrap();
        assert_eq!(backs.len(), 1);
        assert_eq!(backs[0].path, "a.md");
        assert_eq!(backs[0].raw, "笔记B");

        // 正向解析：[[笔记B]] 能找到 b.md
        assert_eq!(resolve_link(&conn, "笔记b").unwrap().as_deref(), Some("b.md"));
    }

    #[test]
    fn upsert_tags_replaces_previous() {
        let t = TempVault::new("tag-replace");
        let mut conn = open(&t.root_str()).unwrap();
        let id = bind_note(&mut conn, "a.md", "A", "# A\n\n#旧标签").unwrap();
        assert_eq!(tag_cloud(&conn).unwrap().len(), 1);

        // 改成新标签：旧索引应被清除
        bind_note(&mut conn, "a.md", "A", "# A\n\n#新标签").unwrap();
        let cloud = tag_cloud(&conn).unwrap();
        assert_eq!(cloud.len(), 1);
        assert_eq!(cloud[0].tag, "新标签");
        assert_eq!(note_id(&conn, "a.md").unwrap().as_deref(), Some(id.as_str()));
    }

    #[test]
    fn tag_cloud_excludes_deleted_notes() {
        let t = TempVault::new("tag-deleted");
        let mut conn = open(&t.root_str()).unwrap();
        let id = bind_note(&mut conn, "a.md", "A", "# A\n\n#孤立标签").unwrap();
        assert_eq!(tag_cloud(&conn).unwrap().len(), 1);

        mark_deleted(&conn, &id).unwrap();
        assert!(tag_cloud(&conn).unwrap().is_empty());
    }

    #[test]
    fn notes_by_tag_returns_note_list() {
        let t = TempVault::new("by-tag");
        let mut conn = open(&t.root_str()).unwrap();
        bind_note(&mut conn, "a.md", "甲", "# 甲\n\n#共用").unwrap();
        bind_note(&mut conn, "b.md", "乙", "# 乙\n\n#共用 和 #独占").unwrap();

        let hits = notes_by_tag(&conn, "共用").unwrap();
        assert_eq!(hits.len(), 2);
        let hits = notes_by_tag(&conn, "独占").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "b.md");
    }

    #[test]
    fn bind_note_cached_skips_rebuild_when_fingerprint_matches() {
        let t = TempVault::new("cached-skip");
        let mut conn = open(&t.root_str()).unwrap();

        let (id, rebuilt) =
            bind_note_cached(&mut conn, "a.md", "A", "# A\n\n#工作", Some("100-1")).unwrap();
        assert!(rebuilt, "首次必须重建");
        assert_eq!(note_source_fp(&conn, &id).unwrap().as_deref(), Some("100-1"));
        assert_eq!(tag_cloud(&conn).unwrap()[0].tag, "工作");

        // 同一指纹再来一次：跳过重建，返回 rebuilt=false
        let (id2, rebuilt) = bind_note_cached(&mut conn, "a.md", "A", "# A\n\n#工作", Some("100-1"))
            .unwrap();
        assert!(!rebuilt, "指纹未变必须跳过重建");
        assert_eq!(id, id2);
    }

    #[test]
    fn bind_note_cached_rebuilds_when_content_changed() {
        let t = TempVault::new("cached-rebuild");
        let mut conn = open(&t.root_str()).unwrap();
        bind_note_cached(&mut conn, "a.md", "A", "# A\n\n#工作", Some("100-1")).unwrap();

        let (_, rebuilt) =
            bind_note_cached(&mut conn, "a.md", "A", "# A\n\n#学习", Some("200-2")).unwrap();
        assert!(rebuilt, "指纹变了必须重建");

        // 旧标签必须已被替换，而不是叠加
        let cloud = tag_cloud(&conn).unwrap();
        assert!(!cloud.iter().any(|c| c.tag == "工作"), "旧标签应被清除");
        assert!(cloud.iter().any(|c| c.tag == "学习"));
    }

    #[test]
    fn bind_note_cached_without_fingerprint_always_rebuilds() {
        let t = TempVault::new("cached-nofp");
        let mut conn = open(&t.root_str()).unwrap();
        bind_note_cached(&mut conn, "a.md", "A", "# A\n\n正文", None).unwrap();
        let (_, rebuilt) = bind_note_cached(&mut conn, "a.md", "A", "# A\n\n正文", None).unwrap();
        assert!(rebuilt, "没有指纹时必须无条件重建，语义与旧 bind_note 一致");
    }

    #[test]
    fn note_index_state_exposes_path_id_and_fingerprint() {
        let t = TempVault::new("index-state");
        let mut conn = open(&t.root_str()).unwrap();
        let id = bind_note_cached(&mut conn, "a.md", "A", "# A", Some("7-7"))
            .unwrap()
            .0;

        let state = note_index_state(&conn).unwrap();
        assert_eq!(state.len(), 1);
        assert_eq!(state[0].0, "a.md");
        assert_eq!(state[0].1, id);
        assert_eq!(state[0].2.as_deref(), Some("7-7"));
    }

    #[test]
    fn note_meta_index_returns_cached_title() {
        let t = TempVault::new("meta-index");
        let mut conn = open(&t.root_str()).unwrap();
        bind_note_cached(&mut conn, "a.md", "标题甲", "# 标题甲", Some("1-1")).unwrap();

        let rows = note_meta_index(&conn).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "a.md");
        assert_eq!(rows[0].2.as_deref(), Some("1-1"));
        assert_eq!(rows[0].3, "标题甲");
    }
}
