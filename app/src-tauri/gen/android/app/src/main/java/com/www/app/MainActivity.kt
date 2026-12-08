package com.www.app

import android.annotation.SuppressLint
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.core.content.FileProvider
import java.io.File

/**
 * 移动端原生桥。
 *
 * 为什么用 `addJavascriptInterface` 而不是 Tauri 的 Android 插件：
 * 这批能力（返回键、系统分享接收、SAF 另存、Toast、剪贴板）全是「Activity 自己的事」，
 * 走插件要额外维护一套 Kotlin↔Rust 消息协议，而它们根本不需要进 Rust。
 * 桥面只有几个方法，收敛在一个 Kotlin 文件里最容易在真机上定位问题。
 *
 * 两个方向：
 * - 前端 → 原生：`window.noteAppAndroid.xxx(...)`
 * - 原生 → 前端：`window.__noteAppNative.xxx(...)`（见 [NoteAppBridge.emit]）
 */
class MainActivity : TauriActivity() {
  private var webView: WebView? = null
  private val bridge = NoteAppBridge(this)

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)

    // 自己接管返回键：先把「要不要退」的决定权交给前端（关浮层、退面板、回列表），
    // 前端说没处理才真正退出。全局返回键若直接杀掉应用，用户在编辑中毫无挽回机会。
    onBackPressedDispatcher.addCallback(
      this,
      object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() {
          val view = webView
          if (view == null) {
            fallbackBack()
            return
          }
          view.evaluateJavascript(
            "(function(){try{var b=window.__noteAppNative;" +
              "return (b && b.onBackPressed && b.onBackPressed()) ? 'handled' : 'pass'}catch(e){return 'pass'}})()"
          ) { result ->
            if (result == null || !result.contains("handled")) {
              fallbackBack()
            }
          }
        }
      }
    )

    // 冷启动就带着分享内容进来（用户从别的应用「分享到」本应用）
    handleSendIntent(intent)
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    // launchMode=singleTask：应用已在后台时再次被分享会走这里
    handleSendIntent(intent)
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    this.webView = webView
    bridge.attach(webView)
    webView.addJavascriptInterface(bridge, "noteAppAndroid")
  }

  private fun handleSendIntent(intent: Intent?) {
    if (intent == null || intent.action != Intent.ACTION_SEND) return
    val type = intent.type ?: return
    if (!type.startsWith("text/")) return
    val text = intent.getStringExtra(Intent.EXTRA_TEXT) ?: return
    bridge.deliverSharedText(text)
  }

  private fun fallbackBack() {
    // 没有可关闭的东西了：退到后台而不是 finish()，用户能立刻切回来
    moveTaskToBack(true)
  }
}

/**
 * 暴露给 JS 的对象。方法都在 WebView 的 JavaBridge 线程被调用，
 * 碰 UI 的一律 `runOnUiThread`。
 */
class NoteAppBridge(private val activity: MainActivity) {
  /** 前端还没就绪时先攒着的分享文本 */
  @Volatile
  private var pendingShare: String = ""

  private var webView: WebView? = null

  fun attach(view: WebView) {
    webView = view
    // 页面此时还没加载完，补投交给前端主动 notifyReady()
  }

  private fun emit(js: String) {
    activity.runOnUiThread {
      webView?.evaluateJavascript(js, null)
    }
  }

  private fun quote(s: String): String {
    val sb = StringBuilder("\"")
    for (ch in s) {
      when (ch) {
        '\\' -> sb.append("\\\\")
        '"' -> sb.append("\\\"")
        '\n' -> sb.append("\\n")
        '\r' -> sb.append("\\r")
        '\t' -> sb.append("\\t")
        else -> if (ch < ' ') sb.append(String.format("\\u%04x", ch.code)) else sb.append(ch)
      }
    }
    return sb.append("\"").toString()
  }

  fun deliverSharedText(text: String) {
    pendingShare = text
    emit("window.__noteAppNative && window.__noteAppNative.onSharedText(${quote(text)})")
  }

  // ---------- 前端调用面 ----------

  /** 页面挂好监听后调一次，把攒着的分享内容补投出去。 */
  @JavascriptInterface
  fun notifyReady() {
    val text = pendingShare
    if (text.isNotEmpty()) {
      pendingShare = ""
      emit("window.__noteAppNative && window.__noteAppNative.onSharedText(${quote(text)})")
    }
  }

  /** 主动取走分享内容（异步投递可能被漏掉时的兜底）。 */
  @JavascriptInterface
  fun takeSharedText(): String {
    val text = pendingShare
    pendingShare = ""
    return text
  }

  @JavascriptInterface
  fun isAndroid(): Boolean = true

  @JavascriptInterface
  fun toast(message: String) {
    activity.runOnUiThread {
      Toast.makeText(activity, message, Toast.LENGTH_SHORT).show()
    }
  }

  /** SAF 另存：完成后回调 `onFileSaved(uri)` / `onFileSaveFailed(msg)`。 */
  @JavascriptInterface
  fun saveFileWithPicker(path: String, suggestedName: String, mime: String) {
    activity.runOnUiThread {
      val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
        addCategory(Intent.CATEGORY_OPENABLE)
        type = mime
        putExtra(Intent.EXTRA_TITLE, suggestedName)
      }
      activity.launchActivityForResult(intent) { result ->
        if (result == null || result.resultCode != android.app.Activity.RESULT_OK) {
          emit("window.__noteAppNative && window.__noteAppNative.onFileSaveFailed('已取消')")
          return@launchActivityForResult
        }
        val uri: Uri? = result.data?.data
        if (uri == null) {
          emit("window.__noteAppNative && window.__noteAppNative.onFileSaveFailed('没有拿到目标位置')")
          return@launchActivityForResult
        }
        try {
          File(path).inputStream().use { input ->
            val out = activity.contentResolver.openOutputStream(uri)
              ?: throw IllegalStateException("无法写入所选位置")
            out.use { input.copyTo(it) }
          }
          emit("window.__noteAppNative && window.__noteAppNative.onFileSaved(${quote(uri.toString())})")
        } catch (e: Exception) {
          emit("window.__noteAppNative && window.__noteAppNative.onFileSaveFailed(${quote(e.message ?: "写入失败")})")
        }
      }
    }
  }

  /** 调系统分享面板发一个文件（微信、邮件、网盘都能接）。 */
  @JavascriptInterface
  fun shareFile(path: String, mime: String, title: String) {
    activity.runOnUiThread {
      try {
        val file = File(path)
        if (!file.exists()) {
          emit("window.__noteAppNative && window.__noteAppNative.onFileSaveFailed('文件不存在')")
          return@runOnUiThread
        }
        val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", file)
        val intent = Intent(Intent.ACTION_SEND).apply {
          type = mime
          putExtra(Intent.EXTRA_STREAM, uri)
          putExtra(Intent.EXTRA_TITLE, title)
          putExtra(Intent.EXTRA_SUBJECT, title)
          addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        activity.startActivity(Intent.createChooser(intent, title))
      } catch (e: Exception) {
        emit("window.__noteAppNative && window.__noteAppNative.onFileSaveFailed(${quote(e.message ?: "分享失败")})")
      }
    }
  }

  /** 复制文本到系统剪贴板。 */
  @SuppressLint("NewApi")
  @JavascriptInterface
  fun copyText(text: String) {
    activity.runOnUiThread {
      val cm = activity.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
      cm.setPrimaryClip(ClipData.newPlainText("note-app", text))
      Toast.makeText(activity, "已复制", Toast.LENGTH_SHORT).show()
    }
  }
}
