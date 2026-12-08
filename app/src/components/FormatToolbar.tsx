/**
 * 编辑器格式工具栏。
 *
 * 每个按钮都只做一件事：把对应的命令交给编辑器执行（`editorRef.run(cmd)`），
 * 与键盘快捷键走的是同一批实现（markdownCommands.ts），避免「按钮和快捷键行为不一致」。
 *
 * 图标一律用文字/符号而不引第三方图标库：安装包已经 4.7MB，为十几个图标
 * 再加一个图标库不划算，且符号本身能被辅助技术读出。
 */
import type { EditorView } from "@codemirror/view";
import {
  insertCodeBlock,
  insertHr,
  insertLink,
  insertMath,
  insertTable,
  setHeading,
  toggleBold,
  toggleBulletList,
  toggleInlineCode,
  toggleItalic,
  toggleOrderedList,
  toggleQuote,
  toggleStrike,
  toggleTaskList,
} from "./markdownCommands";

export type EditorCommand = (view: EditorView) => boolean;

interface FormatToolbarProps {
  run: (command: EditorCommand) => void;
  disabled?: boolean;
  /** 撤销栈还有没有东西可撤；false 时按钮置灰（但快捷键仍然交给编辑器自己判断） */
  canUndo?: boolean;
  canRedo?: boolean;
  onUndo?: () => void;
  onRedo?: () => void;
}

interface ButtonSpec {
  key: string;
  label: string;
  title: string;
  command: EditorCommand;
}

const INLINE_BUTTONS: ButtonSpec[] = [
  { key: "bold", label: "B", title: "粗体（Ctrl+B）", command: toggleBold },
  { key: "italic", label: "I", title: "斜体（Ctrl+I）", command: toggleItalic },
  { key: "strike", label: "S", title: "删除线（Ctrl+Shift+X）", command: toggleStrike },
  { key: "code", label: "</>", title: "行内代码（Ctrl+E）", command: toggleInlineCode },
  { key: "link", label: "🔗", title: "链接（Ctrl+K）", command: insertLink },
];

const BLOCK_BUTTONS: ButtonSpec[] = [
  { key: "quote", label: "❝", title: "引用（Ctrl+Shift+Q）", command: toggleQuote },
  { key: "bullet", label: "•", title: "无序列表（Ctrl+Shift+8）", command: toggleBulletList },
  { key: "ordered", label: "1.", title: "有序列表（Ctrl+Shift+7）", command: toggleOrderedList },
  { key: "task", label: "☑", title: "任务清单（Ctrl+Shift+9）", command: toggleTaskList },
  { key: "codeblock", label: "{ }", title: "代码块（Ctrl+Shift+K）", command: insertCodeBlock },
  { key: "table", label: "▦", title: "插入表格（Ctrl+T）", command: insertTable(3, 2) },
  { key: "math", label: "∑", title: "插入公式（Ctrl+Shift+M）", command: insertMath },
  { key: "hr", label: "―", title: "分割线（Ctrl+Shift+H）", command: insertHr },
];

const HEADING_LEVELS = [0, 1, 2, 3, 4, 5, 6];

export function FormatToolbar({
  run,
  disabled,
  canUndo = false,
  canRedo = false,
  onUndo,
  onRedo,
}: FormatToolbarProps) {
  return (
    <div className="format-toolbar" role="toolbar" aria-label="格式">
      {/* 撤销/重做放在最左边：改字过程中最常按的两个键，位置固定才好盲操。
          置灰只表示「现在按了也没用」，不阻止快捷键——编辑器自己会判断。 */}
      <button
        type="button"
        className="format-btn format-btn-undo"
        title="撤销（Ctrl+Z）"
        aria-label="撤销"
        disabled={disabled || !canUndo}
        onMouseDown={(e) => e.preventDefault()}
        onClick={() => onUndo?.()}
      >
        ↶
      </button>
      <button
        type="button"
        className="format-btn format-btn-redo"
        title="重做（Ctrl+Shift+Z / Ctrl+Y）"
        aria-label="重做"
        disabled={disabled || !canRedo}
        onMouseDown={(e) => e.preventDefault()}
        onClick={() => onRedo?.()}
      >
        ↷
      </button>

      <span className="format-divider" aria-hidden="true" />

      <select
        className="format-select"
        title="段落样式（Ctrl+0 正文，Ctrl+1~6 标题）"
        value=""
        disabled={disabled}
        onChange={(e) => {
          const level = Number(e.target.value);
          if (Number.isNaN(level)) return;
          run(setHeading(level));
          // 选中后立刻归零，让它始终显示「段落样式」而不是被锁在某一级
          e.target.value = "";
        }}
      >
        <option value="">段落样式</option>
        {HEADING_LEVELS.map((level) => (
          <option key={level} value={level}>
            {level === 0 ? "正文" : `标题 ${level}`}
          </option>
        ))}
      </select>

      <span className="format-divider" aria-hidden="true" />

      {INLINE_BUTTONS.map((spec) => (
        <button
          key={spec.key}
          type="button"
          className={`format-btn format-btn-${spec.key}`}
          title={spec.title}
          aria-label={spec.title}
          disabled={disabled}
          // 用 mousedown 阻止默认行为，否则点按钮会让编辑器失焦、选区丢失，
          // 命令执行时就找不到「要加粗的那段文字」了
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => run(spec.command)}
        >
          {spec.label}
        </button>
      ))}

      <span className="format-divider" aria-hidden="true" />

      {BLOCK_BUTTONS.map((spec) => (
        <button
          key={spec.key}
          type="button"
          className={`format-btn format-btn-${spec.key}`}
          title={spec.title}
          aria-label={spec.title}
          disabled={disabled}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => run(spec.command)}
        >
          {spec.label}
        </button>
      ))}
    </div>
  );
}
