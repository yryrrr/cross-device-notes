import { useCallback, useEffect, useState } from "react";

/** 标签聚合项（后端 store::TagCount） */
export interface TagCount {
  tag: string;
  count: number;
}

/** 回收站条目（后端 vault::TrashEntry） */
export interface TrashEntry {
  path: string;
  title: string;
  deleted_at: number;
}

/** 反链条目（后端 store::Backlink） */
export interface Backlink {
  path: string;
  title: string;
  raw: string;
}

/** 标签筛选结果 / 搜索命中（后端 store::SearchHit） */
export interface NoteHit {
  path: string;
  title: string;
  snippet: string;
}

/** 附件条目（后端 attachments::AttachmentInfo） */
export interface AttachmentInfo {
  name: string;
  rel_path: string;
  cid: string | null;
  size: number;
  image: boolean;
}

export type PanelTab = "tags" | "backlinks" | "attachments" | "trash";

interface SidePanelProps {
  open: boolean;
  tab: PanelTab;
  currentPath: string | null;
  onTabChange: (tab: PanelTab) => void;
  onClose: () => void;
  onLoadTags: () => Promise<TagCount[]>;
  onLoadByTag: (tag: string) => Promise<NoteHit[]>;
  onLoadBacklinks: (path: string) => Promise<Backlink[]>;
  onLoadAttachments: () => Promise<AttachmentInfo[]>;
  onNormalizeAttachments: () => Promise<number>;
  onInsertAttachment: (relPath: string, name: string) => void;
  onLoadOrphans: () => Promise<AttachmentInfo[]>;
  onDeleteOrphan: (name: string) => Promise<unknown>;
  onLoadTrash: () => Promise<TrashEntry[]>;
  onRestore: (path: string) => Promise<unknown>;
  onOpenNote: (path: string) => void;
  onNotesChanged: () => void;
}

/** 人类可读的字节数 */
function fmtSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function fmtDate(unix: number): string {  if (!unix) return "";
  const d = new Date(unix * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(
    d.getHours()
  )}:${pad(d.getMinutes())}`;
}

/**
 * R8 / 回收站 的统一侧面板。
 *
 * 三个标签页共用一次挂载，切换标签不丢滚动位置：
 * - 标签：全库 `#tag` 聚合（含篇数），点标签列出该标签下的笔记
 * - 反链：当前笔记被哪些笔记用 `[[...]]` 引用
 * - 回收站：软删除的笔记，可一键还原（R1 墓碑 + 本地回收站）
 */
export default function SidePanel({
  open,
  tab,
  currentPath,
  onTabChange,
  onClose,
  onLoadTags,
  onLoadByTag,
  onLoadBacklinks,
  onLoadAttachments,
  onNormalizeAttachments,
  onInsertAttachment,
  onLoadOrphans,
  onDeleteOrphan,
  onLoadTrash,
  onRestore,
  onOpenNote,
  onNotesChanged,
}: SidePanelProps) {
  const [tags, setTags] = useState<TagCount[]>([]);
  const [activeTag, setActiveTag] = useState<string | null>(null);
  const [tagNotes, setTagNotes] = useState<NoteHit[]>([]);
  const [backlinks, setBacklinks] = useState<Backlink[]>([]);
  const [attachments, setAttachments] = useState<AttachmentInfo[]>([]);
  const [orphans, setOrphans] = useState<AttachmentInfo[]>([]);
  const [trash, setTrash] = useState<TrashEntry[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  const reloadTags = useCallback(async () => {
    try {
      setTags(await onLoadTags());
    } catch (e) {
      setError(String(e));
    }
  }, [onLoadTags]);

  const reloadBacklinks = useCallback(async () => {
    if (!currentPath) {
      setBacklinks([]);
      return;
    }
    try {
      setBacklinks(await onLoadBacklinks(currentPath));
    } catch (e) {
      setError(String(e));
    }
  }, [currentPath, onLoadBacklinks]);

  const reloadTrash = useCallback(async () => {
    try {
      setTrash(await onLoadTrash());
    } catch (e) {
      setError(String(e));
    }
  }, [onLoadTrash]);

  const reloadAttachments = useCallback(async () => {
    try {
      setAttachments(await onLoadAttachments());
    } catch (e) {
      setError(String(e));
    }
  }, [onLoadAttachments]);

  // 把手工拷进 attachments/ 的文件改成内容寻址名，之后才会参与同步
  const normalizeAttachments = useCallback(async () => {
    setBusy(true);
    try {
      const n = await onNormalizeAttachments();
      await reloadAttachments();
      setNotice(n === 0 ? "所有附件名都已规范化" : `已规范化 ${n} 个附件`);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [onNormalizeAttachments, reloadAttachments]);

  // 孤儿扫描要把全库正文读一遍，只在用户点按钮时做，切标签不自动跑
  const scanOrphans = useCallback(async () => {
    setBusy(true);
    try {
      const found = await onLoadOrphans();
      setOrphans(found);
      setNotice(
        found.length === 0
          ? "没有孤儿附件，所有附件都能在某篇正文里找到引用"
          : `发现 ${found.length} 个没有被任何笔记引用的附件`
      );
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [onLoadOrphans]);

  const deleteOrphan = useCallback(
    async (name: string) => {
      if (!window.confirm(`确定删除这个没被引用的附件？\n\n${name}`)) return;
      setBusy(true);
      try {
        await onDeleteOrphan(name);
        setOrphans((prev) => prev.filter((a) => a.name !== name));
        await reloadAttachments();
        setNotice("已删除 1 个孤儿附件");
        setError("");
      } catch (e) {
        setError(String(e));
      } finally {
        setBusy(false);
      }
    },
    [onDeleteOrphan, reloadAttachments]
  );

  // 切到哪个标签就加载哪个（避免一次拉全部）
  useEffect(() => {
    if (!open) return;
    setError("");
    if (tab === "tags") {
      reloadTags();
      if (activeTag) {
        onLoadByTag(activeTag)
          .then(setTagNotes)
          .catch((e) => setError(String(e)));
      }
    } else if (tab === "backlinks") {
      reloadBacklinks();
    } else if (tab === "attachments") {
      reloadAttachments();
      setOrphans([]);
      setNotice("");
    } else {
      reloadTrash();
    }
    // 依赖 activeTag：点标签后重新拉列表
  }, [open, tab, activeTag, currentPath, reloadTags, reloadBacklinks, reloadAttachments, reloadTrash, onLoadByTag]);

  const pickTag = useCallback((tag: string) => {
    setActiveTag(tag);
    setTagNotes([]);
  }, []);

  const doRestore = useCallback(
    async (entry: TrashEntry) => {
      setBusy(true);
      try {
        await onRestore(entry.path);
        await reloadTrash();
        onNotesChanged();
        setError("");
      } catch (e) {
        setError(String(e));
      } finally {
        setBusy(false);
      }
    },
    [onRestore, reloadTrash, onNotesChanged]
  );

  if (!open) return null;

  return (
    <aside className="side-panel">
      <div className="side-panel-head">
        <div className="side-panel-tabs">
          <button
            className={tab === "tags" ? "tab active" : "tab"}
            onClick={() => onTabChange("tags")}
          >
            标签
          </button>
          <button
            className={tab === "backlinks" ? "tab active" : "tab"}
            onClick={() => onTabChange("backlinks")}
          >
            反链
          </button>
          <button
            className={tab === "attachments" ? "tab active" : "tab"}
            onClick={() => onTabChange("attachments")}
          >
            附件
          </button>
          <button
            className={tab === "trash" ? "tab active" : "tab"}
            onClick={() => onTabChange("trash")}
          >
            回收站
          </button>
        </div>
        <button className="ghost-btn" onClick={onClose}>
          关闭
        </button>
      </div>

      <div className="side-panel-body">
        {tab === "tags" && (
          <>
            {tags.length === 0 ? (
              <p className="side-empty">
                还没有标签。在正文里写 <code>#标签</code> 即可自动收录。
              </p>
            ) : (
              <div className="tag-cloud">
                {tags.map((t) => (
                  <button
                    key={t.tag}
                    className={activeTag === t.tag ? "tag-chip active" : "tag-chip"}
                    onClick={() => pickTag(t.tag)}
                    title={`${t.count} 篇笔记`}
                  >
                    #{t.tag}
                    <span className="tag-count">{t.count}</span>
                  </button>
                ))}
              </div>
            )}

            {activeTag && (
              <div className="tag-result">
                <div className="tag-result-head">
                  <span>#{activeTag}</span>
                  <button className="ghost-btn" onClick={() => setActiveTag(null)}>
                    清除
                  </button>
                </div>
                {tagNotes.length === 0 ? (
                  <p className="side-empty">该标签下暂无笔记</p>
                ) : (
                  <ul className="side-list">
                    {tagNotes.map((n) => (
                      <li
                        key={n.path}
                        className={n.path === currentPath ? "active" : ""}
                        onClick={() => openAndClose(n.path)}
                      >
                        <span className="side-item-title">{n.title}</span>
                        <span className="side-item-sub">{n.path}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            )}
          </>
        )}

        {tab === "backlinks" && (
          <>
            {!currentPath ? (
              <p className="side-empty">先打开一篇笔记，再查看它的反链。</p>
            ) : backlinks.length === 0 ? (
              <p className="side-empty">
                暂无其他笔记引用本文。在别处写 <code>[[{currentPath.replace(/\.md$/i, "")}]]</code>{" "}
                即可建立双链。
              </p>
            ) : (
              <ul className="side-list">
                {backlinks.map((b) => (
                  <li key={`${b.path}:${b.raw}`} onClick={() => openAndClose(b.path)}>
                    <span className="side-item-title">{b.title}</span>
                    <span className="side-item-sub">引用：[[{b.raw}]]</span>
                  </li>
                ))}
              </ul>
            )}
          </>
        )}

        {tab === "attachments" && (
          <>
            <div className="attach-head">
              <span>{attachments.length} 个附件</span>
              <button className="ghost-btn" disabled={busy} onClick={normalizeAttachments}>
                规范化
              </button>
              <button className="ghost-btn" disabled={busy} onClick={scanOrphans}>
                扫描孤儿
              </button>
            </div>
            {notice && <p className="side-notice">{notice}</p>}
            {orphans.length > 0 && (
              <ul className="side-list attach-list orphan-list">
                {orphans.map((a) => (
                  <li key={`orphan-${a.name}`}>
                    <span className="side-item-title">{a.name}</span>
                    <span className="side-item-sub">
                      {fmtSize(a.size)} · 没有任何笔记引用
                    </span>
                    <button
                      className="ghost-btn restore-btn"
                      disabled={busy}
                      onClick={() => deleteOrphan(a.name)}
                      title="从 attachments/ 中删除这个文件"
                    >
                      删除
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {attachments.length === 0 ? (
              <p className="side-empty">
                还没有附件。把图片直接粘贴或拖进正文即可自动导入。
              </p>
            ) : (
              <ul className="side-list attach-list">
                {attachments.map((a) => (
                  <li key={a.name}>
                    <span className="side-item-title">{a.name}</span>
                    <span className="side-item-sub">
                      {fmtSize(a.size)}
                      {a.cid ? "" : " · 未规范化（不参与同步）"}
                    </span>
                    <button
                      className="ghost-btn restore-btn"
                      onClick={() => onInsertAttachment(a.rel_path, a.name)}
                      title="在当前笔记光标处插入引用"
                    >
                      插入
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </>
        )}

        {tab === "trash" && (
          <>
            {trash.length === 0 ? (
              <p className="side-empty">回收站是空的。</p>
            ) : (
              <ul className="side-list">
                {trash.map((t) => (
                  <li key={t.path}>
                    <span className="side-item-title">{t.title}</span>
                    <span className="side-item-sub">删除于 {fmtDate(t.deleted_at)}</span>
                    <button
                      className="ghost-btn restore-btn"
                      disabled={busy}
                      onClick={() => doRestore(t)}
                    >
                      还原
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </>
        )}

        {error && <p className="error-text side-error">{error}</p>}
      </div>
    </aside>
  );

  function openAndClose(path: string) {
    onOpenNote(path);
  }
}
