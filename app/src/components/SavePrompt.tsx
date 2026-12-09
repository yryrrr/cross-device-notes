import { useCallback, useEffect, useRef } from "react";

/** 三选一结果：保存 / 不保存 / 取消 */
export type SaveChoice = "save" | "discard" | "cancel";

interface SavePromptProps {
  open: boolean;
  /** 待保存笔记的标题或路径，用来告诉用户改的是哪一篇 */
  name: string;
  /** 关闭原因：「关闭窗口」「切换笔记」等，直接进文案 */
  reason: string;
  /** 用户点完之后回调；调用方负责把它转成 resolve */
  onChoose: (choice: SaveChoice) => void;
}

/**
 * 未保存修改的三选一确认框。
 *
 * 为什么不用 `window.confirm`：它只有「确定 / 取消」两态，映射不到
 * 「保存 / 不保存 / 取消」三种意图。硬套的话，用户想「取消本次关闭」
 * 和想「放弃修改」会点到同一个按钮上，而这两种选择的后果相反
 * （一个关窗、一个丢内容），所以必须自己画。
 *
 * 为什么不用 Tauri 的 dialog 插件：它的 `ask`/`confirm` 同样是两态，
 * `message` 只能塞一段文字，做不出三个按钮。
 */
export default function SavePrompt({ open, name, reason, onChoose }: SavePromptProps) {
  const saveBtn = useRef<HTMLButtonElement>(null);

  // 打开时把焦点放在「保存」上：这是最安全也最常用的选择，
  // 直接回车就等于保存 —— 手滑按到回车不会被当成「丢弃」。
  useEffect(() => {
    if (!open) return;
    const timer = setTimeout(() => saveBtn.current?.focus(), 20);
    return () => clearTimeout(timer);
  }, [open]);

  const onKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onChoose("cancel");
      }
    },
    [onChoose]
  );

  if (!open) return null;

  return (
    <div className="saveprompt-backdrop" onKeyDown={onKeyDown}>
      <div className="saveprompt-box" role="dialog" aria-modal="true" aria-labelledby="saveprompt-title">
        <div className="saveprompt-title" id="saveprompt-title">
          保存对「{name}」的修改？
        </div>
        <div className="saveprompt-body">
          {reason}前需要决定这份未保存的内容怎么处理。
        </div>
        <div className="saveprompt-actions">
          {/* 取消排最左：它是「什么都没发生」的那条路，位置越靠近阅读起点越安全 */}
          <button className="ghost-btn" onClick={() => onChoose("cancel")} title="不关闭，回到编辑">
            取消
          </button>
          <span className="saveprompt-spacer" />
          <button className="ghost-btn danger" onClick={() => onChoose("discard")} title="丢弃这次的修改">
            不保存
          </button>
          <button className="primary-btn" ref={saveBtn} onClick={() => onChoose("save")} title="保存后继续（回车）">
            保存
          </button>
        </div>
      </div>
    </div>
  );
}
