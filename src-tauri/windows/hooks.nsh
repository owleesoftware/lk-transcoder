; What the installer does besides Tauri's own steps.

; Up to 0.6.0 the app was called "lightkeeper transcoder". Tauri's installer
; finds an earlier install by the product's name (its uninstall entry, its key
; under the publisher, its shortcuts), so without the steps below the first
; install of the new name would put a second copy beside the first, with a
; second entry in Apps, and leave the old shortcuts behind.
!define LKPR_OLD_NAME "lightkeeper transcoder"
!define LKPR_OLD_UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${LKPR_OLD_NAME}"
; Windows Search's file name for the app's picture: the identifier, with "_"
; for ".".
!define LKPR_ICON_CACHE_NAME "software_owlee_lightkeeper_transcoder"

; The folder of the old name's install, read from its entries.
Var LkprOldDir
; The new name's uninstall command, empty while it has no entry.
Var LkprNewEntry
; The folder the installer had picked, before PREINSTALL moved it.
Var LkprPicked
; One character of a path, for taking off its quotes.
Var LkprChar
; The search of Windows Search's folders: its handle and the name found.
Var LkprFind
Var LkprFound
; Whether an old shortcut starts this program (IsShortcutTarget's answer).
Var LkprMatches

; The folder the old name's install is in, quotes taken off, or empty. The
; uninstall entry keeps it in quotes; the key under the publisher, which the
; installer reads for the next install, keeps it bare.
!macro LkprReadOldDir
  ReadRegStr $LkprOldDir SHCTX "${LKPR_OLD_UNINSTKEY}" "InstallLocation"
  ${If} $LkprOldDir == ""
    ReadRegStr $LkprOldDir SHCTX "Software\${MANUFACTURER}\${LKPR_OLD_NAME}" ""
  ${EndIf}
  StrCpy $LkprChar $LkprOldDir 1
  ${If} $LkprChar == '"'
    StrCpy $LkprOldDir $LkprOldDir "" 1
  ${EndIf}
  StrCpy $LkprChar $LkprOldDir "" -1
  ${If} $LkprChar == '"'
    StrCpy $LkprOldDir $LkprOldDir -1
  ${EndIf}
!macroend

; An old shortcut in `folder` that starts this program becomes the new name's:
; renamed when there is none of the new name (an update makes none), else
; removed. One that starts something else is left alone.
!macro LkprMoveShortcut folder
  !insertmacro IsShortcutTarget "${folder}\${LKPR_OLD_NAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  Pop $LkprMatches
  ${If} $LkprMatches = 1
    ${If} ${FileExists} "${folder}\${PRODUCTNAME}.lnk"
      Delete "${folder}\${LKPR_OLD_NAME}.lnk"
    ${Else}
      Rename "${folder}\${LKPR_OLD_NAME}.lnk" "${folder}\${PRODUCTNAME}.lnk"
    ${EndIf}
  ${EndIf}
!macroend

; Before any file is copied: the first install of the new name over the old
; one goes into the old folder, over the old program, as any update does. It
; runs only while the old name has an entry and the new name has none, and
; only when that folder is still there.
!macro NSIS_HOOK_PREINSTALL
  ReadRegStr $LkprNewEntry SHCTX "${UNINSTKEY}" "UninstallString"
  ${If} $LkprNewEntry == ""
    !insertmacro LkprReadOldDir
    ${If} $LkprOldDir != ""
    ${AndIf} ${FileExists} "$LkprOldDir\*.*"
    ${AndIf} $LkprOldDir != $INSTDIR
      StrCpy $LkprPicked $INSTDIR
      StrCpy $INSTDIR $LkprOldDir
      SetOutPath $INSTDIR
      ; Tauri's SetOutPath made the folder it had picked; it is still empty
      ; (RMDir takes nothing else) and goes.
      RMDir $LkprPicked
    ${EndIf}
  ${EndIf}
!macroend

; After every install and every update.
!macro NSIS_HOOK_POSTINSTALL
  ; The old name's entries go: its uninstall entry and its key under the
  ; publisher. This install replaced its program and its uninstaller, and the
  ; new uninstaller removes the new name's. They stay only while another copy
  ; of the old name is still in another folder, so that it can be uninstalled.
  !insertmacro LkprReadOldDir
  ${If} $LkprOldDir == $INSTDIR
  ${OrIfNot} ${FileExists} "$LkprOldDir\${MAINBINARYNAME}.exe"
    DeleteRegKey SHCTX "${LKPR_OLD_UNINSTKEY}"
    DeleteRegKey SHCTX "Software\${MANUFACTURER}\${LKPR_OLD_NAME}"
  ${EndIf}

  ; The old name's shortcuts in the Start menu and on the desktop.
  !insertmacro LkprMoveShortcut "$SMPROGRAMS"
  !insertmacro LkprMoveShortcut "$DESKTOP"

  ; Windows Search keeps its own picture of the app, by the app's ID, taken at
  ; the first install: the very first build's blue square, never replaced. It
  ; is removed from every scale's folder, and Search draws it again from the
  ; program.
  StrCpy $LkprFind ""
  FindFirst $LkprFind $LkprFound "$LOCALAPPDATA\Packages\Microsoft.Windows.Search_cw5n1h2txyewy\LocalState\AppIconCache\*"
  ${DoWhile} $LkprFound != ""
    ${If} $LkprFound != "."
    ${AndIf} $LkprFound != ".."
      Delete "$LOCALAPPDATA\Packages\Microsoft.Windows.Search_cw5n1h2txyewy\LocalState\AppIconCache\$LkprFound\${LKPR_ICON_CACHE_NAME}"
    ${EndIf}
    FindNext $LkprFind $LkprFound
  ${Loop}
  ${If} $LkprFind != ""
    FindClose $LkprFind
  ${EndIf}

  ; Last: tell the Windows shell that icons may have changed. The taskbar and
  ; the Start menu draw a program's icon from the shell's own copy of it, taken
  ; when the program was first seen; an update that brings a new icon replaces
  ; the file and nothing else says so, and the old icon stays until the user
  ; signs out. (0x08000000 is SHCNE_ASSOCCHANGED, 0x1000 is SHCNF_FLUSH: the
  ; shell has refreshed before the app starts again.)
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0x1000, p 0, p 0)'
!macroend
