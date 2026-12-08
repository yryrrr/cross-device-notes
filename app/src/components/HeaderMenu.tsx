import { useEffect, useRef, useState } from "react";

export interface HeaderAction {
  /** 显示文字 */
  label: string;
  /** 悬停说明（桌面端按钮的 title） */
  title?: string;
  onClick: () => void;
  disabled?: boolean;
  /** 忙碌时要换的文案（如「同步中…」），桌面端按钮也用它 */
  activeLabel?: string;
}

/**
 * 移动端顶栏的「更多」菜单。
 *
 * 桌面端 header 里并排摆了九个按钮（捕捉/标签/反链/附件/回收站/导出/同步/
 * 局域网/主题），在 390px 宽的手机上会折成两行还被裁掉。手机上改成只留
 * 一个 `⋯` 按钮，其余操作收进这个弹出菜单。
 *
 * 定位与 ThemeMenu 同一套做法：`position: fixed` + `getBoundingClientRect`，
 * 不用 absolute —— header 有 overflow 和堆叠上下文，absolute 会被裁。
 */
export function HeaderMenu({ actions }: { actions: HeaderAction[] }) {
  const [open, setOpen] = useState(false);
  const [anchor, setAnchor] = useState({ left: 0, top: 0 });
  const btnRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open || !btnRef.current) return;
    const r = btnRef.current.getBoundingClientRect();
    const width = 208;
    const left = Math.max(8, Math.min(r.right - width, window.innerWidth - width - 8));
    setAnchor({ left, top: r.bottom + 6 });
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (btnRef.current?.contains(t)) return;
      if ((t as HTMLElement).closest?.(".header-menu")) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    const onResize = () => setOpen(false);
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", onResize);
    };
  }, [open]);

  return (
    <>
      <button
        ref={btnRef}
        className="ghost-btn header-menu-btn"
        onClick={() => setOpen((o) => !o)}
        title="更多操作"
        aria-label="更多操作"
        aria-haspopup="menu"
        aria-expanded={open}
      >
        ⋯
      </button>

      {open && (
        <div
          className="header-menu"
          role="menu"
          style={{ left: anchor.left, top: anchor.top }}
        >
          {actions.map((a) => (
            <button
              key={a.label}
              role="menuitem"
              className="header-menu-item"
              disabled={a.disabled}
              title={a.title}
              onClick={() => {
                setOpen(false);
                a.onClick();
              }}
            >
              {a.activeLabel ?? a.label}
            </button>
          ))}
        </div>
      )}
    </>
  );
}
