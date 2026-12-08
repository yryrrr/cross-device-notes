/**
 * 移动端原生能力桥（Android）。
 *
 * 设计要点：
 * - **可降级**：桌面/浏览器里 `window.noteAppAndroid` 不存在，所有 API 都返回
 *   「不支持」而不是抛错，这样同一份前端代码两端都能跑。
 * - **回调式**：Android 的 SAF 另存/分享是异步的（用户要选位置），前端用 Promise 包一层。
 * - **返回键**：原生侧先问前端 `onBackPressed()`，返回 true 表示「我处理了」。
 *   前端在这里维护一条优先级链：浮层 > 面板 > 编辑态 > 列表，都没有才把返回键交回去。
 */

export interface NativeShareHandlers {
  /** 收到系统分享进来的文本 */
  onSharedText: (text: string) => void;
}

type SaveResolve = (uri: string) => void;
type SaveReject = (reason: string) => void;

interface AndroidBridge {
  isAndroid(): boolean;
  notifyReady(): void;
  takeSharedText(): string;
  toast(message: string): void;
  copyText(text: string): void;
  saveFileWithPicker(path: string, suggestedName: string, mime: string): void;
  shareFile(path: string, mime: string, title: string): void;
}

declare global {
  interface Window {
    noteAppAndroid?: AndroidBridge;
    __noteAppNative?: {
      onSharedText: (text: string) => void;
      onFileSaved: (uri: string) => void;
      onFileSaveFailed: (reason: string) => void;
      onBackPressed: () => boolean;
    };
  }
}

function bridge(): AndroidBridge | undefined {
  return typeof window !== "undefined" ? window.noteAppAndroid : undefined;
}

/** 是否运行在带原生桥的 Android 应用里（浏览器打开移动端页面时为 false）。 */
export function hasNativeBridge(): boolean {
  const b = bridge();
  try {
    return !!b && b.isAndroid();
  } catch {
    return false;
  }
}

/** 弹一个原生 Toast；没有原生桥时静默失败（调用方通常已有页面内提示）。 */
export function nativeToast(message: string): void {
  try {
    bridge()?.toast(message);
  } catch {
    /* 忽略：桥不可用时不影响主流程 */
  }
}

/** 复制文本：优先走原生剪贴板，退回浏览器 API。 */
export async function copyText(text: string): Promise<boolean> {
  const b = bridge();
  if (b) {
    try {
      b.copyText(text);
      return true;
    } catch {
      /* 落到下面 */
    }
  }
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

let saveResolve: SaveResolve | null = null;
let saveReject: SaveReject | null = null;

/**
 * 用 SAF 让用户挑位置保存文件。
 * @param path 应用私有目录里的真实路径（Rust 侧生成）
 * @returns 用户选定的 `content://` URI
 */
export function saveFileWithPicker(
  path: string,
  suggestedName: string,
  mime = "application/zip"
): Promise<string> {
  const b = bridge();
  if (!b) return Promise.reject(new Error("当前环境不支持系统另存"));
  return new Promise<string>((resolve, reject) => {
    saveResolve = resolve;
    saveReject = reject;
    try {
      b.saveFileWithPicker(path, suggestedName, mime);
    } catch (e) {
      saveResolve = null;
      saveReject = null;
      reject(e instanceof Error ? e : new Error(String(e)));
    }
  });
}

/** 调系统分享面板发文件。 */
export function shareFile(path: string, mime: string, title: string): void {
  bridge()?.shareFile(path, mime, title);
}

// ---------- 返回键优先级链 ----------

type BackHandler = () => boolean;
const backHandlers: BackHandler[] = [];

/**
 * 注册一个返回键处理器。**后注册的先执行**（浮层比页面更"上层"）。
 * @returns 取消注册函数
 */
export function pushBackHandler(handler: BackHandler): () => void {
  backHandlers.push(handler);
  return () => {
    const i = backHandlers.indexOf(handler);
    if (i >= 0) backHandlers.splice(i, 1);
  };
}

let installed = false;

/**
 * 安装原生回调（幂等）。必须在应用挂载后调一次。
 * 返回收到分享文本时的订阅函数。
 */
export function installNativeBridge(handlers: NativeShareHandlers): void {
  if (installed) return;
  installed = true;

  window.__noteAppNative = {
    onSharedText: (text: string) => {
      if (text) handlers.onSharedText(text);
    },
    onFileSaved: (uri: string) => {
      const resolve = saveResolve;
      saveResolve = null;
      saveReject = null;
      resolve?.(uri);
    },
    onFileSaveFailed: (reason: string) => {
      const reject = saveReject;
      saveResolve = null;
      saveReject = null;
      reject?.(reason || "保存失败");
    },
    onBackPressed: () => {
      // 最后注册的先问；谁返回 true 谁吃掉这次返回
      for (let i = backHandlers.length - 1; i >= 0; i -= 1) {
        try {
          if (backHandlers[i]()) return true;
        } catch {
          /* 单个处理器出错不影响后续 */
        }
      }
      return false;
    },
  };

  const b = bridge();
  if (b) {
    try {
      // 通知原生「监听已就位」，把冷启动时攒下的分享内容补投过来
      b.notifyReady();
      const pending = b.takeSharedText();
      if (pending) handlers.onSharedText(pending);
    } catch {
      /* 忽略 */
    }
  }
}
