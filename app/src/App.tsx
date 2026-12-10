import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { listen } from "@tauri-apps/api/event";
import MarkdownEditor, { type MarkdownEditorHandle } from "./components/MarkdownEditor";
import HistoryPanel, { type SnapshotMeta } from "./components/HistoryPanel";
import CaptureOverlay from "./components/CaptureOverlay";
import SavePrompt, { type SaveChoice } from "./components/SavePrompt";
import SidePanel, { type PanelTab, type AttachmentInfo } from "./components/SidePanel";
import { FormatToolbar } from "./components/FormatToolbar";
import { FormatContextMenu, type ContextMenuState } from "./components/FormatContextMenu";
import { OutlinePanel } from "./components/OutlinePanel";
import { extractHeadings } from "./components/outline";
import { THEMES, loadTheme, saveTheme } from "./themes";
import { LanPanel } from "./components/LanPanel";
import { ThemeMenu } from "./components/ThemeMenu";
import { HeaderMenu, type HeaderAction } from "./components/HeaderMenu";
import { relFromNote } from "./lib/paths";
import {
  hasNativeBridge,
  installNativeBridge,
  pushBackHandler,
  saveFileWithPicker,
  shareFile,
} from "./lib/bridge";
import "./themes.css";
import "./App.css";

interface VaultConfig {
  vault_id: string;
  root: string;
  created_at: number;
  device_id: string;
  e2ee_enabled: boolean;
  /** 侧车目录不在库内时（库目录不可写，已自动回退）记录实际位置 */
  sidecar?: string | null;
  /** 库目录只读（能打开、能搜索、但保存会失败） */
  read_only?: boolean;
  /** 只读的具体原因（系统报错原文） */
  read_only_reason?: string | null;
}

interface NoteMeta {
  path: string;
  title: string;
  modified_at: number;
}

interface SearchHit {
  path: string;
  title: string;
  snippet: string;
}

interface SyncReport {
  adopted: number;
  merged: number;
  uploaded: number;
  unchanged: number;
  encrypted: boolean;
  /** M4：从远端补下来的附件数 */
  attachments_pulled: number;
  /** M4：上传到远端的附件数 */
  attachments_pushed: number;
  /** M4：文件名不含内容哈希、因而跳过同步的附件数 */
  attachments_skipped: number;
}

/** 附件导入结果（后端 attachments::Imported） */
interface ImportedAttachment {
  name: string;
  rel_path: string;
  markdown: string;
  cid: string;
  size: number;
  deduped: boolean;
}

interface TagCount {
  tag: string;
  count: number;
}

interface Backlink {
  path: string;
  title: string;
  raw: string;
}

interface TrashEntry {
  path: string;
  title: string;
  deleted_at: number;
}

interface NoteHit {
  path: string;
  title: string;
  snippet: string;
}

interface E2eeStatus {
  enabled: boolean;
  hasSalt: boolean;
  /** R9：版本历史是否已用口令解锁（密钥仅在内存） */
  historyUnlocked?: boolean;
  /** 开启/解锁过程中的非致命提示 */
  warning?: string | null;
}

interface HistoryLockStatus {
  e2ee: boolean;
  unlocked: boolean;
}
interface CaptureResult {
  path: string;
  line: number;
}

/**
 * 把 File 读成 base64（不含 `data:` 前缀）。
 *
 * 为什么不用 `readAsArrayBuffer` 后交给 Tauri：命令参数走 JSON，
 * 数字数组的体积是原始字节的 3.5 倍左右，base64 只多 34%。
 */
function readFileAsBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error ?? new Error("读取文件失败"));
    reader.onload = () => {
      const result = String(reader.result ?? "");
      const comma = result.indexOf(",");
      resolve(comma >= 0 ? result.slice(comma + 1) : result);
    };
    reader.readAsDataURL(file);
  });
}

function fmtTime(unix: number): string {
  if (!unix) return "";
  const d = new Date(unix * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  const now = new Date();
  const sameDay =
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate();
  // 今天只显示时分：列表里最常见的还是今天改过的笔记，年月日是噪音
  if (sameDay) return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  if (d.getFullYear() === now.getFullYear()) {
    return `${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
  }
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** 正文字号缩放的上下限：后端也 clamp 同一个区间，两边别不一致 */
function clampScale(v: number): number {
  return Math.min(1.6, Math.max(0.8, Math.round(v * 10) / 10));
}

/** 笔记列表的分组键：按修改时间粗分，比纯字母序更符合「找刚写的那篇」 */
type TimeBucket = "today" | "yesterday" | "week" | "earlier";

const BUCKET_LABELS: Record<TimeBucket, string> = {
  today: "今天",
  yesterday: "昨天",
  week: "本周",
  earlier: "更早",
};

function bucketOf(unix: number): TimeBucket {
  if (!unix) return "earlier";
  const now = new Date();
  const startOfToday = new Date(
    now.getFullYear(),
    now.getMonth(),
    now.getDate(),
  ).getTime();
  const t = unix * 1000;
  if (t >= startOfToday) return "today";
  if (t >= startOfToday - 86400_000) return "yesterday";
  if (t >= startOfToday - 6 * 86400_000) return "week";
  return "earlier";
}

/**
 * 把笔记按时间分组，组内按修改时间倒序。
 *
 * 服务端 `list_notes` 已经是按路径排的（稳定但不好找），这里只重排前端这一份，
 * 不动后端顺序——侧栏大纲、搜索等其它地方依赖路径序。
 */
function groupNotes(notes: NoteMeta[]): Array<{ key: TimeBucket; items: NoteMeta[] }> {
  const buckets: Record<TimeBucket, NoteMeta[]> = {
    today: [],
    yesterday: [],
    week: [],
    earlier: [],
  };
  for (const n of notes) buckets[bucketOf(n.modified_at)].push(n);
  for (const key of Object.keys(buckets) as TimeBucket[]) {
    buckets[key].sort((a, b) => b.modified_at - a.modified_at);
  }
  return (["today", "yesterday", "week", "earlier"] as TimeBucket[])
    .map((key) => ({ key, items: buckets[key] }))
    .filter((g) => g.items.length > 0);
}

/** 正文字数：中英分开数，比 `length` 更接近「写了多少」 */
function countWords(text: string): { chars: number; words: number } {
  const cjk = (text.match(/[\u4e00-\u9fff\u3400-\u4dbf]/g) ?? []).length;
  const latin = (text.match(/[A-Za-z0-9_'-]+/g) ?? []).length;
  return { chars: text.length, words: cjk + latin };
}

function App() {
  const [vault, setVault] = useState<VaultConfig | null>(null);
  const [notes, setNotes] = useState<NoteMeta[]>([]);
  const [currentPath, setCurrentPath] = useState<string | null>(null);
  const [content, setContent] = useState<string>("");
  // 编辑器重建计数器：恢复历史版本后需要强制重载编辑器内容
  const [editorEpoch, setEditorEpoch] = useState(0);
  // 主题 id：颜色全在 themes.css，切主题只改 <html data-theme>，全站一起换
  const [theme, setTheme] = useState<string>(loadTheme);
  const [saveState, setSaveState] = useState<"saved" | "dirty" | "saving">("saved");
  // 局域网同步面板
  const [showLanPanel, setShowLanPanel] = useState(false);
  // 从后端读到的本机设置（库记忆、主题、字号）；null = 还没读到
  const [settingsLoaded, setSettingsLoaded] = useState(false);
  // 上次的库路径：只在「记得但打不开」时用来解释，正常恢复时不显示
  const [lastVaultHint, setLastVaultHint] = useState("");
  // 最近打开的笔记（后端 settings.recent，新的在前）
  const [recentPaths, setRecentPaths] = useState<string[]>([]);
  // 正文字号缩放（1.0 = 默认），存后端设置里
  const [fontScale, setFontScale] = useState(1);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>("");
  // 侧车回退提示：库目录不可写时索引/同步/历史改存到别处（.md 仍在原目录）
  const [sidecarNotice, setSidecarNotice] = useState<string>("");
  const [noticeDismissed, setNoticeDismissed] = useState(false);
  // 移动端（Android/iOS）：布局要换一套 —— 侧栏改抽屉、面板全屏、按钮放大。
  // 用 UA 判断而不是窗口宽度：Pad 横屏宽度够但仍然是触摸设备，交互习惯是移动端的。
  const isMobile = useMemo(
    () => /Android|iPhone|iPad|iPod/i.test(navigator.userAgent),
    [],
  );
  const [sidebarOpen, setSidebarOpen] = useState(false);
  // 左栏两个标签页：文件列表 / 大纲。大纲默认不抢位置，用户主动切过去才占满。
  const [sidebarTab, setSidebarTab] = useState<"files" | "outline">("files");
  const [newTitle, setNewTitle] = useState<string>("");
  const [showNewInput, setShowNewInput] = useState(false);

  // 搜索
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [searchHits, setSearchHits] = useState<SearchHit[] | null>(null);
  const [searching, setSearching] = useState(false);

  // 同步
  const [showSyncPanel, setShowSyncPanel] = useState(false);
  const [syncMode, setSyncMode] = useState<"webdav" | "local">("webdav");
  const [webdavUrl, setWebdavUrl] = useState("");
  const [webdavUser, setWebdavUser] = useState("");
  const [webdavPass, setWebdavPass] = useState("");
  const [syncResult, setSyncResult] = useState<string>("");
  const [syncing, setSyncing] = useState(false);

  // M2：版本历史 + 快速捕捉
  const [showHistory, setShowHistory] = useState(false);
  const [captureOpen, setCaptureOpen] = useState(false);
  // 系统分享进来的文本：打开捕捉浮层时预填
  const [captureSeed, setCaptureSeed] = useState("");
  // M4：拖拽文件到编辑器时的高亮
  const [dragOver, setDragOver] = useState(false);

  // M3：标签 / 反链 / 回收站侧面板 + E2EE
  const [panelOpen, setPanelOpen] = useState(false);
  const [panelTab, setPanelTab] = useState<PanelTab>("tags");
  const [e2ee, setE2ee] = useState<E2eeStatus | null>(null);
  const [e2eePassword, setE2eePassword] = useState("");
  const [e2eeBusy, setE2eeBusy] = useState(false);
  // R9：版本历史解锁状态（密钥只在内存，重启后需重新解锁）
  const [historyUnlocked, setHistoryUnlocked] = useState(false);
  const [historyPassword, setHistoryPassword] = useState("");
  const [historyUnlockBusy, setHistoryUnlockBusy] = useState(false);

  const pendingSave = useRef<string | null>(null);
  const currentPathRef = useRef<string | null>(null);
  currentPathRef.current = currentPath;
  /**
   * 磁盘上那一版的内容。
   *
   * 两个用途：一是「不保存」时把编辑器和 `content` 退回它，
   * 二是 `pendingSave` 判空之后仍需要知道当前基线是什么。
   */
  const lastSavedText = useRef<string>("");
  /** 未保存确认框当前请求 */
  const [savePrompt, setSavePrompt] = useState<{
    name: string;
    reason: string;
    resolve: (c: SaveChoice) => void;
  } | null>(null);
  // M4：编辑器命令式句柄（插入附件 Markdown 到光标处）
  const editorRef = useRef<MarkdownEditorHandle>(null);
  // 启动时「自动打开上次那篇」要调用 openNote，而 openNote 定义在下面
  // （它依赖 doSaveNow，doSaveNow 又依赖当前 path 等状态）。用 ref 转发，
  // 避免为了启动逻辑把整串回调提前、或把 effect 挂到不断变化的状态上。
  const openNoteRef = useRef<((path: string) => void) | null>(null);
  // 自动打开只做一次：主题/字号变化不该把用户正在看的笔记重置回上一篇。
  const autoOpenedRef = useRef(false);
  // 大纲用：光标字符偏移 + 右键菜单坐标（null = 不显示）
  const [cursorOffset, setCursorOffset] = useState(0);
  const [ctxMenu, setCtxMenu] = useState<ContextMenuState | null>(null);
  // 撤销/重做可用状态：工具栏按钮据此置灰。编辑器每敲一个字都会变，
  // 所以只有「能不能撤」这个布尔真的翻转时才 setState，避免无谓重渲染。
  const [historyState, setHistoryState] = useState({ canUndo: false, canRedo: false });
  /**
   * 每篇笔记的撤销栈（CodeMirror 的 history 序列化结果）。
   * 切走再切回来后还能继续 Ctrl+Z；上限 20 篇，超了丢最久没碰的那篇，
   * 否则写一整天会把整个库的编辑历史都攒在内存里。
   */
  const undoStacks = useRef(new Map<string, unknown>());
  const HISTORY_CACHE_LIMIT = 20;

  const historyStore = useMemo(
    () => ({
      load: (key: string) => undoStacks.current.get(key),
      save: (key: string, snapshot: unknown) => {
        const map = undoStacks.current;
        map.delete(key); // 重新插入 = 标记为最近使用（Map 保插入顺序）
        map.set(key, snapshot);
        while (map.size > HISTORY_CACHE_LIMIT) {
          const oldest = map.keys().next().value;
          if (oldest === undefined) break;
          map.delete(oldest);
        }
      },
    }),
    []
  );

  const onEditorHistoryChange = useCallback(
    (next: { canUndo: boolean; canRedo: boolean }) => {
      setHistoryState((prev) =>
        prev.canUndo === next.canUndo && prev.canRedo === next.canRedo ? prev : next
      );
    },
    []
  );

  // 主题落到 <html data-theme>：CSS 变量挂在根元素上，全站（含弹层、滚动条、
  // 原生控件）一起换肤。同时把 color-scheme 交给 themes.css 里各主题自己声明，
  // 这样暗色主题下复选框/滚动条/输入框不会仍是白底。
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    // 两处都存：localStorage 是为了首屏内联脚本能在 React 之前贴主题（防止白闪），
    // 后端设置是为了换 exe 位置、清 WebView2 缓存之后仍然记得——后者才是
    // 「每次打开都要重新选主题」的真正原因。
    saveTheme(theme);
    // 图表（mermaid）的 SVG 颜色是渲染时按当时主题写死的，换主题后必须重建装饰，
    // 否则深色主题里会留着一坨浅色底的图。
    editorRef.current?.refreshDecorations();
    if (settingsLoaded) {
      invoke("settings_set", { theme }).catch(() => {
        /* 设置写不进去不影响本次使用 */
      });
    }
  }, [theme, settingsLoaded]);

  // 字号变化：落到 CSS 变量（编辑器与正文一起变）并写回设置
  useEffect(() => {
    document.documentElement.style.setProperty(
      "--doc-size",
      `${(16 * fontScale).toFixed(1)}px`,
    );
    if (settingsLoaded) {
      invoke("settings_set", { fontScale }).catch(() => {
        /* 写不进去不影响本次使用 */
      });
    }
  }, [fontScale, settingsLoaded]);

  // 启动：先读本机设置（主题 / 字号），再尝试恢复已打开的库。
  //
  // 库里「上次打开的目录」是在后端恢复的（见 setup_app）：窗口创建后立刻
  // create_vault 并写进 OpenVault，所以这里 get_vault 一开始就有值，
  // 不会先闪一帧欢迎页。
  useEffect(() => {
    let cancelled = false;

    const boot = async () => {
      // 1) 本机设置：主题、字号、最近列表。读不到就都用默认值，不阻断启动。
      let recent: string[] = [];
      try {
        const s = await invoke<{
          last_vault: string | null;
          theme: string;
          recent: string[];
          font_scale: number;
        }>("settings_get");
        if (cancelled) return;
        if (s.theme && THEMES.some((t) => t.id === s.theme)) setTheme(s.theme);
        if (s.font_scale && s.font_scale !== 1) {
          document.documentElement.style.setProperty(
            "--doc-size",
            `${(16 * s.font_scale).toFixed(1)}px`,
          );
        }
        setFontScale(s.font_scale && s.font_scale > 0 ? s.font_scale : 1);
        recent = s.recent ?? [];
        setRecentPaths(recent);
        if (s.last_vault) setLastVaultHint(s.last_vault);
      } catch {
        /* 设置读失败：用默认值继续 */
      }
      if (!cancelled) setSettingsLoaded(true);

      // 2) 库：后端在窗口创建时已按上次的目录恢复，这里通常直接拿到。
      try {
        const v = await invoke<VaultConfig | null>("get_vault");
        if (cancelled) return;
        if (!v) return; // 停在欢迎页（lastVaultHint 会说明原因）
        setVault(v);
        applyVaultNotice(v);
        const list = await invoke<NoteMeta[]>("list_notes");
        if (cancelled) return;
        setNotes(list);

        // 3) 接着打开上次那篇（计划 §2.3 #1）：库恢复了不算「接着上次干活」，
        //    光标落在正文里才是。找不到（改名/删除/被移走）就安静留在空态。
        if (!autoOpenedRef.current) {
          autoOpenedRef.current = true;
          const last = recent[0];
          if (last && list.some((n) => n.path === last)) {
            openNoteRef.current?.(last);
          }
        }
      } catch (e) {
        setError(String(e));
      }
    };

    boot();
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const refreshNotes = useCallback(async () => {
    try {
      const list = await invoke<NoteMeta[]>("list_notes");
      setNotes(list);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  // 库打开后的统一收尾：写状态、算提示条、清空旧的选择。
  // 抽出来是因为两条路径都要走（手动选库 / 启动时后端已恢复）。
  const applyVaultNotice = useCallback((config: VaultConfig) => {
    setSidecarNotice(
      config.read_only
        ? `这个文件夹不能写入，笔记改动无法保存（只读打开）。常见原因：Windows「受控文件夹访问」（Windows 安全中心 → 病毒和威胁防护 → 勒索软件防护 → 管理受控文件夹访问）拦住了本程序，或该文件夹权限被收紧。把本程序加入允许列表，或换一个自己可写的文件夹${config.sidecar ? `（索引暂存于：${config.sidecar}）` : ""}。${config.read_only_reason ? `系统原文：${config.read_only_reason}` : ""}`
        : config.sidecar
        ? `笔记库所在文件夹不能创建辅助目录，已把索引与版本历史改存到：${config.sidecar}。你的 .md 笔记仍在原文件夹里。`
        : ""
    );
    setNoticeDismissed(false);
  }, []);

  const useVaultConfig = useCallback(
    async (config: VaultConfig) => {
      setVault(config);
      applyVaultNotice(config);
      setCurrentPath(null);
      setContent("");
      setSearchHits(null);
      setSearchQuery("");
      await refreshNotes();
      setError("");
    },
    [applyVaultNotice, refreshNotes],
  );

  // 重新探测当前库的可写性（用户改完杀软白名单/文件夹权限后点「重试」）。
  // 只读状态是落在 meta.json 里的，不会自己恢复；不给这个入口，用户只能
  // 重启应用或换库，白白丢掉索引与历史。
  const recheckWritable = useCallback(async () => {
    try {
      setBusy(true);
      const config = await invoke<VaultConfig>("recheck_vault_writable");
      setVault(config);
      applyVaultNotice(config);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [applyVaultNotice]);

  const openVault = useCallback(async () => {
    try {
      const selected = await open({ directory: true, multiple: false });
      if (typeof selected !== "string") return; // 用户取消
      setBusy(true);
      const config = await invoke<VaultConfig>("open_vault", { root: selected });
      await useVaultConfig(config);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [refreshNotes]);

  // 实际执行保存
  const doSaveNow = useCallback(async (): Promise<boolean> => {
    const path = currentPathRef.current;
    const text = pendingSave.current;
    if (!path || text === null) return true;
    try {
      setSaveState("saving");
      await invoke("write_note", { path, content: text });
      pendingSave.current = null;
      lastSavedText.current = text;
      setSaveState("saved");
      return true;
    } catch (e) {
      setError(String(e));
      setSaveState("dirty");
      return false;
    }
  }, []);

  /**
   * 弹三选一确认框，等用户点完。
   *
   * 用 Promise 而不是状态机：调用方（切笔记、关窗）本来就是 `await` 流程，
   * 拿到结果直接往下走最直观；用一串 `if (pendingAction === ...)` 反而要
   * 把「点完之后做什么」拆到别处，容易漏分支。
   */
  const askSave = useCallback(
    (reason: string): Promise<SaveChoice> =>
      new Promise((resolve) => {
        setSavePrompt({
          name: currentPathRef.current?.split(/[\\/]/).pop()?.replace(/\.md$/i, "") ?? "当前笔记",
          reason,
          resolve,
        });
      }),
    []
  );

  const onSaveChoice = useCallback(
    async (choice: SaveChoice) => {
      const resolve = savePrompt?.resolve;
      setSavePrompt(null);
      resolve?.(choice);
    },
    [savePrompt]
  );

  /**
   * 在有未保存修改时决定「继续 / 放弃」。
   *
   * 返回 true 表示可以继续（已保存 或 用户选择不保存），false 表示用户取消。
   * 所有「会离开当前笔记」的动作都要先过这一关：切笔记、关窗口、恢复历史版本。
   */
  const guardUnsaved = useCallback(
    async (reason: string): Promise<boolean> => {
      if (pendingSave.current === null) return true;
      const choice = await askSave(reason);
      if (choice === "cancel") return false;
      if (choice === "discard") {
        // 丢弃：把待保存内容清掉，否则下次切笔记又会被判定为脏
        pendingSave.current = null;
        const text = lastSavedText.current;
        setContent(text);
        setSaveState("saved");
        // 内容回到磁盘上的版本，编辑器也要重建，不然屏幕上还留着被丢弃的修改
        setEditorEpoch((n) => n + 1);
        return true;
      }
      return doSaveNow();
    },
    [askSave, doSaveNow]
  );

  const openNote = useCallback(
    async (path: string) => {
      try {
        // 有未保存修改先问一下；用户取消就留在原地
        if (!(await guardUnsaved("切换笔记"))) return;
        const text = await invoke<string>("read_note", { path });
        setCurrentPath(path);
        setContent(text);
        lastSavedText.current = text;
        // 换篇笔记时旧光标偏移没有意义，重置以免大纲高亮错行
        setCursorOffset(0);
        // 移动端点了笔记就把抽屉收起来，把屏幕让给正文
        setSidebarOpen(false);
        setSaveState("saved");
        setShowHistory(false);
        setError("");
        // 记一条最近打开（下次启动可以在「最近」里直接回去）
        invoke<string[]>("settings_remember", { path })
          .then((list) => setRecentPaths(list))
          .catch(() => {
            /* 记不住不影响打开 */
          });
      } catch (e) {
        setError(String(e));
      }
    },
    [guardUnsaved]
  );

  // 让启动 effect 能调到 openNote（见 openNoteRef 的说明）。
  useEffect(() => {
    openNoteRef.current = openNote;
  }, [openNote]);

  // 编辑器变化：只标记 dirty，不自动写盘（M13：改为手动保存）
  const handleChange = useCallback(
    (doc: string) => {
      pendingSave.current = doc;
      // 同步到 React 状态：大纲、字数统计都读 `content`。
      // 编辑器只在挂载时用 `initialDoc`（见 MarkdownEditor 的 effect），
      // 所以这里回写不会把用户正在输入的内容冲掉。
      setContent(doc);
      setSaveState("dirty");
    },
    []
  );

  const saveNow = useCallback(async () => {
    // 没有改动时也允许按 Ctrl+S：给用户一个「确认已存好」的确定性反馈，
    // 而不是让快捷键看起来失灵了。
    if (pendingSave.current === null) {
      setSaveState("saved");
      return;
    }
    const ok = await doSaveNow();
    if (ok) {
      // 保存后刷新列表（更新修改时间/标题）
      await refreshNotes();
    }
  }, [doSaveNow, refreshNotes]);

  // Ctrl/Cmd+S 手动保存
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        saveNow();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [saveNow]);

  const createNote = useCallback(async () => {
    const title = newTitle.trim();
    if (!title) return;
    try {
      const meta = await invoke<NoteMeta>("create_note", { title });
      setNewTitle("");
      setShowNewInput(false);
      await refreshNotes();
      await openNote(meta.path);
    } catch (e) {
      setError(String(e));
    }
  }, [newTitle, refreshNotes, openNote]);

  // 全文搜索
  const doSearch = useCallback(async () => {
    const q = searchQuery.trim();
    if (!q) {
      setSearchHits(null);
      return;
    }
    setSearching(true);
    try {
      const hits = await invoke<SearchHit[]>("search_notes", { query: q });
      setSearchHits(hits);
    } catch (e) {
      setError(String(e));
    } finally {
      setSearching(false);
    }
  }, [searchQuery]);

  // 回车触发搜索
  const onSearchKey = useCallback(
    (e: React.KeyboardEvent<HTMLInputElement>) => {
      if (e.key === "Enter") doSearch();
    },
    [doSearch]
  );

  // 删除当前笔记
  const deleteNote = useCallback(async () => {
    const path = currentPathRef.current;
    if (!path) return;
    if (!window.confirm(`确定删除「${path}」？\n（移入回收站，可恢复）`)) return;
    try {
      await invoke("delete_note", { path });
      setCurrentPath(null);
      setContent("");
      setShowHistory(false);
      await refreshNotes();
    } catch (e) {
      setError(String(e));
    }
  }, [refreshNotes]);

  // 执行同步
  const doSync = useCallback(async () => {
    setSyncing(true);
    setSyncResult("");
    try {
      let report: SyncReport;
      if (syncMode === "webdav") {
        if (!webdavUrl.trim()) {
          setError("请填写 WebDAV 服务器地址");
          return;
        }
        report = await invoke<SyncReport>("sync_with_webdav", {
          baseUrl: webdavUrl.trim(),
          username: webdavUser,
          password: webdavPass,
          e2eePassword: e2ee?.enabled ? e2eePassword : null,
        });
      } else {
        const dir = await open({ directory: true, multiple: false });
        if (typeof dir !== "string") return; // 取消
        report = await invoke<SyncReport>("sync_with_local_dir", {
          dir,
          e2eePassword: e2ee?.enabled ? e2eePassword : null,
        });
      }
      setSyncResult(
        `同步完成：采纳 ${report.adopted}、合并 ${report.merged}、上传 ${report.uploaded}、未变更 ${report.unchanged}` +
          `；附件 ↓${report.attachments_pulled} ↑${report.attachments_pushed}` +
          (report.attachments_skipped > 0
            ? `（${report.attachments_skipped} 个附件未同步，请先在左侧「附件」里点「规范化」）`
            : "") +
          (report.encrypted ? "（全程密文传输）" : "")
      );
      await refreshNotes();
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setSyncing(false);
    }
  }, [syncMode, webdavUrl, webdavUser, webdavPass, refreshNotes, e2ee, e2eePassword]);

  // ---- M2: R5 版本历史回调 ----
  const historyList = useCallback(
    (path: string) => invoke<SnapshotMeta[]>("list_history", { path }),
    []
  );
  const historyRead = useCallback(
    (path: string, snapshotId: string) =>
      invoke<string>("read_history", { path, snapshotId }),
    []
  );
  const historyRestore = useCallback(
    (path: string, snapshotId: string) =>
      invoke<string>("restore_history", { path, snapshotId }),
    []
  );
  const historyMark = useCallback(
    (path: string, snapshotId: string, label: string) =>
      invoke<SnapshotMeta>("mark_milestone", { path, snapshotId, label }),
    []
  );
  // M14：手动拍快照（label 可空）。后端返回 null 表示内容未变、未重复创建。
  const historySnap = useCallback(
    (path: string, label?: string) =>
      invoke<SnapshotMeta | null>("take_snapshot", { path, label: label || null }),
    []
  );
  // 恢复成功后：更新内容并强制重建编辑器
  const onRestored = useCallback((restored: string) => {
    pendingSave.current = null;
    setContent(restored);
    // 恢复出来的内容已经落盘（后端 restore_history 会写文件），
    // 因此它就是新的「已保存基线」，否则下一次关窗会被误判为脏。
    lastSavedText.current = restored;
    setSaveState("saved");
    setEditorEpoch((n) => n + 1);
  }, []);

  // ---- M2: R6 快速捕捉 ----
  const submitCapture = useCallback(async (text: string) => {
    const res = await invoke<CaptureResult>("quick_capture", { text });
    return res;
  }, []);

  // ---- M3: R8 标签 / 反链 / 回收站 ----
  const loadTags = useCallback(() => invoke<TagCount[]>("tag_cloud"), []);
  const loadByTag = useCallback(
    (tag: string) => invoke<NoteHit[]>("notes_by_tag", { tag }),
    []
  );
  const loadBacklinks = useCallback(
    (path: string) => invoke<Backlink[]>("backlinks", { path }),
    []
  );
  const loadTrash = useCallback(() => invoke<TrashEntry[]>("list_trash"), []);
  const restoreTrash = useCallback(
    (path: string) => invoke<NoteMeta>("restore_from_trash", { path }),
    []
  );

  // ---- M4: 附件 ----
  const loadAttachments = useCallback(
    () => invoke<AttachmentInfo[]>("list_attachments"),
    []
  );
  const normalizeAttachments = useCallback(async () => {
    const res = await invoke<{ renamed: number }>("normalize_attachments");
    return res.renamed;
  }, []);
  const loadOrphanAttachments = useCallback(
    () => invoke<AttachmentInfo[]>("list_orphan_attachments"),
    []
  );
  const deleteOrphanAttachment = useCallback(
    (name: string) => invoke("delete_orphan_attachment", { name }),
    []
  );
  // 从附件面板插入引用到当前笔记（文档里存相对路径，换设备不用改）
  const insertAttachmentMd = useCallback(
    (relPath: string, name: string) => {
      if (!currentPath) {
        setError("请先打开一篇笔记");
        return;
      }
      const isImage = /\.(png|jpe?g|gif|webp|bmp|svg|avif)$/i.test(name);
      // 附件面板列的是库内全路径；正文要写相对这篇笔记目录的写法，
      // 否则笔记挪到别的文件夹（或整库搬家）就断链。
      const link = relFromNote(currentPath, relPath);
      const snippet = isImage
        ? `![](${link})`
        : `[${name}](${link})`;
      editorRef.current?.insertMarkdown(snippet);
    },
    [currentPath]
  );

  // ---- M4: 附件导入 ----
  // 图片落到「笔记名.assets/」，与笔记同目录（`notePath` 告诉后端落点）。
  // 用 ref 取当前路径，避免每次切换笔记都重建这一串 useCallback。
  const importBlob = useCallback(async (name: string, dataBase64: string) => {
    return invoke<ImportedAttachment>("import_attachment_bytes", {
      name,
      dataBase64,
      notePath: currentPathRef.current,
    });
  }, []);

  // 粘贴/拖拽进来的文件：逐个落盘到 attachments/，返回可插入的 Markdown
  const importFiles = useCallback(
    async (files: File[]): Promise<string[]> => {
      if (!vault) throw new Error("请先打开一个笔记库");
      const snippets: string[] = [];
      for (const file of files) {
        try {
          const dataBase64 = await readFileAsBase64(file);
          const imported = await importBlob(file.name || "粘贴的图片.png", dataBase64);
          snippets.push(imported.markdown);
        } catch (e) {
          setError(`导入 ${file.name} 失败：${String(e)}`);
        }
      }
      return snippets;
    },
    [vault, importBlob]
  );

  // 粘贴进来的「图片地址」（网页/Word 复制、直接复制图片链接）：
  // 逐个下载/解码后落盘到 attachments/，正文里只留相对路径，
  // 换设备、断网、原网页删图都不影响——这也是用户要求「图片必须进文件夹」的原因。
  const importImageSources = useCallback(
    async (sources: string[]): Promise<string[]> => {
      if (!vault) throw new Error("请先打开一个笔记库");
      const snippets: string[] = [];
      for (const src of sources) {
        try {
          const imported = await invoke<ImportedAttachment>("localize_attachment_source", {
            source: src,
            name: null,
            notePath: currentPathRef.current,
          });
          snippets.push(imported.markdown);
        } catch (e) {
          // 单张失败不打断其它图片，但要让用户知道哪一张没存下来
          const short = src.length > 80 ? `${src.slice(0, 80)}…` : src;
          setError(`图片保存失败（${short}）：${String(e)}`);
        }
      }
      return snippets;
    },
    [vault]
  );

  // 工具栏「插入图片/文件」：走系统对话框选一个文件
  const insertAttachmentFromDialog = useCallback(async () => {
    if (!vault || !currentPath) return;
    try {
      const selected = await open({ multiple: false, directory: false });
      if (typeof selected !== "string") return;
      setBusy(true);
      const imported = await invoke<ImportedAttachment>("import_attachment_file", {
        src: selected,
        notePath: currentPath,
      });
      editorRef.current?.insertMarkdown(imported.markdown);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [vault, currentPath]);

  // 把 `[[目标]]` 解析成笔记路径；解析不到返回 null（前端据此提示未创建）
  const resolveWikiLink = useCallback(
    (target: string) => invoke<string | null>("resolve_link", { target }),
    []
  );

  // ---- M3: R9 E2EE 状态 ----
  const refreshE2ee = useCallback(async () => {
    try {
      const status = await invoke<E2eeStatus>("e2ee_status");
      setE2ee(status);
      // 解锁状态以后端为准（重启后密钥不在内存，必须重新解锁）
      if (status.enabled) {
        const lock = await invoke<HistoryLockStatus>("history_lock_status");
        setHistoryUnlocked(lock.unlocked);
      } else {
        setHistoryUnlocked(false);
      }
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const toggleE2ee = useCallback(
    async (enabled: boolean) => {
      setE2eeBusy(true);
      try {
        // 开启时顺带把口令交给后端解锁历史，避免用户再输一次
        const status = await invoke<E2eeStatus>("set_e2ee_enabled", {
          enabled,
          password: enabled && e2eePassword ? e2eePassword : null,
        });
        setE2ee(status);
        setHistoryUnlocked(Boolean(status.historyUnlocked));
        if (status.warning) alert(status.warning);
        // 内存里的库配置也要刷新，避免头信息显示过期开关
        const v = await invoke<VaultConfig | null>("get_vault");
        if (v) setVault(v);
        setError("");
      } catch (e) {
        setError(String(e));
      } finally {
        setE2eeBusy(false);
      }
    },
    [e2eePassword]
  );

  // R9：解锁 / 锁定版本历史（密钥只在内存，不落盘）
  const unlockHistory = useCallback(async () => {
    if (!historyPassword) {
      setError("请先输入端到端加密口令");
      return;
    }
    setHistoryUnlockBusy(true);
    try {
      await invoke("unlock_history", { password: historyPassword });
      setHistoryUnlocked(true);
      setHistoryPassword("");
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setHistoryUnlockBusy(false);
    }
  }, [historyPassword]);

  const lockHistory = useCallback(async () => {
    setHistoryUnlockBusy(true);
    try {
      await invoke("lock_history");
      setHistoryUnlocked(false);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setHistoryUnlockBusy(false);
    }
  }, []);

  // 载入库后读取一次 E2EE 状态
  useEffect(() => {
    if (vault) refreshE2ee();
  }, [vault, refreshE2ee]);

  // ---- M3: 一键完整导出 ----
  const doExport = useCallback(async () => {
    try {
      const parse = (r: {
        dest: string;
        notes: number;
        attachments: number;
        tags: number;
        links: number;
      }) =>
        `已导出到 ${r.dest}\n笔记 ${r.notes} 篇、附件 ${r.attachments} 个、标签 ${r.tags} 个、双链 ${r.links} 条。`;
      // 移动端选不了目录（SAF 的 content:// URI 底层 fs 用不了）：
      // 后端先打成 zip，再让用户决定是「另存到手机」还是「分享出去」。
      if (isMobile) {
        setBusy(true);
        setError("");
        const zip = await invoke<{
          path: string;
          bytes: number;
          entries: number;
          notes: number;
          attachments: number;
        }>("export_vault_zip");
        const name = `note-app-${new Date().toISOString().slice(0, 10)}.zip`;
        const mb = (zip.bytes / 1024 / 1024).toFixed(1);
        if (!hasNativeBridge()) {
          // 浏览器里跑网页版（非 APK）：没有系统另存，至少把路径说清楚
          window.alert(
            `已打包 ${zip.notes} 篇笔记（${zip.entries} 个文件，${mb} MB）\n位置：${zip.path}`
          );
          return;
        }
        const save = window.confirm(
          `已打包 ${zip.notes} 篇笔记、${zip.attachments} 个附件（共 ${mb} MB）。\n\n` +
            `「确定」= 选个位置另存到手机\n「取消」= 直接分享到其他应用`
        );
        if (save) {
          const uri = await saveFileWithPicker(zip.path, name, "application/zip");
          const short = uri.length > 60 ? `…${uri.slice(-60)}` : uri;
          window.alert(`已保存到手机：\n${short}`);
        } else {
          shareFile(zip.path, "application/zip", name);
        }
        return;
      }
      const dest = await open({ directory: true, multiple: false });
      if (typeof dest !== "string") return;
      setBusy(true);
      const report = await invoke<{
        dest: string;
        notes: number;
        attachments: number;
        tags: number;
        links: number;
      }>("export_vault", { dest });
      setError("");
      window.alert(parse(report));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [isMobile]);

  // 编辑器内点击 `[[wiki-link]]`：解析目标并跳转
  const onWikiLink = useCallback(
    async (target: string) => {
      // 不用在这里单独保存：openNote 内部的 guardUnsaved 会统一处理
      // （否则用户选「取消」后，这里已经先替他保存过一次，等于绕过了询问）
      try {
        const path = await resolveWikiLink(target);
        if (path) {
          await openNote(path);
        } else {
          setError(`没有找到「${target}」这篇笔记（可新建后使用同名标题）`);
        }
      } catch (e) {
        setError(String(e));
      }
    },
    [resolveWikiLink, openNote]
  );

  // 监听后端全局快捷键事件 Ctrl/Cmd+Shift+Space
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let disposed = false;
    listen("quick-capture-triggered", () => {
      setCaptureOpen(true);
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch((e) => setError(String(e)));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // 应用内也支持 Ctrl/Cmd+Shift+Space（托盘/权限异常时的兜底）
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.code === "Space") {
        e.preventDefault();
        setCaptureOpen(true);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // ---- M8: 原生桥（Android）----
  // 1) 系统「分享到笔记」：把文本当草稿铺进捕捉浮层，用户确认后才落盘
  useEffect(() => {
    installNativeBridge({
      onSharedText: (text) => {
        setCaptureSeed(text);
        setCaptureOpen(true);
      },
    });
  }, []);

  // 2) 返回键优先级链：浮层 > 面板 > 新建输入 > 抽屉 > 搜索结果；
  //    全部关闭时返回 false，交给原生退出。
  useEffect(() => {
    const off = pushBackHandler(() => {
      if (captureOpen) {
        setCaptureOpen(false);
        return true;
      }
      if (ctxMenu) {
        setCtxMenu(null);
        return true;
      }
      if (showHistory) {
        setShowHistory(false);
        return true;
      }
      if (showLanPanel) {
        setShowLanPanel(false);
        return true;
      }
      if (showSyncPanel) {
        setShowSyncPanel(false);
        return true;
      }
      if (panelOpen) {
        setPanelOpen(false);
        return true;
      }
      if (showNewInput) {
        setShowNewInput(false);
        setNewTitle("");
        return true;
      }
      if (isMobile && sidebarOpen) {
        setSidebarOpen(false);
        return true;
      }
      if (searchHits) {
        setSearchHits(null);
        setSearchQuery("");
        return true;
      }
      return false;
    });
    return off;
  }, [
    captureOpen,
    ctxMenu,
    showHistory,
    showLanPanel,
    showSyncPanel,
    panelOpen,
    showNewInput,
    isMobile,
    sidebarOpen,
    searchHits,
  ]);

  /**
   * 关闭窗口拦截（M13：手动保存后必须问一句）。
   *
   * 为什么放在前端而不是 Rust 的 `on_window_event`：
   * 脏状态只存在于前端（`pendingSave` 里是编辑器的最新文本），
   * 后端不知道用户改没改。若让后端拦截再反过来问前端，
   * 就得把一次点击拆成「后端拦截 → 发事件 → 前端弹窗 → 回传结果 → 后端关闭」，
   * 中间任何一步丢事件都会让窗口关不掉或以错误状态关掉。
   * 前端 `onCloseRequested` 天然是同步等待 handler 跑完再决定关不关。
   *
   * 真正 preventDefault 之后必须自己调 `close()`，且那次调用会**再次**触发
   * 本 handler —— 所以用 `closing` 标记放行第二次，否则会死循环。
   */
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let disposed = false;
    let closing = false;

    void (async () => {
      try {
        const { getCurrentWindow } = await import("@tauri-apps/api/window");
        const win = getCurrentWindow();
        const off = await win.onCloseRequested(async (event) => {
          if (closing) return; // 已经决定要关了，放行
          if (pendingSave.current === null) return; // 没有未保存内容，直接关
          event.preventDefault();
          const choice = await askSave("关闭窗口");
          if (choice === "cancel") return;
          if (choice === "save") {
            if (!(await doSaveNow())) return; // 保存失败就别关，内容还在内存里
          } else {
            pendingSave.current = null;
          }
          closing = true;
          await win.close();
        });
        if (disposed) off();
        else unlisten = off;
      } catch {
        // 非 Tauri 环境（纯浏览器调试）没有窗口 API，忽略即可
      }
    })();

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [askSave, doSaveNow]);

  // 下面三个 useMemo 必须放在「未打开库」的提前 return 之前：
  // hooks 的调用顺序在同一个组件实例的每次渲染里必须完全一致，
  // 一旦库从无到有导致某次渲染多走/少走几个 hook，React 会直接抛错白屏。
  //
  // 「最近打开」只补充时间分组里看不到的那几篇。全列出来的话，今天的笔记会在
  // 「最近打开」和「今天」两处各出现一次，看着像重复渲染。
  const recentExtra = useMemo(() => {
    const shown = new Set<string>();
    for (const n of notes) {
      if (bucketOf(n.modified_at) === "today") shown.add(n.path);
    }
    const extra: NoteMeta[] = [];
    for (const p of recentPaths) {
      if (extra.length >= 5) break;
      if (shown.has(p)) continue;
      const n = notes.find((x) => x.path === p);
      if (n) extra.push(n);
    }
    return extra;
  }, [recentPaths, notes]);

  const groupedNotes = useMemo(() => groupNotes(notes), [notes]);

  // 大纲标签上的标题数：只在标签上显示一个数字，不解析内容就不算重活
  const outlineCount = useMemo(() => extractHeadings(content).length, [content]);
  const counts = useMemo(() => countWords(content), [content]);

  // 顶栏操作清单：桌面端横排渲染，移动端只留第一项（捕捉）+ ⋯ 菜单收其余的。
  // 用普通常量而不是 useMemo：它只是把已有的回调打个包，没有可缓存的成本，
  // 而且在「未打开库」的提前 return 之前必须能拿到（hook 不能放那儿）。
  const headerActions: HeaderAction[] = [
    {
      label: "捕捉",
      title: "快速捕捉（Ctrl+Shift+Space）",
      onClick: () => setCaptureOpen(true),
    },
    {
      label: "标签",
      title: "标签与按标签筛选",
      onClick: () => {
        setPanelTab("tags");
        setPanelOpen(true);
      },
    },
    {
      label: "反链",
      title: "当前笔记的反向链接",
      onClick: () => {
        setPanelTab("backlinks");
        setPanelOpen(true);
      },
    },
    {
      label: "附件",
      title: "附件列表与孤儿扫描",
      onClick: () => {
        setPanelTab("attachments");
        setPanelOpen(true);
      },
    },
    {
      label: "回收站",
      title: "回收站：还原误删的笔记",
      onClick: () => {
        setPanelTab("trash");
        setPanelOpen(true);
      },
    },
    {
      label: "导出",
      title: "把全部笔记与附件导出到指定文件夹",
      onClick: doExport,
      disabled: busy,
    },
    {
      label: "同步",
      title: "WebDAV / 本地文件夹同步",
      onClick: () => setShowSyncPanel((s) => !s),
      disabled: syncing,
      activeLabel: syncing ? "同步中…" : undefined,
    },
    {
      label: "局域网",
      title: "同一 Wi-Fi 下用手机浏览器读写笔记",
      onClick: () => setShowLanPanel(true),
    },
  ];

  // 未打开库：显示选择界面
  if (!vault) {
    return (
      <main className="app-container">
        <header className="app-header">
          <span className="app-title">跨设备笔记软件</span>
        </header>
        <div className="welcome">
          <h1>欢迎使用</h1>
          <p>笔记以纯文本 <code>.md</code> 文件形式保存在你指定的文件夹中。</p>
          {isMobile ? (
            <p>
              移动端使用应用私有目录（卸载应用才会清理），不需要选择文件夹。
              如果这里一直停住，说明默认笔记库创建失败，请查看应用日志。
            </p>
          ) : (
            <p>选中一次之后会记住，下次打开直接进入，不用再选。</p>
          )}
          {!isMobile && (
            <button className="primary-btn" onClick={openVault} disabled={busy}>
              {busy ? "正在打开…" : "选择笔记库文件夹"}
            </button>
          )}
          {!isMobile && lastVaultHint && (
            <p className="welcome-recent">
              上次用的是 <code>{lastVaultHint}</code>，但现在打不开（可能被移动、删除，
              或所在磁盘没挂载）。重新选一个文件夹即可。
            </p>
          )}
          {error && <p className="error-text">{error}</p>}
        </div>
      </main>
    );
  }

  return (
    <main className="app-container">
      <header className="app-header">
        {isMobile && (
          <button
            className="ghost-btn sidebar-toggle"
            onClick={() => setSidebarOpen((s) => !s)}
            title="笔记列表"
            aria-label="笔记列表"
          >
            ☰
          </button>
        )}
        <span className="app-title">跨设备笔记软件</span>
        <span className="vault-root" title={vault.root}>
          {vault.root.split(/[\\\\/]/).filter(Boolean).pop()}
        </span>
        <div className="header-actions">
          {/* 保存状态不再在这里提示：编辑区工具栏已有保存按钮（脏时变主色），
              底部状态栏也有文字。三处同时说同一件事，顶栏还因此被挤爆过。 */}
          {/* 桌面端九宫格横排；手机上（见下）只留「捕捉」，其余收进 ⋯ 菜单，
              否则 390px 宽会折成两行被裁掉。 */}
          {isMobile ? (
            <>
              <button
                className="ghost-btn"
                onClick={() => setCaptureOpen(true)}
                title="快速捕捉"
              >
                捕捉
              </button>
              <ThemeMenu theme={theme} onChange={setTheme} />
              <HeaderMenu actions={headerActions.slice(1)} />
            </>
          ) : (
            <>
              {headerActions.map((a) => (
                <button
                  key={a.label}
                  className="ghost-btn"
                  onClick={a.onClick}
                  disabled={a.disabled}
                  title={a.title}
                >
                  {a.activeLabel ?? a.label}
                </button>
              ))}
              <ThemeMenu theme={theme} onChange={setTheme} />
            </>
          )}
        </div>
      </header>

      {sidecarNotice && !noticeDismissed && (
        <div
          className={`sidecar-notice${vault.read_only ? " sidecar-notice-danger" : ""}`}
        >
          <span>{sidecarNotice}</span>
          {vault.read_only && (
            <button className="ghost-btn" onClick={recheckWritable} disabled={busy}>
              我已授权，重试
            </button>
          )}
          <button
            className="ghost-btn"
            onClick={() => setNoticeDismissed(true)}
          >
            知道了
          </button>
        </div>
      )}

      <div className="workspace">
        {isMobile && sidebarOpen && (
          <div
            className="sidebar-backdrop"
            onClick={() => setSidebarOpen(false)}
          />
        )}
        <aside className={`sidebar${isMobile && sidebarOpen ? " sidebar-open" : ""}`}>
          <div className="sidebar-head">
            {/* 移动端只能用自己的应用私有目录（SAF 目录授权拿不到真实路径，
                底层 std::fs 用不了），所以「更换库」只在桌面端出现。 */}
            {!isMobile && (
              <button className="primary-btn" onClick={openVault}>
                更换库
              </button>
            )}
            <button className="ghost-btn" onClick={() => setShowNewInput((s) => !s)}>
              + 新建
            </button>
          </div>

          {showNewInput && (
            <div className="new-note-row">
              <input
                autoFocus
                value={newTitle}
                placeholder="笔记标题"
                onChange={(e) => setNewTitle(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") createNote();
                  if (e.key === "Escape") {
                    setShowNewInput(false);
                    setNewTitle("");
                  }
                }}
              />
              <button className="ghost-btn" onClick={createNote}>
                确定
              </button>
            </div>
          )}

          <div className="search-row">
            <input
              value={searchQuery}
              placeholder="搜索笔记…"
              onChange={(e) => setSearchQuery(e.target.value)}
              onKeyDown={onSearchKey}
            />
            <button className="ghost-btn" onClick={doSearch} disabled={searching}>
              搜索
            </button>
          </div>

          {/* 文件 / 大纲 共用一个栏位，标签切换。
              以前大纲固定挤在文件列表下面占 42% 高，两边都窄：
              文件多的要滚很久，标题多的也一样，还互相抢高度。 */}
          <div className="sidebar-tabs" role="tablist">
            <button
              role="tab"
              aria-selected={sidebarTab === "files"}
              className={sidebarTab === "files" ? "active" : ""}
              onClick={() => setSidebarTab("files")}
            >
              文件
            </button>
            <button
              role="tab"
              aria-selected={sidebarTab === "outline"}
              className={sidebarTab === "outline" ? "active" : ""}
              onClick={() => setSidebarTab("outline")}
              disabled={!currentPath}
              title={currentPath ? "按标题跳转" : "先打开一篇笔记"}
            >
              大纲
              {outlineCount > 0 && <span className="sidebar-tab-count">{outlineCount}</span>}
            </button>
          </div>

          {sidebarTab === "outline" && currentPath ? (
            <OutlinePanel
              content={content}
              cursor={cursorOffset}
              onJump={(offset) => editorRef.current?.goToOffset(offset)}
            />
          ) : searchHits !== null ? (
            <ul className="note-list">
              {searchHits.length === 0 && <li className="empty">无匹配结果</li>}
              {searchHits.map((h) => (
                <li
                  key={h.path}
                  className={h.path === currentPath ? "active" : ""}
                  onClick={() => {
                    setSearchHits(null);
                    setSearchQuery("");
                    openNote(h.path);
                  }}
                >
                  <span className="note-title">{h.title}</span>
                  <span className="note-snippet">{h.snippet}</span>
                </li>
              ))}
            </ul>
          ) : (
            <div className="note-list-scroll">
              {recentExtra.length > 0 && (
                <div className="recent-block">
                  <div className="recent-head">最近打开</div>
                  {recentExtra.map((n) => (
                    <button
                      key={n.path}
                      className={
                        n.path === currentPath ? "recent-item active" : "recent-item"
                      }
                      onClick={() => openNote(n.path)}
                      title={n.path}
                    >
                      {n.title}
                    </button>
                  ))}
                </div>
              )}
              {notes.length === 0 && (
                <div className="list-empty">
                  <p>这个库里还没有笔记。</p>
                  <button
                    className="primary-btn"
                    onClick={() => setShowNewInput(true)}
                  >
                    新建第一篇
                  </button>
                </div>
              )}
              {groupedNotes.map((g) => (
                <div key={g.key} className="note-group">
                  <div className="note-group-head">
                    {BUCKET_LABELS[g.key]}
                    <span className="note-group-count">{g.items.length}</span>
                  </div>
                  <ul className="note-list">
                    {g.items.map((n) => (
                      <li
                        key={n.path}
                        className={n.path === currentPath ? "active" : ""}
                        onClick={() => openNote(n.path)}
                      >
                        <span className="note-title">{n.title}</span>
                        <span className="note-time">{fmtTime(n.modified_at)}</span>
                      </li>
                    ))}
                  </ul>
                </div>
              ))}
            </div>
          )}
        </aside>

        <SidePanel
          open={panelOpen}
          tab={panelTab}
          currentPath={currentPath}
          onTabChange={setPanelTab}
          onClose={() => setPanelOpen(false)}
          onLoadTags={loadTags}
          onLoadByTag={loadByTag}
          onLoadBacklinks={loadBacklinks}
          onLoadAttachments={loadAttachments}
          onNormalizeAttachments={normalizeAttachments}
          onLoadOrphans={loadOrphanAttachments}
          onDeleteOrphan={deleteOrphanAttachment}
          onInsertAttachment={insertAttachmentMd}
          onLoadTrash={loadTrash}
          onRestore={restoreTrash}
          onOpenNote={openNote}
          onNotesChanged={refreshNotes}
        />

        <section className="editor-area">
          {currentPath ? (
            <>
              <div className="editor-toolbar">
                <span className="editor-path" title={currentPath}>
                  {currentPath}
                </span>
                <div className="toolbar-actions">
                  {/* M13：保存改为手动，必须给一个看得见的入口。
                      Ctrl+S 仍然有效，但不能只靠快捷键——用户不会去猜。 */}
                  {/* 常驻而不是「脏了才出现」：按钮消失会让右边一排按钮整体左移，
                      用户点完保存紧接着要点「插入附件」就会点错位置。
                      宽度用 CSS 固定住，三种文案（保存/保存中…/已保存）都不改变布局。 */}
                  <button
                    className={`save-btn${saveState === "dirty" ? " primary-btn" : " ghost-btn"}`}
                    onClick={saveNow}
                    disabled={busy || saveState === "saving"}
                    title="保存（Ctrl/Cmd+S）"
                  >
                    {saveState === "saving" ? "保存中…" : saveState === "dirty" ? "保存" : "已保存"}
                  </button>
                  <button
                    className="ghost-btn"
                    onClick={insertAttachmentFromDialog}
                    disabled={busy}
                    title="插入图片或文件（也可以直接粘贴/拖拽到正文里）"
                  >
                    插入附件
                  </button>
                  <button className="ghost-btn" onClick={() => setShowHistory(true)}>
                    历史
                  </button>
                  <button className="ghost-btn danger" onClick={deleteNote}>
                    删除
                  </button>
                </div>
              </div>
              <FormatToolbar
                disabled={busy}
                run={(command) => editorRef.current?.run(command)}
                canUndo={historyState.canUndo}
                canRedo={historyState.canRedo}
                onUndo={() => editorRef.current?.undo()}
                onRedo={() => editorRef.current?.redo()}
              />
              <div
                className={dragOver ? "editor-body drag-over" : "editor-body"}
                onDragOver={(e) => {
                  // 只有拖文件进来才高亮，拖选文字不打扰
                  if (e.dataTransfer.types.includes("Files")) {
                    e.preventDefault();
                    setDragOver(true);
                  }
                }}
                onDragLeave={() => setDragOver(false)}
                onDrop={() => setDragOver(false)}
              >
                <MarkdownEditor
                  key={`${currentPath}:${editorEpoch}`}
                  ref={editorRef}
                  initialDoc={content}
                  vaultRoot={vault?.root ?? null}
                  notePath={currentPath}
                  onChange={handleChange}
                  onWikiLink={onWikiLink}
                  onPasteFiles={importFiles}
                  onPasteImageSources={importImageSources}
                  historyStore={historyStore}
                  historyKey={currentPath ?? undefined}
                  onHistoryChange={onEditorHistoryChange}
                  onContextMenu={setCtxMenu}
                  onCursor={setCursorOffset}
                />
              </div>
            </>
          ) : (
            <div className="editor-empty">从左侧选择一篇笔记，或新建一篇</div>
          )}
        </section>
      </div>

      {/* 状态栏：写作时最常确认的三件事。
          字数用「字」为单位（中英文都按字/词计），不用 bytes 吓人。 */}
      <footer className="status-bar">
        <span className="status-left">
          {currentPath ? (
            <>
              <span>{counts.words} 字</span>
              <span className="status-sep">·</span>
              <span>{counts.chars} 字符</span>
            </>
          ) : (
            <span>{notes.length} 篇笔记</span>
          )}
        </span>
        <span className="status-right">
          {/* 字号：直接写在状态栏里，写作时想调就调，不用翻设置面板 */}
          <span className="font-scale">
            <button
              className="font-scale-btn"
              onClick={() => setFontScale(clampScale(fontScale - 0.1))}
              title="正文字号变小"
              aria-label="正文字号变小"
            >
              A−
            </button>
            <span className="font-scale-value">{Math.round(fontScale * 100)}%</span>
            <button
              className="font-scale-btn"
              onClick={() => setFontScale(clampScale(fontScale + 0.1))}
              title="正文字号变大"
              aria-label="正文字号变大"
            >
              A+
            </button>
          </span>
          <span className="status-sep">·</span>
          <span className="status-save">
            {saveState === "dirty"
              ? "有未保存修改"
              : saveState === "saving"
              ? "保存中…"
              : "已保存"}
          </span>
          <span className="status-sep">·</span>
          <span className="status-root" title={vault.root}>
            {vault.root.split(/[\\/]/).filter(Boolean).pop()}
          </span>
        </span>
      </footer>

      {showSyncPanel && (
        <div className="sync-panel">
          <div className="sync-panel-head">
            <span>同步设置</span>
            <button className="ghost-btn" onClick={() => setShowSyncPanel(false)}>
              关闭
            </button>
          </div>
          <div className="sync-modes">
            <label>
              <input
                type="radio"
                name="syncMode"
                checked={syncMode === "webdav"}
                onChange={() => setSyncMode("webdav")}
              />
              WebDAV 服务器
            </label>
            <label>
              <input
                type="radio"
                name="syncMode"
                checked={syncMode === "local"}
                onChange={() => setSyncMode("local")}
              />
              本地同步目录
            </label>
          </div>

          {syncMode === "webdav" ? (
            <div className="sync-form">
              <input
                placeholder="WebDAV 地址（如 https://dav.example.com/remote.php/dav/）"
                value={webdavUrl}
                onChange={(e) => setWebdavUrl(e.target.value)}
              />
              <input
                placeholder="用户名"
                value={webdavUser}
                onChange={(e) => setWebdavUser(e.target.value)}
              />
              <input
                type="password"
                placeholder="密码"
                value={webdavPass}
                onChange={(e) => setWebdavPass(e.target.value)}
              />
            </div>
          ) : (
            <p className="sync-hint">
              点击「开始同步」后选择一个本地文件夹（如第三方网盘同步目录或映射盘）。
            </p>
          )}

          <div className="e2ee-block">
            <label className="e2ee-toggle">
              <input
                type="checkbox"
                checked={!!e2ee?.enabled}
                disabled={e2eeBusy}
                onChange={(e) => toggleE2ee(e.target.checked)}
              />
              启用端到端加密（R9，可选）
            </label>
            {e2ee?.enabled ? (
              <>
                <input
                  type="password"
                  placeholder="加密口令（各设备必须一致）"
                  value={e2eePassword}
                  onChange={(e) => setE2eePassword(e.target.value)}
                />
                <p className="sync-hint">
                  远端与同步目录里只存放密文；本地 <code>.md</code> 保持明文。
                  口令不会被保存，每次同步需重新输入。口令丢失将无法解密云端数据。
                </p>
              </>
            ) : (
              <p className="sync-hint">
                关闭时以明文 CRDT 快照同步。开启后仅作用于 CRDT 更新层，不绑定传输方式。
              </p>
            )}
          </div>

          {/* R9：版本历史加密的解锁入口（密钥只在内存，重启后需重新解锁） */}
          {e2ee?.enabled && (
            <div className="e2ee-block history-unlock-block">
              <div className="history-unlock-head">
                <strong>版本历史加密</strong>
                <span
                  className={
                    historyUnlocked
                      ? "lock-badge lock-badge-on"
                      : "lock-badge lock-badge-off"
                  }
                >
                  {historyUnlocked ? "已解锁" : "未解锁"}
                </span>
              </div>
              {historyUnlocked ? (
                <>
                  <p className="sync-hint">
                    历史快照以密文存储，本会话已解锁可直接预览与恢复。
                  </p>
                  <button
                    className="ghost-btn"
                    onClick={lockHistory}
                    disabled={historyUnlockBusy}
                  >
                    立即锁定
                  </button>
                </>
              ) : (
                <>
                  <input
                    type="password"
                    placeholder="用同一个口令解锁版本历史"
                    value={historyPassword}
                    onChange={(e) => setHistoryPassword(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") unlockHistory();
                    }}
                  />
                  <button
                    className="ghost-btn"
                    onClick={unlockHistory}
                    disabled={historyUnlockBusy}
                  >
                    {historyUnlockBusy ? "解锁中…" : "解锁历史"}
                  </button>
                  <p className="sync-hint">
                    未解锁期间不会写入新快照（宁可不记录，也不落明文）。
                    解锁时会把旧的明文快照就地转成密文。
                  </p>
                </>
              )}
            </div>
          )}

          <button className="primary-btn" onClick={doSync} disabled={syncing}>
            {syncing ? "同步中…" : "开始同步"}
          </button>
          {syncResult && <p className="sync-result">{syncResult}</p>}
        </div>
      )}

      {showHistory && currentPath && (
        <HistoryPanel
          path={currentPath}
          onList={historyList}
          onRead={historyRead}
          onRestore={historyRestore}
          onMark={historyMark}
          onSnap={historySnap}
          onRestored={onRestored}
          onClose={() => setShowHistory(false)}
        />
      )}

      <CaptureOverlay
        open={captureOpen}
        initialText={captureSeed}
        onSubmit={submitCapture}
        onClose={() => {
          setCaptureOpen(false);
          setCaptureSeed("");
        }}
      />

      <SavePrompt
        open={savePrompt !== null}
        name={savePrompt?.name ?? ""}
        reason={savePrompt?.reason ?? ""}
        onChoose={onSaveChoice}
      />

      <FormatContextMenu
        state={ctxMenu}
        run={(command) => editorRef.current?.run(command)}
        onClose={() => setCtxMenu(null)}
      />

      <LanPanel open={showLanPanel} onClose={() => setShowLanPanel(false)} />

      {error && (
        <div className="toast" onClick={() => setError("")}>
          {error}
        </div>
      )}
    </main>
  );
}

export default App;
