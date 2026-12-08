; 安装 / 卸载前的收尾钩子（tauri.conf.json → bundle.windows.nsis.installerHooks）。
;
; 为什么需要它：NSIS 模板自带的 CheckIfAppIsRunning 走 RestartManager，
; 在下面几种情况下会「以为关掉了、其实没关」，于是紧跟着的 File 指令写不进
; 目标目录，弹出那句毫无指向性的
;   Error opening file for writing <安装目录>\app.exe
;   ① 正在运行的实例是以管理员身份启动的，当前安装器没有权限结束它；
;   ② WebView2 的子进程仍持有 exe / 资源文件的句柄，RestartManager 只登记了
;      主窗口进程，子进程被漏掉；
;   ③ 杀掉了但句柄还没释放（进入 Terminating 状态需要几十到几百毫秒）。
;
; 这里做两件事：
;   1. taskkill /F /T 连子进程树一起结束，再等一会儿让句柄真正释放；
;   2. **探测**目标 exe 是否真的不再被占用。仍被占用时给一句能照着做的提示，
;      而不是让用户在安装进度条中间看到 NSIS 的原始报错。
;
; 注意：安装/卸载若自己是管理员，taskkill 对普通用户进程一定成功；
; 反过来（用户拿管理员权限跑过 app、安装器是普通权限）就杀不掉——
; 这正是要给出明确提示的场景，硬撑只会让人以为安装包坏了。
;
; 只用 nsExec / System / MessageBox，不引入额外插件，离线打包也能过。

; 目标 exe 是否还被别的进程占着：能拿到独占写句柄就说明没被占用。
; 结果写进 $R9：0 = 空闲，1 = 被占用。
!macro _NoteAppCheckExeLocked
  StrCpy $R9 0
  ; GENERIC_WRITE(0x40000000) | share=0 | OPEN_EXISTING(3) | FILE_ATTRIBUTE_NORMAL(0x80)
  System::Call 'kernel32::CreateFileW(w "$INSTDIR\${MAINBINARYNAME}.exe", i 0x40000000, i 0, p 0, i 3, i 0x80, p 0) i .r8'
  ${If} $r8 == -1
    StrCpy $R9 1
  ${Else}
    System::Call 'kernel32::CloseHandle(i r8)'
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  DetailPrint "结束正在运行的 ${PRODUCTNAME}…"
  ; /T 连子进程（WebView2、崩溃上报等）一起结束；/F 强制结束。
  nsExec::Exec 'taskkill /F /T /IM "${MAINBINARYNAME}.exe"'
  Pop $0
  Sleep 400
  ; 再补一次：第一次可能刚好撞上进程正在退出，返回「找不到进程」。
  nsExec::Exec 'taskkill /F /T /IM "${MAINBINARYNAME}.exe"'
  Pop $0
  Sleep 300

  !insertmacro _NoteAppCheckExeLocked
  ${If} $R9 = 1
    ; 锁还在：要么是别的用户/管理员权限的实例，要么有扫描软件在扫这个文件。
    ${If} $PassiveMode = 1
      DetailPrint "目标文件仍被占用，继续尝试覆盖…"
    ${Else}
      MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION \
        "${PRODUCTNAME} 正在运行，或它的文件正被其他程序占用。$\r$\n$\r$\n请先在任务管理器里结束 ${PRODUCTNAME}（必要时以管理员身份结束），然后点「确定」继续；若仍失败，请点「取消」重启电脑后再安装。" \
        IDOK +2
        Abort
    ${EndIf}
    ; 用户说已经关掉了，再试一次
    nsExec::Exec 'taskkill /F /T /IM "${MAINBINARYNAME}.exe"'
    Pop $0
    Sleep 500
    !insertmacro _NoteAppCheckExeLocked
    ${If} $R9 = 1
      DetailPrint "警告：${INSTDIR}\${MAINBINARYNAME}.exe 仍被占用，覆盖可能失败"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; 卸载同理：exe 被占用时 Delete 会静默失败，留下一个删不掉的目录。
  nsExec::Exec 'taskkill /F /T /IM "${MAINBINARYNAME}.exe"'
  Pop $0
  Sleep 400
  nsExec::Exec 'taskkill /F /T /IM "${MAINBINARYNAME}.exe"'
  Pop $0
  Sleep 200
!macroend
