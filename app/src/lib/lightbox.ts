/**
 * 全屏预览（灯箱）：图表 / 图片放大查看。
 *
 * 为什么不用弹窗库：只需要「铺满、可缩放、可关闭」三件事，
 * 自己的 DOM 反而能精确控制样式（主题变量、移动端手势区域），也不会
 * 因为第三方库的 portal 容器被 `overflow: hidden` 的祖先裁掉。
 *
 * 交互约定：
 * - 单击空白处 / Esc / 右上角 × → 关闭
 * - 滚轮（或触控板双指）→ 以 1.15 倍步进缩放，范围 0.2x–8x
 * - 拖动 → 平移（放大后看图表局部）
 * - 双击 → 复位到「适应窗口」
 */

type Kind = "svg" | "img";

let active: { destroy: () => void } | null = null;

export function openLightbox(kind: Kind, payload: string, alt = ""): void {
  // 同一时刻只保留一个灯箱，避免叠出好几层遮罩后 Esc 只关掉最上面那个
  active?.destroy();

  const overlay = document.createElement("div");
  overlay.className = "lightbox";

  const stage = document.createElement("div");
  stage.className = "lightbox-stage";
  overlay.appendChild(stage);

  let node: HTMLElement;
  if (kind === "svg") {
    // SVG 直接内联插入：保留自身的 viewBox 与主题配色，缩放时是矢量的不会糊
    const holder = document.createElement("div");
    holder.className = "lightbox-svg";
    holder.innerHTML = payload;
    node = holder;
  } else {
    const img = document.createElement("img");
    img.className = "lightbox-img";
    img.src = payload;
    img.alt = alt;
    node = img;
  }
  stage.appendChild(node);

  const close = document.createElement("button");
  close.type = "button";
  close.className = "lightbox-close";
  close.textContent = "×";
  close.title = "关闭（Esc）";
  overlay.appendChild(close);

  const bar = document.createElement("div");
  bar.className = "lightbox-bar";
  const zoomOut = document.createElement("button");
  zoomOut.type = "button";
  zoomOut.textContent = "−";
  zoomOut.title = "缩小";
  const zoomLabel = document.createElement("span");
  zoomLabel.className = "lightbox-zoom";
  const zoomIn = document.createElement("button");
  zoomIn.type = "button";
  zoomIn.textContent = "+";
  zoomIn.title = "放大";
  const reset = document.createElement("button");
  reset.type = "button";
  reset.textContent = "适应窗口";
  reset.title = "复位（双击画面也行）";
  bar.append(zoomOut, zoomLabel, zoomIn, reset);
  overlay.appendChild(bar);

  let scale = 1;
  let x = 0;
  let y = 0;

  const apply = () => {
    node.style.transform = `translate(${x}px, ${y}px) scale(${scale})`;
    zoomLabel.textContent = `${Math.round(scale * 100)}%`;
  };
  const setScale = (next: number, cx?: number, cy?: number) => {
    const clamped = Math.min(8, Math.max(0.2, next));
    if (cx !== undefined && cy !== undefined) {
      // 以光标处为锚点缩放：光标下的那一点保持不动，符合看图习惯
      const rect = overlay.getBoundingClientRect();
      const px = cx - rect.left - rect.width / 2;
      const py = cy - rect.top - rect.height / 2;
      const ratio = clamped / scale;
      x = px - (px - x) * ratio;
      y = py - (py - y) * ratio;
    }
    scale = clamped;
    apply();
  };

  const onWheel = (e: WheelEvent) => {
    e.preventDefault();
    setScale(scale * (e.deltaY < 0 ? 1.15 : 1 / 1.15), e.clientX, e.clientY);
  };

  const onPointerDown = (e: PointerEvent) => {
    if ((e.target as HTMLElement).closest("button")) return;
    let lastX = e.clientX;
    let lastY = e.clientY;
    let moved = false;
    const move = (ev: PointerEvent) => {
      if (Math.abs(ev.clientX - lastX) + Math.abs(ev.clientY - lastY) > 2) moved = true;
      x += ev.clientX - lastX;
      y += ev.clientY - lastY;
      lastX = ev.clientX;
      lastY = ev.clientY;
      apply();
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      // 没拖动过 = 单击：点空白处关闭（点在图上不关，方便缩放后继续看）
      if (!moved && e.target === overlay) destroy();
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      destroy();
    }
  };

  function destroy() {
    window.removeEventListener("keydown", onKey, true);
    overlay.remove();
    active = null;
  }

  zoomIn.addEventListener("click", () => setScale(scale * 1.25));
  zoomOut.addEventListener("click", () => setScale(scale / 1.25));
  reset.addEventListener("click", () => {
    scale = 1;
    x = 0;
    y = 0;
    apply();
  });
  close.addEventListener("click", destroy);
  overlay.addEventListener("wheel", onWheel, { passive: false });
  overlay.addEventListener("pointerdown", onPointerDown);
  overlay.addEventListener("dblclick", () => {
    scale = 1;
    x = 0;
    y = 0;
    apply();
  });
  // 捕获阶段：抢在编辑器/全局快捷键之前，否则 Esc 会被上层当「退出编辑」吃掉
  window.addEventListener("keydown", onKey, true);

  document.body.appendChild(overlay);
  apply();
  active = { destroy };
}
