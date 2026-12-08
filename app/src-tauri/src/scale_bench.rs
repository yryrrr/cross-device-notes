//! 万级规模基准（M5）。
//!
//! 需求里有两条从未被验证过的硬指标：
//! - R7：万级笔记量级下搜索亚秒级
//! - R1：同步的代价应随改动量增长，而不是随库大小增长
//!
//! 这个模块把它们变成可重复执行的测量：生成 `SCALE` 篇中文笔记，跑
//! 建库索引 / 全量搜索 / 首次同步 / 二次同步，打印耗时。
//!
//! 默认被 `#[ignore]` 跳过（跑一次要几十秒并占用几百 MB 临时空间），需要时：
//!
//! ```text
//! cargo test --lib scale_bench -- --ignored --nocapture --test-threads=1
//! ```
//!
//! 参与计时的数字会写进 `docs/开发计划.md` §18，改动性能相关代码后应重跑。

#![cfg(test)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// 基准规模。需求说的是「万级」，取一万整。
const SCALE: usize = 10_000;

/// 每篇正文的目标字数（中文重新计数不影响结论，这里按字符数控制）。
const BODY_CHARS: usize = 320;

struct BenchVault {
    root: PathBuf,
    remote: PathBuf,
}

impl BenchVault {
    fn new(tag: &str) -> Self {
        // 走 test_support：%TEMP% 不可写时自动退到 target/test-tmp
        let base = crate::test_support::temp_root(&format!("bench-{tag}"));
        let root = base.join("vault");
        let remote = base.join("remote");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&remote).unwrap();
        Self { root, remote }
    }
    fn root_str(&self) -> String {
        self.root.display().to_string()
    }
}

impl Drop for BenchVault {
    fn drop(&mut self) {
        // 一万篇笔记的临时库不小，测完立刻清掉
        if let Some(base) = self.root.parent() {
            let _ = std::fs::remove_dir_all(base);
        }
    }
}

/// 造一批「看起来像真笔记」的中文正文：带标题、列表、常见词与唯一编号。
///
/// 唯一编号（`编号 000123`）保证每篇都有可区分的内容，同时高频词（项目/会议/方案…）
/// 让搜索返回结果是「万级命中里取前 N 条」这种最坏形态，而不是空结果。
fn note_body(i: usize) -> String {
    let topics = ["项目", "会议", "方案", "接口", "设计", "复盘", "排期", "风险"];
    let topic = topics[i % topics.len()];
    let mut s = String::with_capacity(BODY_CHARS * 3 + 64);
    s.push_str(&format!("# {topic}笔记 编号{i:06}\n\n"));
    s.push_str("## 背景\n\n");
    s.push_str(&format!(
        "这是第 {i} 篇用于规模验证的{topic}记录，正文里刻意混入多个高频词，\
         让全文检索在万级命中下仍要排序取前若干条。\n\n"
    ));
    s.push_str("## 要点\n\n");
    for k in 0..4 {
        s.push_str(&format!(
            "- 第 {k} 条要点：{topic}的进度、成本与排期需要一起看，避免只盯单一维度。\n"
        ));
    }
    s.push_str("\n## 结论\n\n");
    s.push_str(&format!("{topic}相关的工作按周复盘，编号{i:06}。\n"));
    s
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// 跑一组搜索，返回 (p50, p95, 总耗时)。查询词覆盖中文短词、长词与三字以上短语。
fn search_bench(conn: &rusqlite::Connection, rounds: usize) -> (f64, f64, Duration) {
    let queries = [
        "项目", "会议", "方案", "接口设计", "复盘", "排期风险", "成本", "进度",
        "编号000123", "规模验证",
    ];
    let mut samples = Vec::with_capacity(rounds * queries.len());
    let started = Instant::now();
    for r in 0..rounds {
        let q = queries[r % queries.len()];
        let t = Instant::now();
        let hits = crate::store::search(conn, q, 20).unwrap();
        samples.push(ms(t.elapsed()));
        // 防止优化器把结果当死代码（同时能看出查询确实有命中）
        if hits.is_empty() && r == 0 {
            eprintln!("警告：查询「{q}」无命中，基准形态可能失真");
        }
    }
    let total = started.elapsed();
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = samples[samples.len() / 2];
    let p95 = samples[(samples.len() * 95) / 100];
    (p50, p95, total)
}

/// 万级规模全流程基准：建库索引 / 搜索 / 首次同步 / 二次同步。
#[test]
#[ignore = "万级规模基准，需手动运行：cargo test --lib scale_bench -- --ignored --nocapture --test-threads=1"]
fn scale_bench_ten_thousand_notes() {
    let t = BenchVault::new("scale");
    let root = t.root_str();
    crate::vault::create_vault(&root).unwrap();

    // ---- 1. 造数据（不计入性能结论，但要报出来，方便判断是否跑在慢盘上）----
    let gen_start = Instant::now();
    for i in 0..SCALE {
        let dir = if i % 50 == 0 {
            Some(t.root.join(format!("批次{:02}", i % 100)))
        } else {
            None
        };
        let rel = match dir {
            Some(d) => {
                std::fs::create_dir_all(&d).unwrap();
                format!(
                    "{}/笔记{i:06}.md",
                    d.file_name().unwrap().to_string_lossy()
                )
            }
            None => format!("笔记{i:06}.md"),
        };
        crate::vault::write_note(&root, &rel, &note_body(i)).unwrap();
    }
    println!(
        "[生成] {SCALE} 篇（每篇约 {BODY_CHARS} 字）：{:.0} ms",
        ms(gen_start.elapsed())
    );

    // ---- 2. 建立索引 + CRDT 首轮（等价于「打开一个装满 .md 的文件夹」）----
    let idx_start = Instant::now();
    let mut conn = crate::store::open(&root).unwrap();
    let mut rebuilt = 0usize;
    let scan = crate::vault::scan_notes(&root).unwrap();
    crate::store::bulk(&mut conn, |conn| {
        for meta in &scan {
            let body = crate::vault::read_note(&root, &meta.path)?;
            let title = crate::vault::extract_title(&body, &meta.path);
            let (_, did) = crate::store::bind_note_cached(
                conn,
                &meta.path,
                &title,
                &body,
                meta.src_fp.as_deref(),
            )?;
            if did {
                rebuilt += 1;
            }
        }
        Ok(())
    })
    .unwrap();
    let idx_elapsed = idx_start.elapsed();
    println!(
        "[索引] 首次全量建索引（{rebuilt} 篇重建）：{:.0} ms，平均 {:.2} ms/篇",
        ms(idx_elapsed),
        ms(idx_elapsed) / SCALE as f64
    );

    // ---- 3. 再扫一遍：此时指纹全部命中，应几乎不读正文 ----
    let rescan_start = Instant::now();
    let mut re2 = 0usize;
    let scan = crate::vault::scan_notes(&root).unwrap();
    crate::store::bulk(&mut conn, |conn| {
        for meta in &scan {
            let body = crate::vault::read_note(&root, &meta.path)?;
            let title = crate::vault::extract_title(&body, &meta.path);
            let (_, did) = crate::store::bind_note_cached(
                conn,
                &meta.path,
                &title,
                &body,
                meta.src_fp.as_deref(),
            )?;
            if did {
                re2 += 1;
            }
        }
        Ok(())
    })
    .unwrap();
    println!(
        "[索引] 二次扫描（应 0 篇重建，实际 {re2}）：{:.0} ms",
        ms(rescan_start.elapsed())
    );
    assert_eq!(re2, 0, "指纹命中时不应重建任何笔记的索引");

    // ---- 4. 搜索延迟（R7 的核心指标）----
    let (p50, p95, total) = search_bench(&conn, 40);
    println!("[搜索] 400 次查询：p50 {p50:.1} ms，p95 {p95:.1} ms，总计 {:.0} ms", ms(total));
    assert!(p95 < 1000.0, "R7 要求万级库搜索亚秒级，实测 p95 {p95:.1} ms");

    // ---- 5. 首次同步（全量上传）----
    let remote = crate::webdav::LocalDirRemote::new(&t.remote);
    let first_start = Instant::now();
    let first = crate::webdav::sync_with_remote(&root, &remote).unwrap();
    let first_elapsed = first_start.elapsed();
    println!(
        "[同步] 首次全量：{:.0} ms（上传 {}，重建索引 {}，探测 {}）",
        ms(first_elapsed),
        first.uploaded,
        first.reindexed,
        first.probed
    );

    // ---- 6. 二次同步（无改动，这就是「打开应用随手同步一下」的代价）----
    // 跑两轮取第二轮的耗时：第一轮可能还要补写 sync-state 文件，属一次性开销。
    let mut second_reports = Vec::new();
    let mut second_elapsed = Duration::ZERO;
    for _ in 0..2 {
        let start = Instant::now();
        let r = crate::webdav::sync_with_remote(&root, &remote).unwrap();
        second_elapsed = start.elapsed();
        second_reports.push(r);
    }
    let second = second_reports.pop().expect("至少跑了一轮");
    println!(
        "[同步] 二次无改动：{:.0} ms（上传 {}，合并 {}，未变 {}，探测 {}，重建索引 {}）",
        ms(second_elapsed),
        second.uploaded,
        second.merged,
        second.unchanged,
        second.probed,
        second.reindexed
    );

    // ---- 7. 结论断言 ----
    assert_eq!(second.probed, 0, "无改动时不应下载任何快照");
    assert_eq!(second.reindexed, 0, "无改动时不应重建任何索引");
    assert!(
        second_elapsed.as_secs_f64() < 5.0,
        "二次同步应远快于首次，实测 {:.0} ms",
        ms(second_elapsed)
    );
    assert!(
        second_elapsed < first_elapsed / 5,
        "二次同步（{:.0} ms）应比首次（{:.0} ms）快一个量级",
        ms(second_elapsed),
        ms(first_elapsed)
    );

    let total_size: u64 = std::fs::read_dir(t.root.join(".note-app"))
        .map(|d| {
            d.filter_map(|e| e.ok())
                .filter_map(|e| e.metadata().ok())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0);
    println!(
        "[体积] 一万篇的 .note-app 侧车目录（索引 + CRDT）：{:.1} MB",
        total_size as f64 / 1_048_576.0
    );
}
