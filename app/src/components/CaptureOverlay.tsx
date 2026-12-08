import { useCallback, useEffect, useRef, useState } from "react";

interface CaptureOverlayProps {
  /** 是否显示浮层 */
  open: boolean;
  /** 提交捕捉内容，返回写入路径用于反馈 */
  onSubmit: (text: string) => Promise<{ path: string; line: number }>;
  /** 关闭浮层 */
  onClose: () => void;
  /** 打开时预填的文本（系统分享进来的内容走这里） */
  initialText?: string;
}

/**
 * R6 全局快速捕捉浮层。
 *
 * 交互目标：一步写入。
 * - 浮层打开后输入框自动聚焦，`Ctrl/Cmd+Enter` 或 `Enter`（无 Shift）直接提交。
 * - `Esc` 取消。
 * - 提交成功后短暂显示落盘位置，然后自动关闭。
 */
export default function CaptureOverlay({
  open,
  onSubmit,
  onClose,
  initialText = "",
}: CaptureOverlayProps) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState("");
  const [error, setError] = useState("");
  const inputRef = useRef<HTMLTextAreaElement>(null);

  // 打开时重置并聚焦（分享进来的内容直接铺进输入框，用户改完再存）
  useEffect(() => {
    if (open) {
      setText(initialText);
      setSaved("");
      setError("");
      // 等浮层渲染完成再聚焦
      const timer = setTimeout(() => {
        const el = inputRef.current;
        if (!el) return;
        el.focus();
        // 光标落到末尾：分享的文本通常只是想补一句话
        el.setSelectionRange(el.value.length, el.value.length);
      }, 30);
      return () => clearTimeout(timer);
    }
  }, [open, initialText]);

  const submit = useCallback(async () => {
    const trimmed = text.trim();
    if (!trimmed) return;
    setBusy(true);
    setError("");
    try {
      const res = await onSubmit(trimmed);
      setSaved(`已保存到 ${res.path}（第 ${res.line} 行）`);
      setText("");
      // 给用户一点时间看到反馈，再自动关闭
      setTimeout(() => {
        onClose();
      }, 700);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, [text, onSubmit, onClose]);

  const onKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
        return;
      }
      // Enter 直接提交；Shift+Enter 换行（多行捕捉）
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        submit();
      }
    },
    [submit, onClose]
  );

  if (!open) return null;

  return (
    <div className="capture-backdrop" onClick={onClose}>
      <div className="capture-box" onClick={(e) => e.stopPropagation()}>
        <div className="capture-head">
          <span>快速捕捉</span>
          <span className="capture-hint">Enter 保存 · Shift+Enter 换行 · Esc 取消</span>
        </div>
        <textarea
          ref={inputRef}
          className="capture-input"
          value={text}
          placeholder="记下此刻的想法…"
          rows={4}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={onKeyDown}
          disabled={busy}
        />
        <div className="capture-foot">
          <span className="capture-status">
            {error ? <span className="error-text">{error}</span> : saved}
          </span>
          <button className="primary-btn" onClick={submit} disabled={busy || !text.trim()}>
            {busy ? "保存中…" : "保存"}
          </button>
        </div>
      </div>
    </div>
  );
}
