import { useCallback, useEffect, useRef, useState } from "react";

/** 与后端 history::SnapshotMeta 对应 */
export interface SnapshotMeta {
  id: string;
  seq: number;
  hash: string;
  created_at: number;
  size: number;
  milestone: boolean;
  label: string | null;
  /** R9：该快照正文以密文存储（需解锁后才能预览） */
  encrypted?: boolean;
}

interface HistoryPanelProps {
  /** 当前打开笔记的相对路径 */
  path: string;
  /** 调用后端：列出快照 */
  onList: (path: string) => Promise<SnapshotMeta[]>;
  /** 调用后端：读取快照正文（预览） */
  onRead: (path: string, snapshotId: string) => Promise<string>;
  /** 调用后端：恢复快照 */
  onRestore: (path: string, snapshotId: string) => Promise<string>;
  /** 调用后端：标记里程碑 */
  onMark: (path: string, snapshotId: string, label: string) => Promise<SnapshotMeta>;
  /** 调用后端：手动为当前正文拍一张快照（M14）；内容未变时返回 null */
  onSnap: (path: string, label?: string) => Promise<SnapshotMeta | null>;
  /** 恢复成功后通知上层（需要刷新编辑器内容） */
  onRestored: (content: string) => void;
  onClose: () => void;
}

function fmtTime(unix: number): string {
  if (!unix) return "";
  const d = new Date(unix * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(
    d.getHours()
  )}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function fmtSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  return `${(bytes / 1024).toFixed(1)} KB`;
}

/**
 * R5 版本历史面板。
 * 列出当前笔记的历史快照，可预览、恢复（恢复本身可撤销）、标记里程碑。
 */
export default function HistoryPanel({
  path,
  onList,
  onRead,
  onRestore,
  onMark,
  onSnap,
  onRestored,
  onClose,
}: HistoryPanelProps) {
  const [snapshots, setSnapshots] = useState<SnapshotMeta[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [preview, setPreview] = useState<{ meta: SnapshotMeta; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const mounted = useRef(true);

  const reload = useCallback(async () => {
    setLoading(true);
    try {
      const list = await onList(path);
      if (mounted.current) {
        setSnapshots(list);
        setError("");
      }
    } catch (e) {
      if (mounted.current) setError(String(e));
    } finally {
      if (mounted.current) setLoading(false);
    }
  }, [path, onList]);

  useEffect(() => {
    mounted.current = true;
    reload();
    return () => {
      mounted.current = false;
    };
  }, [reload]);

  const openPreview = useCallback(
    async (meta: SnapshotMeta) => {
      try {
        const text = await onRead(path, meta.id);
        setPreview({ meta, text });
      } catch (e) {
        setError(String(e));
      }
    },
    [path, onRead]
  );

  const doRestore = useCallback(
    async (meta: SnapshotMeta) => {
      if (
        !window.confirm(
          `恢复到 ${fmtTime(meta.created_at)} 的版本？\n\n当前内容会先自动存为一份快照，可再恢复回来。`
        )
      ) {
        return;
      }
      setBusy(true);
      try {
        const restored = await onRestore(path, meta.id);
        onRestored(restored);
        setPreview(null);
        await reload();
      } catch (e) {
        setError(String(e));
      } finally {
        setBusy(false);
      }
    },
    [path, onRestore, onRestored, reload]
  );

  const doMark = useCallback(
    async (meta: SnapshotMeta) => {
      const label = window.prompt("给这个版本起个名字（里程碑不会被自动清理）：", "");
      if (!label) return;
      try {
        await onMark(path, meta.id, label);
        await reload();
      } catch (e) {
        setError(String(e));
      }
    },
    [path, onMark, reload]
  );

  // M14：手动拍快照。名字可留空（留空就是一条普通时间点）。
  const doSnap = useCallback(async () => {
    const label = window.prompt(
      "为当前内容创建一个快照。\\n可填个名字方便以后认出来（留空则只记时间点）：",
      ""
    );
    if (label === null) return; // 用户取消
    setBusy(true);
    try {
      const meta = await onSnap(path, label);
      if (meta) {
        setError("");
        await reload();
        // 新快照直接选中预览，用户马上能看到存下来的内容
        const text = await onRead(path, meta.id);
        setPreview({ meta, text });
      } else {
        setError("内容与上一个快照完全相同，未重复创建。");
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [path, onSnap, onRead, reload]);

  return (
    <div className="history-panel-backdrop" onClick={onClose}>
      <div className="history-panel" onClick={(e) => e.stopPropagation()}>
        <div className="history-head">
          <span>版本历史</span>
          <div className="history-head-actions">
            <button className="primary-btn" onClick={doSnap} disabled={busy}>
              拍快照
            </button>
            <button className="ghost-btn" onClick={onClose}>
              关闭
            </button>
          </div>
        </div>

        {error && <p className="error-text">{error}</p>}

        <div className="history-body">
          <ul className="history-list">
            {loading && <li className="empty">加载中…</li>}
            {!loading && snapshots.length === 0 && (
              <li className="empty">
                还没有任何快照。
                <br />
                点右上角「拍快照」把当前内容存成一个时间点，之后可随时切回来。
              </li>
            )}
            {snapshots.map((s) => (
              <li
                key={s.id}
                className={preview?.meta.id === s.id ? "active" : ""}
                onClick={() => openPreview(s)}
              >
                <div className="history-line">
                  <span className="history-time">{fmtTime(s.created_at)}</span>
                  {s.milestone && <span className="history-badge">里程碑</span>}
                  {s.encrypted && <span className="history-badge history-badge-lock">加密</span>}
                </div>
                {s.label && <span className="history-label">{s.label}</span>}
                <span className="history-size">{fmtSize(s.size)}</span>
              </li>
            ))}
          </ul>

          <div className="history-preview">
            {preview ? (
              <>
                <div className="history-preview-head">
                  <span>{fmtTime(preview.meta.created_at)}</span>
                  <div className="history-actions">
                    <button
                      className="ghost-btn"
                      onClick={() => doMark(preview.meta)}
                      disabled={busy || preview.meta.milestone}
                    >
                      {preview.meta.milestone ? "已命名" : "命名为里程碑"}
                    </button>
                    <button
                      className="primary-btn"
                      onClick={() => doRestore(preview.meta)}
                      disabled={busy}
                    >
                      恢复此版本
                    </button>
                  </div>
                </div>
                <pre className="history-text">{preview.text}</pre>
              </>
            ) : (
              <div className="history-empty">点击左侧版本预览内容</div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
