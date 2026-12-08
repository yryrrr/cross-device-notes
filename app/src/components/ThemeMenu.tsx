import { useEffect, useRef, useState } from "react";
import { THEMES } from "../themes";

/**
 * 主题选择器。
 *
 * 原来是原生 `<select>`，七套主题名字都带「·」和一句提示，挤在一起根本看不出
 * 差别——而主题本来就是「看着选」的东西。改成带色块预览的弹出菜单：
 * 每一项画三块色（背景 / 正文 / 强调色），一眼能看出是深是浅、是暖是冷。
 *
 * 面板用 `position: fixed` + 按钮 getBoundingClientRect 定位（不用 absolute）：
 * header 有 `overflow` 与堆叠上下文，absolute 会被裁掉。
 */
export function ThemeMenu({
  theme,
  onChange,
}: {
  theme: string;
  onChange: (id: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [anchor, setAnchor] = useState({ left: 0, top: 0 });
  const btnRef = useRef<HTMLButtonElement>(null);

  // 打开时算位置：右对齐到按钮右边缘，距按钮底 6px
  useEffect(() => {
    if (!open || !btnRef.current) return;
    const r = btnRef.current.getBoundingClientRect();
    const width = 248;
    const left = Math.max(8, Math.min(r.right - width, window.innerWidth - width - 8));
    setAnchor({ left, top: r.bottom + 6 });
  }, [open]);

  // 点别处 / Esc / 滚动都关掉，避免面板挂在半空
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (btnRef.current?.contains(t)) return;
      if ((t as HTMLElement).closest?.(".theme-menu")) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    window.addEventListener("resize", () => setOpen(false), { once: true });
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const current = THEMES.find((t) => t.id === theme) ?? THEMES[0];
  const groups: Array<{ label: string; kind: "light" | "dark" }> = [
    { label: "浅色", kind: "light" },
    { label: "深色", kind: "dark" },
  ];

  return (
    <>
      <button
        ref={btnRef}
        className="ghost-btn theme-btn"
        onClick={() => setOpen((o) => !o)}
        title={`外观主题：${current.label}`}
        aria-haspopup="menu"
        aria-expanded={open}
      >
        {/* 三块小色点当按钮图标，等于把当前主题「戴」在头上 */}
        <span className="theme-swatches" aria-hidden="true">
          <i style={{ background: current.swatch[0] }} />
          <i style={{ background: current.swatch[1] }} />
          <i style={{ background: current.swatch[2] }} />
        </span>
        主题
      </button>

      {open && (
        <div
          className="theme-menu"
          role="menu"
          style={{ left: anchor.left, top: anchor.top }}
        >
          {groups.map((g) => (
            <div key={g.kind}>
              <div className="theme-menu-group">{g.label}</div>
              {THEMES.filter((t) => t.kind === g.kind).map((t) => (
                <button
                  key={t.id}
                  role="menuitemradio"
                  aria-checked={t.id === theme}
                  className={
                    t.id === theme ? "theme-item theme-item-active" : "theme-item"
                  }
                  onClick={() => {
                    onChange(t.id);
                    setOpen(false);
                  }}
                >
                  <span className="theme-swatches" aria-hidden="true">
                    <i style={{ background: t.swatch[0] }} />
                    <i style={{ background: t.swatch[1] }} />
                    <i style={{ background: t.swatch[2] }} />
                  </span>
                  <span className="theme-item-text">
                    <span className="theme-item-label">{t.label}</span>
                    <span className="theme-item-hint">{t.hint}</span>
                  </span>
                  {t.id === theme && <span className="theme-item-check">✓</span>}
                </button>
              ))}
            </div>
          ))}
        </div>
      )}
    </>
  );
}
