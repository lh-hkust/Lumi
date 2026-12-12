; src-tauri/installer/nsis-hooks.nsh — LumiCatch NSIS installer hooks (T 4.3, FR-SH-04).
;
; Wired through `bundle > windows > nsis > installerHooks` in tauri.conf.json.
; The Tauri NSIS template (tauri-cli 2.11.5) already provides:
;   * the uninstall confirm page's "Delete app data" checkbox — UNCHECKED by
;     default, so a default uninstall KEEPS all user data (release-process.md
;     卸载完整性 step 4, 默认保留), and a silent uninstall never checks it;
;   * the checkbox-driven deletion of the canonical data directories
;     ($APPDATA\${BUNDLEID} = the app data dir, $LOCALAPPDATA\${BUNDLEID} =
;     the WebView cache) plus its registry bookkeeping — skipped on updates.
; This hook adds what FR-SH-04's supplement requires on top:
;   1. before any deletion, the interactive uninstall LISTS the exact
;      directories that will be removed and asks once more (default = keep);
;   2. a silent-uninstall automation lane: `/DELETEDATA` sets the same state
;      the checkbox sets, so scripted uninstall runs can exercise the
;      delete branch (silent mode has no UI to list to; the deletion scope
;      is documented here and asserted by scripts/test-installer.ps1);
;   3. the app's own data-root override: when LUMICATCH_DATA_DIR is set in
;      the uninstaller's environment, the app itself (app::resolve_data_dir)
;      keeps ALL of its data under that directory, so the uninstaller treats
;      THAT directory as the data root — deleted only on the delete branch,
;      never anything else — and suppresses the template's canonical-dir
;      deletion (the dev/test isolation gate: installer tests never touch
;      the real %APPDATA% tree). A filesystem-root value is refused.
;
; NSIS notes learned the hard way:
;   * every MessageBox that silent mode can reach MUST carry /SD — without
;     it a silent run auto-answers ABORT and the uninstaller exits 2. The
;     dialogs below are gated by ${IfNot} ${Silent} AND carry /SD IDYES as
;     the belt-and-suspenders default (the silent lane is only reachable
;     through the explicit /DELETEDATA flag).
;   * the template's CheckIfAppIsRunning (which runs right after this hook)
;     finds and kills any lumicatch.exe in silent mode; a process that
;     exits between its find and its kill aborts the uninstaller with
;     exit code 2 — on a shared dev machine with transient test instances
;     that is a race, and scripts/test-installer.ps1 retries once for it.
;
; 卸载五步清单 owners (docs/explanation/release-process.md 卸载完整性):
;   1 停止进程   — the template's CheckIfAppIsRunning (runs right after this
;                  hook in the uninstall section);
;   2 取消自启  — the template deletes the HKCU Run\LumiCatch value (static
;                  registry part); the in-app toggle is T 4.4's scope;
;   3 释放托盘   — app exit logic (the process exit releases the tray icon;
;                  the template's running-app check happens first);
;   4 数据询问   — this hook + the template's checkbox (default 保留);
;   5 清理缓存   — $LOCALAPPDATA\${BUNDLEID} on the delete branch; in-app
;                  temporary files are cleaned by the app itself.
;
; The hook file is !included once near the top of installer.nsi; the macros
; below expand inside the Install / Uninstall sections, after every template
; define and register ($0..$9/$R0..$R9) is live. Custom vars keep the
; decision across the two macro expansion points.

Var LumiDataRoot          ; resolved data root — "" (canonical) or LUMICATCH_DATA_DIR
Var LumiRedirected        ; 1 = the data root is a LUMICATCH_DATA_DIR redirect
Var LumiDeleteData        ; 1 = delete the redirected data root (decided below)

!macro NSIS_HOOK_PREUNINSTALL
  ; FR-SH-04 卸载补充项 — the data-retention question, at the top of the
  ; uninstall section, before any file is removed. The template's own delete
  ; block uses the same update-mode gate ($UpdateMode preserves data on
  ; in-place updates), so this hook mirrors it.
  ${If} $UpdateMode <> 1

    ; Automation lane: `/DELETEDATA` sets the same state the confirm-page
    ; checkbox sets. The interactive UI keeps using the checkbox
    ; (checked = delete, unchecked = keep).
    ${GetOptions} $CMDLINE "/DELETEDATA" $8
    ${IfNot} ${Errors}
      StrCpy $DeleteAppDataCheckboxState 1
    ${EndIf}

    ${If} $DeleteAppDataCheckboxState = 1
      StrCpy $LumiDataRoot ""
      StrCpy $LumiRedirected 0
      StrCpy $LumiDeleteData 0
      ReadEnvStr $LumiDataRoot "LUMICATCH_DATA_DIR"

      ${If} $LumiDataRoot == ""
        ; Production lane — the data root is the canonical directory the
        ; template's own delete block removes. List BOTH directories before
        ; anything is deleted (「不保留」时先列出将删除的目录). The deletion
        ; itself is left to the template block, which runs later in this
        ; section — after the running-app check — and removes exactly the
        ; two listed directories.
        ${IfNot} ${Silent}
          ${If} $LANGUAGE = ${LANG_SIMPCHINESE}
            MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "卸载 ${PRODUCTNAME} 将删除以下程序数据目录：$\r$\n$\r$\n$APPDATA\${BUNDLEID}（数据库、日志、配置、激活状态、默认收藏库 collections）$\r$\n$LOCALAPPDATA\${BUNDLEID}（浏览器缓存）$\r$\n$\r$\n选择「是」删除以上数据；选择「否」全部保留（推荐）。$\r$\n收藏库若已移动到其他位置，不受卸载影响。" /SD IDYES IDNO lumicatch_keep_data
          ${Else}
            MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "Uninstalling ${PRODUCTNAME} will delete the following app data directories:$\r$\n$\r$\n$APPDATA\${BUNDLEID} (database, logs, settings, activation state, default library 'collections')$\r$\n$LOCALAPPDATA\${BUNDLEID} (browser cache)$\r$\n$\r$\nChoose Yes to delete this data; choose No to keep all of it (recommended).$\r$\nA library folder moved elsewhere is not affected by the uninstall." /SD IDYES IDNO lumicatch_keep_data
          ${EndIf}
        ${EndIf}
        Goto lumicatch_data_done
        lumicatch_keep_data:
          StrCpy $DeleteAppDataCheckboxState 0
        lumicatch_data_done:
      ${Else}
        ; Redirected lane — LUMICATCH_DATA_DIR mirrors app::resolve_data_dir:
        ; the app keeps ALL of its data under the redirected root, so that
        ; directory is the data root and nothing else is this installation's
        ; data. Ask (interactive) or take the explicit flag (silent), then
        ; perform the deletion in NSIS_HOOK_POSTUNINSTALL — after the
        ; template's running-app check — and suppress the template's
        ; canonical-dir deletion either way.
        ${GetParent} "$LumiDataRoot" $8
        ${If} $8 == ""
          ; A filesystem root is never a supported data root — refuse.
          DetailPrint "LUMICATCH_DATA_DIR is a filesystem root - data deletion skipped"
          StrCpy $DeleteAppDataCheckboxState 0
        ${Else}
          StrCpy $LumiRedirected 1
          ${If} ${FileExists} "$LumiDataRoot\*.*"
            ${IfNot} ${Silent}
              ${If} $LANGUAGE = ${LANG_SIMPCHINESE}
                MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "卸载 ${PRODUCTNAME} 将删除以下程序数据目录：$\r$\n$\r$\n$LumiDataRoot$\r$\n$\r$\n选择「是」删除该目录及其全部内容；选择「否」保留（推荐）。$\r$\n收藏库若已移动到其他位置，不受卸载影响。" /SD IDYES IDNO lumicatch_keep_redirect
              ${Else}
                MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "Uninstalling ${PRODUCTNAME} will delete the following app data directory:$\r$\n$\r$\n$LumiDataRoot$\r$\n$\r$\nChoose Yes to delete this directory and everything inside it; choose No to keep it (recommended).$\r$\nA library folder moved elsewhere is not affected by the uninstall." /SD IDYES IDNO lumicatch_keep_redirect
              ${EndIf}
              Goto lumicatch_redirect_decided
              lumicatch_keep_redirect:
                StrCpy $DeleteAppDataCheckboxState 0
                Goto lumicatch_redirect_suppress
              lumicatch_redirect_decided:
            ${EndIf}
            StrCpy $LumiDeleteData 1
          ${EndIf}
          lumicatch_redirect_suppress:
          ; With the redirect in force the canonical directories are not
          ; this installation's data — never let the template touch them.
          StrCpy $DeleteAppDataCheckboxState 0
        ${EndIf}
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Redirected lane only: delete the redirected data root when the delete
  ; branch was confirmed above. Runs at the very end of the uninstall
  ; section — after the running-app check, so nothing holds the files.
  ${If} $LumiRedirected = 1
  ${AndIf} $LumiDeleteData = 1
    ${If} ${FileExists} "$LumiDataRoot\*.*"
      RmDir /r "$LumiDataRoot"
      DetailPrint "LumiCatch data root deleted: $LumiDataRoot"
    ${EndIf}
  ${EndIf}
!macroend
