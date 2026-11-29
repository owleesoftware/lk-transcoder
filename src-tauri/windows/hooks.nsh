; What the installer does besides Tauri's own steps.

; After every install and every update: tell the Windows shell that icons may
; have changed. The taskbar and the Start menu draw a program's icon from the
; shell's own copy of it, taken when the program was first seen; an update
; that brings a new icon replaces the file and nothing else says so, and the
; old icon stays until the user signs out. (0x08000000 is SHCNE_ASSOCCHANGED,
; 0x1000 is SHCNF_FLUSH: the shell has refreshed before the app starts again.)
!macro NSIS_HOOK_POSTINSTALL
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0x1000, p 0, p 0)'
!macroend
