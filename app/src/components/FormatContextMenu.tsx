import { useLayoutEffect, useRef, useState } from "react";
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
import {
  tableAddColumn,
  tableAddRow,
  tableAlign,
  tableCopyHtml,
  tableCopyMarkdown,
  tableDeleteColumn,
  tableDeleteRow,
  tableDeleteTable,
  tableFormat,
  tableMoveColumn,
  tableMoveRow,
} from "./tableCommands";

/**
 * 编辑器右键菜单。
 *
 * 不用 CodeMirror 的 `contextmenu` DOM 事件 + 自绘菜单，是因为要保证
 * 「菜单项执行命令时编辑器的选区还在」——点击菜单会让编辑器失焦、
 * 选区折叠，命令就找不到要格式化的文字了。所以菜单项统一在
 * `onMouseDown` 里 `preventDefault()`，抢在浏览器把焦点移走之前执行。
 */

export interface MenuItem {
  /** 分组：相邻同组项之间画一条分割线 */
  group: number;
  label: string;
  /** 右对齐显示的快捷键提示 */
  hint?: string;
  command: (view: EditorView) => boolean;
}

export const CONTEXT_MENU_ITEMS: MenuItem[] = [
  { group: 0, label: "粗体", hint: "Ctrl+B", command: toggleBold },
  { group: 0, label: "斜体", hint: "Ctrl+I", command: toggleItalic },
  { group: 0, label: "删除线", hint: "Ctrl+Shift+X", command: toggleStrike },
  { group: 0, label: "行内代码", hint: "Ctrl+E", command: toggleInlineCode },
  { group: 0, label: "链接", hint: "Ctrl+K", command: insertLink },

  { group: 1, label: "标题 1", hint: "Ctrl+1", command: setHeading(1) },
  { group: 1, label: "标题 2", hint: "Ctrl+2", command: setHeading(2) },
  { group: 1, label: "标题 3", hint: "Ctrl+3", command: setHeading(3) },
  { group: 1, label: "正文", hint: "Ctrl+0", command: setHeading(0) },

  { group: 2, label: "无序列表", hint: "Ctrl+Shift+8", command: toggleBulletList },
  { group: 2, label: "有序列表", hint: "Ctrl+Shift+7", command: toggleOrderedList },
  { group: 2, label: "任务列表", hint: "Ctrl+Shift+9", command: toggleTaskList },
  { group: 2, label: "引用", hint: "Ctrl+Shift+Q", command: toggleQuote },

  { group: 3, label: "代码块", hint: "Ctrl+Shift+K", command: insertCodeBlock },
  { group: 3, label: "表格 3×2", hint: "Ctrl+T", command: insertTable() },
  { group: 3, label: "公式", hint: "Ctrl+Shift+M", command: insertMath },
  { group: 3, label: "分割线", hint: "Ctrl+Shift+H", command: insertHr },
];

/**
 * 表格内才出现的菜单项（第 4 组，画在最后）。
 *
 * 为什么不并进 `CONTEXT_MENU_ITEMS`：表格操作在非表格位置点了没有反应，
 * 菜单里常驻一堆点不动的项只会干扰。由调用方判断「光标是否在表格里」，
 * 在时才把这一组接到菜单末尾。
 */
export const TABLE_MENU_ITEMS: MenuItem[] = [
  { group: 4, label: "上方插入行", command: tableAddRow("above") },
  { group: 4, label: "下方插入行", command: tableAddRow("below") },
  { group: 4, label: "删除本行", command: tableDeleteRow },
  { group: 4, label: "上移本行", command: tableMoveRow("up") },
  { group: 4, label: "下移本行", command: tableMoveRow("down") },
  { group: 4, label: "左侧插入列", command: tableAddColumn("left") },
  { group: 4, label: "右侧插入列", command: tableAddColumn("right") },
  { group: 4, label: "删除本列", command: tableDeleteColumn },
  { group: 4, label: "左移本列", command: tableMoveColumn("left") },
  { group: 4, label: "右移本列", command: tableMoveColumn("right") },
  { group: 4, label: "整表对齐", command: tableFormat },
  { group: 4, label: "本列左对齐", command: tableAlign("left") },
  { group: 4, label: "本列居中", command: tableAlign("center") },
  { group: 4, label: "本列右对齐", command: tableAlign("right") },
  { group: 4, label: "复制为 Markdown", command: tableCopyMarkdown },
  { group: 4, label: "复制为 HTML", command: tableCopyHtml },
  { group: 4, label: "删除整张表", command: tableDeleteTable },
];

export interface ContextMenuState {
  x: number;
  y: number;
  /**
   * 右键位置是否落在表格里。
   *
   * 为什么由编辑器在右键那一刻算好、而不是让上层拿 content 字符串去猜：
   * App 手里的 `content` 是防抖后的副本，刚插入的表格可能还没同步过来，
   * 而 `cursorOffset` 也是上一次光标回调的值 —— 两者都可能滞后一步。
   * 编辑器直接 `tableBlockAt(view.state, at)` 是当时唯一的真相。
   */
  inTable?: boolean;
}

/**
 * 右键菜单组件。
 * @param state 菜单位置（null 表示不显示）
 * @param run   把命令交给编辑器执行
 * @param onClose 关闭回调
 */
export function FormatContextMenu(props: {
  state: ContextMenuState | null;
  run: (command: (view: EditorView) => boolean) => void;
  onClose: () => void;
}) {
  const { state, run, onClose } = props;
  const menuRef = useRef<HTMLDivElement | null>(null);
  // 菜单高度随表格菜单项增减而变（非表格 16 项、表格 33 项），开之前算不出来，
  // 所以先按原点渲染、量完实际高度再夹回视口。不做这一步，靠近窗口底部右键时
  // 菜单会整个落到底边之外 —— 看得见半截、点不到下半截。
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);

  useLayoutEffect(() => {
    if (!state) {
      setPos(null);
      return;
    }
    const el = menuRef.current;
    if (!el) {
      // 首帧 ref 还没挂上：先按原点摆，下一帧量完再修正
      setPos({ left: state.x, top: state.y });
      return;
    }
    const margin = 8;
    const rect = el.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    // 放不下就往上/往左翻，而不是硬贴着指针 —— 菜单永远整体留在视口内
    const left =
      state.x + rect.width > vw - margin
        ? Math.max(margin, state.x - rect.width)
        : Math.max(margin, state.x);
    const top =
      state.y + rect.height > vh - margin
        ? Math.max(margin, vh - rect.height - margin)
        : Math.max(margin, state.y);
    setPos({ left, top });
    // 依赖 state 对象本身：每次右键都是新对象，位置和 inTable 都可能变
  }, [state]);

  if (!state) return null;

  const items = state.inTable ? [...CONTEXT_MENU_ITEMS, ...TABLE_MENU_ITEMS] : CONTEXT_MENU_ITEMS;
  let lastGroup = -1;
  return (
    <>
      {/* 透明遮罩：点空白处关闭，同时挡住底下的误点击 */}
      <div className="ctx-menu-backdrop" onMouseDown={onClose} onContextMenu={(e) => e.preventDefault()} />
      <div
        ref={menuRef}
        className="ctx-menu"
        style={{ left: pos?.left ?? state.x, top: pos?.top ?? state.y }}
        onContextMenu={(e) => e.preventDefault()}
      >
        {items.map((item) => {
          const divider = lastGroup !== -1 && item.group !== lastGroup;
          lastGroup = item.group;
          return (
            <div key={item.label}>
              {divider && <div className="ctx-menu-divider" />}
              <button
                className="ctx-menu-item"
                // 关键：mousedown 就执行，早于浏览器的焦点转移
                onMouseDown={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  run(item.command);
                  onClose();
                }}
              >
                <span>{item.label}</span>
                {item.hint && <span className="ctx-menu-hint">{item.hint}</span>}
              </button>
            </div>
          );
        })}
      </div>
    </>
  );
}
