/**
 * 局域网同步面板
 *
 * 电脑把库开成一个只在内网可达的小 HTTP 服务，手机用浏览器打开返回的地址
 * 就能读写笔记（实现见后端 `lan.rs`）。这里只负责把状态说清楚：
 * 服务开没开、地址是什么、配对码是多少、怎么连。
 *
 * 为什么不做二维码：生成二维码要画像素（qrcode crate 或自己写编码器），
 * 而 6 位配对码手输两次也就几秒。真正麻烦的是「地址记不住」，
 * 所以地址做成可点的整行，点一下复制。
 */
import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

export interface LanStatus {
  running: boolean;
  port: number;
  token: string;
  urls: string[];
  root: string;
}

export function LanPanel(props: { open: boolean; onClose: () => void }) {
  const { open, onClose } = props;
  const [status, setStatus] = useState<LanStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [copied, setCopied] = useState("");

  const refresh = useCallback(async () => {
    try {
      const s = await invoke<LanStatus>("lan_status");
      setStatus(s);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    if (open) refresh();
  }, [open, refresh]);

  const start = async () => {
    setBusy(true);
    setError("");
    try {
      const s = await invoke<LanStatus>("lan_start");
      setStatus(s);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const stop = async () => {
    setBusy(true);
    try {
      const s = await invoke<LanStatus>("lan_stop");
      setStatus(s);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const rotate = async () => {
    if (!window.confirm("换一个新配对码？手机上已保存的旧码会失效。")) return;
    try {
      const token = await invoke<string>("lan_rotate_token");
      // 服务运行中换码：重开一次让它用新码
      if (status?.running) {
        await invoke("lan_stop");
        const s = await invoke<LanStatus>("lan_start");
        setStatus({ ...s, token });
      } else {
        setStatus((prev) => (prev ? { ...prev, token } : prev));
        refresh();
      }
    } catch (e) {
      setError(String(e));
    }
  };

  const copy = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(text);
      setTimeout(() => setCopied(""), 1600);
    } catch {
      // 剪贴板不可用时退化为选中，让用户自己按 Ctrl+C
      setCopied("");
    }
  };

  if (!open) return null;

  const running = status?.running ?? false;

  return (
    <div className="lan-backdrop" onClick={onClose}>
      <div className="lan-panel" onClick={(e) => e.stopPropagation()}>
        <div className="lan-head">
          <span>局域网同步</span>
          <button className="ghost-btn" onClick={onClose}>
            关闭
          </button>
        </div>

        <p className="lan-intro">
          开启后，同一 Wi-Fi 下的手机用浏览器打开下面的地址，输入配对码就能看和改笔记。
          改动会立刻写进本机文件、更新搜索索引并累加同步记录，和桌面编辑完全一样。
        </p>

        {error && <p className="lan-error">{error}</p>}

        <div className="lan-state">
          <span className={`lan-badge ${running ? "lan-badge-on" : "lan-badge-off"}`}>
            {running ? "运行中" : "未开启"}
          </span>
          {running && status && <span className="lan-port">端口 {status.port}</span>}
        </div>

        {running ? (
          <>
            <div className="lan-section">
              <div className="lan-label">手机打开这个地址</div>
              {status?.urls.map((u, i) => (
                <button
                  key={u}
                  className="lan-url"
                  onClick={() => copy(u)}
                  title="点击复制"
                >
                  <span className="lan-url-text">{u}</span>
                  <span className="lan-url-tag">{i === 0 ? "局域网" : "本机"}</span>
                  {copied === u && <span className="lan-copied">已复制</span>}
                </button>
              ))}
            </div>

            <div className="lan-section">
              <div className="lan-label">配对码</div>
              <div className="lan-token-row">
                <code className="lan-token">{status?.token}</code>
                <button className="ghost-btn" onClick={rotate}>
                  换一个
                </button>
              </div>
              <p className="lan-hint">
                手机第一次连接要输这个码，之后会记住。码只防同网段的误连，
                不是加密——同一 Wi-Fi 下的其他人如果拿到地址和码也能读写。
                需要跨网络、需要加密时请用「同步」里的 WebDAV + 端到端加密。
              </p>
            </div>

            <div className="lan-actions">
              <button className="ghost-btn" onClick={stop} disabled={busy}>
                停止服务
              </button>
            </div>
          </>
        ) : (
          <>
            <div className="lan-actions">
              <button className="primary-btn" onClick={start} disabled={busy}>
                {busy ? "正在开启…" : "开启局域网服务"}
              </button>
            </div>
            <p className="lan-hint">
              开启后会在本机起一个监听所有网卡的 HTTP 服务（默认端口 8765，占用时自动往后找）。
              Windows 首次开启可能弹防火墙提示，选「允许访问」手机才能连上。
            </p>
          </>
        )}

        {status?.root && (
          <p className="lan-root">当前共享的库：{status.root}</p>
        )}
      </div>
    </div>
  );
}
