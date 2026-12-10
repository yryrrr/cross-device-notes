import { forwardRef, useEffect, useImperativeHandle, useRef } from "react";
import { EditorView, basicSetup } from "codemirror";
import { EditorState, type Extension } from "@codemirror/state";
import { foldState } from "@codemirror/language";
import { historyField, redo, redoDepth, undo, undoDepth } from "@codemirror/commands";
import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import { languages } from "@codemirror/language-data";
import { createMarkdownDecorations, refreshMarkdownDecorations } from "./markdownDecorations";
import { tableBlockAt } from "./tableCommands";
import { TABLE_CONTEXT_POS } from "./tableWidget";
import { editorAppearance } from "./editorTheme";
import { markdownFormatKeymap, markdownSmartKeymap } from "./markdownInputRules";
import { codeFenceAutoClose } from "./codeFenceRules";
import { searchPhrases } from "./searchPhrases";
import "katex/dist/katex.min.css";

interface MarkdownEditorProps {
  /** 初始文档内容 */
  initialDoc?: string;
  /** 内容变化回调（防抖后触发由上层决定） */
  onChange?: (doc: string) => void;
  /** 笔记库根目录，用于解析 Markdown 中的相对图片路径 */
  vaultRoot?: string | null;
  /**
   * 当前笔记相对库根的路径（`周报/50周.md`）。
   *
   * 图片与笔记一起存放（`周报/50周.assets/a.png`），正文里写的是相对**笔记目录**
   * 的路径，所以解析基准是它而不是库根。
   */
  notePath?: string | null;
  /** 点击 `[[wiki-link]]` 时回调目标名（R8） */
  onWikiLink?: (target: string) => void;
  /**
   * 粘贴图片/文件时调用：把原始文件交给上层导入（M4），
   * 返回可直接插入正文的 Markdown 片段列表。
   */
  onPasteFiles?: (files: File[]) => Promise<string[]>;
  /**
   * 粘贴进来的是「图片地址」而非文件时调用（网页/微信/Word 复制常见：
   * 剪贴板里只有一个 `data:` 内联串或 `https://...` 链接）。
   * 上层负责把地址搬进附件目录，返回可插入的 Markdown 片段。
   */
  onPasteImageSources?: (sources: string[]) => Promise<string[]>;
  /** 在正文里点了右键：把屏幕坐标交给上层弹出格式菜单 */
  onContextMenu?: (menu: { x: number; y: number; inTable?: boolean }) => void;
  /** 光标移动回调（字符偏移），大纲靠它高亮当前小节 */
  onCursor?: (offset: number) => void;
  /**
   * 编辑历史存取：切笔记时父组件会销毁并重建编辑器（`key` 变化），
   * 撤销栈默认跟着一起蒸发。这两个钩子让上层按笔记路径保存/恢复撤销栈，
   * 切回来还能继续撤销刚才的改动。
   */
  historyStore?: {
    load: (key: string) => unknown;
    save: (key: string, snapshot: unknown) => void;
  };
  /** 这篇笔记的键（通常是笔记相对路径），与 historyStore 配对使用 */
  historyKey?: string;
  /** 撤销/重做可用状态变化时上报，工具栏据此禁用按钮 */
  onHistoryChange?: (state: { canUndo: boolean; canRedo: boolean }) => void;
}

/** 把编辑器状态压成可跨组件实例存活的普通对象（只序列化撤销栈与折叠状态）。 */
const HISTORY_FIELDS = { history: historyField, fold: foldState };

const IMAGE_EXT_RE = /\.(png|jpe?g|gif|webp|bmp|svg|avif)(\?\S*)?$/i;

/**
 * 判断粘贴进来的纯文本是不是「一张图片的地址」。
 * 太激进的判断会毁掉正常粘链接，所以只认三种强信号：
 * 内联 base64 图、以图片扩展名结尾的外链、微信/搜狗那类带 wx_fmt 的图片直链。
 */
function looksLikeImageSource(text: string): boolean {
  if (!text || /\s/.test(text.trim())) return false;
  const t = text.trim();
  if (t.startsWith("data:image/")) return true;
  if (!/^https?:\/\//i.test(t)) return false;
  return IMAGE_EXT_RE.test(t) || /[?&]wx_fmt=/i.test(t);
}

/** 从剪贴板的 text/html 里抽出 `<img src>`：网页/Word 复制图片就是这么来的。 */
function extractImageSourcesFromHtml(html: string): string[] {
  const out: string[] = [];
  const tagRe = /<img\b[^>]*>/gi;
  let tag: RegExpExecArray | null;
  while ((tag = tagRe.exec(html))) {
    const src = /\bsrc\s*=\s*("([^"]*)"|'([^']*)')/i.exec(tag[0]);
    const value = src ? (src[2] ?? src[3] ?? "").trim() : "";
    if (value && !out.includes(value)) out.push(value);
  }
  return out;
}

interface SavedHistory {
  json: string;
  docLength: number;
}

/** 编辑器对外的命令式接口（拖拽/按钮插入走这里，保证插入点就在光标处）。 */
export interface MarkdownEditorHandle {
  insertMarkdown: (snippet: string) => void;
  focus: () => void;
  /** 执行一个格式化命令（工具栏与快捷键共用同一批实现）。 */
  run: (command: (view: EditorView) => boolean) => void;
  /** 把光标移到指定字符偏移并滚动到可视区中央（大纲跳转用）。 */
  goToOffset: (offset: number) => void;
  /** 撤销一步（含刚插入的图片引用、格式命令等所有文档变更）。 */
  undo: () => void;
  /** 重做一步。 */
  redo: () => void;
  /** 换主题后强制重建装饰（图表 SVG 里的颜色是写死的）。 */
  refreshDecorations: () => void;
}

/**
 * 基于 CodeMirror 6 的 Markdown 编辑器。
 *
 * R2「类 Typora 写作体验」的实现路径：
 * - `markdown()` 提供 Lezer 语法树与基础语法高亮；
 * - `createMarkdownDecorations()` 按语法树挂 `cm-md-*` 类，
 *   实现标题字号、引用边线、代码块底色、表格等宽、任务勾选框、数学公式、图片预览等
 *   **渐进融合**渲染；
 * - 标记符（`#`、`**`、`-`）在非编辑行整段隐藏，光标进入该行时恢复可见，兼顾观感与编辑精度。
 *
 * M4：粘贴/拖拽进来的图片与文件在落盘后替换为 `![](./attachments/<cid>-<名>)`，
 * 且走同一份 `.md` 文本 —— 图片路径是相对路径，换设备、换库目录都不用改。
 *
 * 刻意不做 AST 全量重渲染 —— 文档始终是纯 Markdown 文本，装饰只是视图层叠加。
 */
const MarkdownEditor = forwardRef<MarkdownEditorHandle, MarkdownEditorProps>(
  function MarkdownEditor(
    {
      initialDoc = "",
      onChange,
      vaultRoot = null,
      notePath = null,
      onWikiLink,
      onPasteFiles,
      onPasteImageSources,
      onContextMenu,
      onCursor,
      historyStore,
      historyKey,
      onHistoryChange,
    },
    ref
  ) {
    const containerRef = useRef<HTMLDivElement>(null);
    const viewRef = useRef<EditorView | null>(null);
    const onChangeRef = useRef(onChange);
    onChangeRef.current = onChange;
    // 回调放 ref，切换笔记/新增回调时不必重建编辑器
    const onWikiLinkRef = useRef(onWikiLink);
    onWikiLinkRef.current = onWikiLink;
    const onPasteFilesRef = useRef(onPasteFiles);
    onPasteFilesRef.current = onPasteFiles;
    const onPasteImageSourcesRef = useRef(onPasteImageSources);
    onPasteImageSourcesRef.current = onPasteImageSources;
    const onContextMenuRef = useRef(onContextMenu);
    onContextMenuRef.current = onContextMenu;
    const onCursorRef = useRef(onCursor);
    onCursorRef.current = onCursor;
    const onHistoryChangeRef = useRef(onHistoryChange);
    onHistoryChangeRef.current = onHistoryChange;
    // 存/取撤销栈的函数与键也要放 ref：重建编辑器时才读，不参与依赖
    const historyStoreRef = useRef(historyStore);
    historyStoreRef.current = historyStore;
    const historyKeyRef = useRef(historyKey);
    historyKeyRef.current = historyKey;

    useImperativeHandle(ref, () => ({
      insertMarkdown: (snippet: string) => {
        const view = viewRef.current;
        if (!view) return;
        const { from, to } = view.state.selection.main;
        view.dispatch({
          changes: { from, to, insert: snippet },
          selection: { anchor: from + snippet.length },
        });
        view.focus();
      },
      focus: () => viewRef.current?.focus(),
      run: (command: (view: EditorView) => boolean) => {
        const view = viewRef.current;
        if (view) command(view);
      },
      goToOffset: (offset: number) => {
        const view = viewRef.current;
        if (!view) return;
        const pos = Math.max(0, Math.min(offset, view.state.doc.length));
        view.dispatch({
          selection: { anchor: pos },
          effects: EditorView.scrollIntoView(pos, { y: "center" }),
        });
        view.focus();
      },
      undo: () => {
        const view = viewRef.current;
        if (view) {
          undo(view);
          view.focus();
        }
      },
      redo: () => {
        const view = viewRef.current;
        if (view) {
          redo(view);
          view.focus();
        }
      },
      refreshDecorations: () => {
        // 图表 SVG 的颜色是渲染时写死的，换主题必须重建一次 decoration
        viewRef.current?.dispatch({ effects: refreshMarkdownDecorations.of(null) });
      },
    }));

    useEffect(() => {
      if (!containerRef.current) return;

      const updateListener = EditorView.updateListener.of((update) => {
        if (update.docChanged && onChangeRef.current) {
          onChangeRef.current(update.state.doc.toString());
        }
        // 光标位置单独上报：大纲要跟着走，但不必因为光标移动就重建编辑器
        if (update.selectionSet || update.docChanged) {
          onCursorRef.current?.(update.state.selection.main.head);
        }
        // 撤销栈深度只在事务发生后才变，按需上报给工具栏禁用按钮
        if (update.docChanged || update.transactions.length > 0) {
          const undoable = undoDepth(update.state) > 0;
          const redoable = redoDepth(update.state) > 0;
          onHistoryChangeRef.current?.({ canUndo: undoable, canRedo: redoable });
        }
      });

      // 粘贴 / 拖入：剪贴板或拖拽进来的图片、文件先落盘到附件目录，
      // 再以相对路径插入正文。纯文本粘贴/拖拽不拦截，交给 CodeMirror 默认行为。
      const pasteHandler = EditorView.domEventHandlers({
        paste: (event, view) => {
          const data = event.clipboardData;
          const files = Array.from(data?.files ?? []);
          const fileHandler = onPasteFilesRef.current;
          if (files.length > 0 && fileHandler) {
            event.preventDefault();
            const from = view.state.selection.main.from;
            fileHandler(files)
              .then((snippets) => {
                if (!snippets.length) return;
                const text = snippets.join("\n");
                view.dispatch({
                  changes: { from, insert: text },
                  selection: { anchor: from + text.length },
                });
              })
              .catch(() => {
                /* 错误提示由上层负责，编辑器不抢焦点 */
              });
            return true;
          }

          // 剪贴板里没有文件，但可能「看起来是图片」：
          // ① 网页/Word 复制时只有 text/html 里的 <img src>；
          // ② 直接复制图片地址得到一段纯文本。两种都搬进附件目录，避免正文里
          //    留下会失效的外链（用户要求：图片落盘，防止粘贴图丢失）。
          const sourceHandler = onPasteImageSourcesRef.current;
          if (!sourceHandler) return false;
          const html = data?.getData("text/html") ?? "";
          const plain = (data?.getData("text/plain") ?? "").trim();
          let sources = html ? extractImageSourcesFromHtml(html) : [];
          if (!sources.length && looksLikeImageSource(plain)) sources = [plain];
          if (!sources.length) return false;

          event.preventDefault();
          const from = view.state.selection.main.from;
          sourceHandler(sources)
            .then((snippets) => {
              if (!snippets.length) return;
              const text = snippets.join("\n");
              view.dispatch({
                changes: { from, insert: text },
                selection: { anchor: from + text.length },
              });
            })
            .catch(() => {
              /* 同上 */
            });
          return true;
        },
        dragover: (event) => {
          // 只有拖文件才算「导入」，拖选文字沿用编辑器内置行为
          if (event.dataTransfer?.types.includes("Files")) {
            event.preventDefault();
            return true;
          }
          return false;
        },
        drop: (event, view) => {
          const files = Array.from(event.dataTransfer?.files ?? []);
          const handler = onPasteFilesRef.current;
          if (files.length === 0 || !handler) return false;
          event.preventDefault();
          // 插到鼠标落点，而不是当前光标——拖放的直觉位置
          const at =
            view.posAtCoords({ x: event.clientX, y: event.clientY }) ??
            view.state.selection.main.from;
          handler(files)
            .then((snippets) => {
              if (!snippets.length) return;
              const text = snippets.join("\n");
              view.dispatch({
                changes: { from: at, insert: text },
                selection: { anchor: at + text.length },
              });
            })
            .catch(() => {
              /* 同上 */
            });
          return true;
        },
        // 右键：先把光标落到右键位置（Typora 也是这样，右键的格式作用于你点的段落），
        // 再把坐标交给上层弹菜单。
        // `inTable` 在这里当场算：`tableBlockAt` 读的是 view.state，是这一刻唯一的真相；
        // 交给上层用 content 字符串判断会因为防抖滞后一步，刚插入的表格判不出来。
        contextmenu: (event, view) => {
          const handler = onContextMenuRef.current;
          if (!handler) return false;
          event.preventDefault();
          // 表格 widget 转发过来的事件带着「点的是哪一格」的文档位置。
          // 优先用它：`posAtCoords` 落在表格这种整块饰件上只能返回饰件起点
          // （表头行），拿它当光标会让「删除本行 / 上移本行」全都作用在表头上，
          // 表现就是菜单项点了没反应。
          const hinted = (event as unknown as Record<string, number | undefined>)[TABLE_CONTEXT_POS];
          const at =
            (typeof hinted === "number" ? hinted : undefined) ??
            view.posAtCoords({ x: event.clientX, y: event.clientY }) ??
            view.state.selection.main.from;
          view.dispatch({ selection: { anchor: at } });
          handler({
            x: event.clientX,
            y: event.clientY,
            inTable: tableBlockAt(view.state, at) !== null,
          });
          return true;
        },
      });

      const extensions: Extension = [
        basicSetup,
        markdown({
          base: markdownLanguage,
          codeLanguages: languages,
        }),
        createMarkdownDecorations({
          vaultRoot,
          notePath,
          onWikiLink: (target) => onWikiLinkRef.current?.(target),
        }),
        EditorView.lineWrapping,
        // 外观全走 CSS 变量（editorTheme.ts），换肤时不需要重建或 reconfigure
        editorAppearance,
        // Typora 式「输入即格式化」（``` / $$ / 表格回车自动补结构）与表格 Tab 跳格，
        // 必须压过 markdown() 自带的 Enter 绑定，否则回车继续列表会先吃掉事件
        markdownSmartKeymap,
        // Typora 的格式化快捷键（Mod-B/I/K、Mod-1..6 标题、Mod-Shift-8 列表…）
        markdownFormatKeymap,
        // 打 ``` 的瞬间补上收尾围栏：否则单个未闭合围栏会把后面整篇吞成代码块
        codeFenceAutoClose,
        // 搜索面板中文化：只覆盖文案，不改行为
        searchPhrases,
        updateListener,
        pasteHandler,
      ];

      // 恢复上次离开这篇笔记时的撤销栈：只有正文与保存时完全一致才敢接上，
      // 否则（文件被外部改过 / 同步拉下来新版本）宁可清空，避免撤销把内容改回旧版。
      let state: EditorState | null = null;
      const restoreKey = historyKeyRef.current;
      const store = historyStoreRef.current;
      if (restoreKey && store) {
        const saved = store.load(restoreKey) as SavedHistory | undefined;
        if (saved && saved.docLength === initialDoc.length && saved.json) {
          try {
            const json = JSON.parse(saved.json) as { doc?: string };
            // doc 变了一点都不能接：撤销栈里的位置会错位，宁可重新开始
            if ((json.doc ?? "") === initialDoc) {
              state = EditorState.fromJSON(json, { extensions }, HISTORY_FIELDS);
            }
          } catch {
            state = null; // 存档格式变了就静默丢弃，不影响打开笔记
          }
        }
      }
      if (!state) state = EditorState.create({ doc: initialDoc, extensions });

      const view = new EditorView({
        state,
        parent: containerRef.current,
      });
      viewRef.current = view;
      // 调试钩子：无头探针拿不到 EditorView 实例就没法核对坐标换算（见 tools/probe.mjs）
      (window as unknown as { __noteAppView?: EditorView }).__noteAppView = view;

      return () => {
        // 先抓一份撤销栈再销毁：切到别的笔记再切回来，Ctrl+Z 还能接着撤。
        // 用 try 兜住：序列化失败绝不能影响卸载本身。
        const saveKey = historyKeyRef.current;
        const saveStore = historyStoreRef.current;
        if (saveKey && saveStore) {
          try {
            const json = JSON.stringify(view.state.toJSON(HISTORY_FIELDS));
            saveStore.save(saveKey, { json, docLength: view.state.doc.length });
          } catch {
            /* 忽略：撤销栈丢一次不影响笔记内容 */
          }
        }
        view.destroy();
        viewRef.current = null;
      };
      // initialDoc / vaultRoot 仅在首次挂载时使用，避免外部状态覆盖用户正在输入的内容
      // eslint-disable-next-line react-hooks/exhaustive-deps
    }, []);

    return <div ref={containerRef} className="markdown-editor" />;
  }
);

export default MarkdownEditor;
