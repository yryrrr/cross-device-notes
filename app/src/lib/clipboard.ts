/**
 * 复制到剪贴板（桌面 / Android 原生桥 / 浏览器三条路都要能走通）。
 *
 * 为什么不直接用 `navigator.clipboard`：
 * - Tauri 的 WebView2 里 `navigator.clipboard.writeText` 在非安全上下文（`tauri://`、
 *   `http://tauri.localhost` 之外的自定义协议）会被静默拒绝，只抛一个 DOMException；
 * - Android WebView 同理，且需要用户手势，异步链一长就失效；
 * - 所以保留 `execCommand("copy")` 这条老路作为兜底 —— 它在这两个 WebView 里都还能用。
 */

interface NativeClipboard {
  copyText?: (text: string) => void;
}

/** 复制一段文本；返回是否成功（失败时调用方自己给提示，不要静默）。 */
export async function copyToClipboard(text: string): Promise<boolean> {
  // ① Android 原生桥：最可靠，走系统剪贴板，不受 WebView 安全上下文限制
  const native = (window as unknown as { noteAppAndroid?: NativeClipboard }).noteAppAndroid;
  if (native?.copyText) {
    try {
      native.copyText(text);
      return true;
    } catch {
      /* 落到下一条路 */
    }
  }

  // ② 标准异步 API
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    /* 落到下一条路 */
  }

  // ③ 兜底：临时 textarea + execCommand
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "");
    ta.style.position = "fixed";
    ta.style.top = "-1000px";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    ta.setSelectionRange(0, ta.value.length);
    const ok = document.execCommand("copy");
    ta.remove();
    return ok;
  } catch {
    return false;
  }
}
