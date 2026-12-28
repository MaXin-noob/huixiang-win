; 回响客户端 NSIS 安装钩子（installerHooks）。
;
; 背景：0.1.1 时代 productName / 主程序名是「回响 / huixiang-win.exe」；之后改名 huixiang 并用主程序名做 NSIS 升级。
; Tauri 模板的 shortcuts.nsh 在 update 模式（/UPDATE）下不创建快捷方式，也不会迁移名字不同的旧快捷方式，
; 于是桌面 / 开始菜单的「回响.lnk」仍指向旧目录的旧 exe，用户每次从快捷方式启动的都是旧版本，
; 更新后仍不断提示新版本。本钩子在安装 / 更新时：
;   1) 迁移旧「回响.lnk」（桌面 + 开始菜单）指向新目录的 huixiang.exe；
;   2) update / passive / silent 模式下补建 huixiang.lnk（桌面 + 开始菜单）；
;   3) 清理旧 0.1.1 安装文件与旧卸载项（旧目录与新目录不同时）；
;   4) 若旧 huixiang-win.exe 仍在运行，交给 Restart Manager 安全结束，避免文件占用。
;
; 安全约束：绝不删除用户数据目录 %LOCALAPPDATA%\cn.xinmouren.huixiang（登录态 / 设置 / WebView2 数据）。
; 编码：本文件必须保存为 UTF-8 with BOM，NSIS（Unicode true）才能正确解析中文常量。

!define HUIXIANG_LEGACY_NAME "回响"
!define HUIXIANG_LEGACY_BIN "huixiang-win.exe"

Var HuixiangLegacyDir
Var HuixiangNewExe

; 取旧 0.1.1 安装目录：优先读旧卸载项的 InstallLocation（Tauri 模板写入时带双引号），失败回退 %LOCALAPPDATA%\回响
!macro HUIXIANG_HOOK_FIND_LEGACY_DIR OUT
  StrCpy ${OUT} ""
  ReadRegStr ${OUT} SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HUIXIANG_LEGACY_NAME}" "InstallLocation"
  ${If} ${OUT} != ""
    StrCpy $R8 ${OUT} 1
    ${If} $R8 == '"'
      StrCpy ${OUT} ${OUT} "" 1
      StrCpy $R8 ${OUT} 1 -1
      ${If} $R8 == '"'
        StrCpy ${OUT} ${OUT} -1
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ${If} ${OUT} == ""
    StrCpy ${OUT} "$LOCALAPPDATA\${HUIXIANG_LEGACY_NAME}"
  ${EndIf}
!macroend

; 旧快捷方式存在时，重建为指向新 exe（保留快捷方式文件名与在桌面/开始菜单的位置）
!macro HUIXIANG_HOOK_MIGRATE_SHORTCUT LNK TARGET
  ${If} ${FileExists} "${LNK}"
    CreateShortcut "${LNK}" "${TARGET}"
    !insertmacro SetLnkAppUserModelId "${LNK}"
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; 旧 0.1.1 若仍在运行，交给 Restart Manager 安全关闭，避免旧 exe 被占用或更新后仍在运行。
  !insertmacro HUIXIANG_HOOK_FIND_LEGACY_DIR $HuixiangLegacyDir
  ${If} ${FileExists} "$HuixiangLegacyDir\${HUIXIANG_LEGACY_BIN}"
    !insertmacro CheckIfAppIsRunning "$HuixiangLegacyDir\${HUIXIANG_LEGACY_BIN}" "${HUIXIANG_LEGACY_NAME}"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  StrCpy $HuixiangNewExe "$INSTDIR\${MAINBINARYNAME}.exe"

  ; 1) 迁移旧「回响.lnk」：桌面 + 开始菜单（含可能的开始菜单子文件夹）
  !insertmacro HUIXIANG_HOOK_MIGRATE_SHORTCUT "$DESKTOP\${HUIXIANG_LEGACY_NAME}.lnk" "$HuixiangNewExe"
  !insertmacro HUIXIANG_HOOK_MIGRATE_SHORTCUT "$SMPROGRAMS\${HUIXIANG_LEGACY_NAME}.lnk" "$HuixiangNewExe"
  ${If} $AppStartMenuFolder != ""
    !insertmacro HUIXIANG_HOOK_MIGRATE_SHORTCUT "$SMPROGRAMS\$AppStartMenuFolder\${HUIXIANG_LEGACY_NAME}.lnk" "$HuixiangNewExe"
  ${EndIf}

  ; 2) update 模式（旧版 updater 传 /UPDATE）下模板跳过创建快捷方式：补建新版 huixiang.lnk
  ${If} $NoShortcutMode <> 1
  ${AndIf} $UpdateMode = 1
    CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$HuixiangNewExe"
    !insertmacro SetLnkAppUserModelId "$DESKTOP\${PRODUCTNAME}.lnk"
    !if "${STARTMENUFOLDER}" != ""
      CreateDirectory "$SMPROGRAMS\$AppStartMenuFolder"
      CreateShortcut "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk" "$HuixiangNewExe"
      !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
    !else
      CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$HuixiangNewExe"
      !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    !endif
  ${EndIf}

  ; 3) 清理旧 0.1.1 安装文件（仅旧程序文件，不触碰用户数据目录）与旧卸载项 / 旧安装键
  !insertmacro HUIXIANG_HOOK_FIND_LEGACY_DIR $HuixiangLegacyDir
  ${If} $HuixiangLegacyDir != ""
  ${AndIf} $HuixiangLegacyDir != $INSTDIR
  ${AndIf} ${FileExists} "$HuixiangLegacyDir\${HUIXIANG_LEGACY_BIN}"
    Delete "$HuixiangLegacyDir\${HUIXIANG_LEGACY_BIN}"
    Delete "$HuixiangLegacyDir\uninstall.exe"
    RMDir "$HuixiangLegacyDir"
  ${EndIf}
  DeleteRegKey SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HUIXIANG_LEGACY_NAME}"
  DeleteRegKey SHCTX "Software\xinmouren\${HUIXIANG_LEGACY_NAME}"
!macroend
