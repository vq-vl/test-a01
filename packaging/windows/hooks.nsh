; CodeNova Windows NSIS installer extension hooks.
; Included by packaging/windows/installer.nsi before install/uninstall sections.
; Uses zero third-party NSIS DLL plugins.

; Capture this file's directory at top level so hook macros remain path-safe
; even when expanded inside installer.nsi sections (per NSIS __FILEDIR__ rules).
!ifndef HOOK_FILE_DIR
  !define HOOK_FILE_DIR "${__FILEDIR__}"
!endif

!macro CODENOVA_HOOK_PREINSTALL
  DetailPrint "Preparing CodeNova installation (hooks dir: ${HOOK_FILE_DIR})..."
!macroend

!macro CODENOVA_HOOK_POSTINSTALL
  ; Verify the core binary and bundled offline MinGW-w64 license are present.
  ${IfNot} ${FileExists} "$INSTDIR\codenova.exe"
    DetailPrint "ERROR: Post-install check failed — codenova.exe missing in $INSTDIR"
    SetErrorLevel 1
    Abort "CodeNova post-install check failed: codenova.exe is missing."
  ${EndIf}
  ${IfNot} ${FileExists} "$INSTDIR\w64devkit\bin\g++.exe"
    DetailPrint "ERROR: Post-install check failed — bundled w64devkit\bin\g++.exe missing"
    SetErrorLevel 1
    Abort "CodeNova post-install check failed: w64devkit\bin\g++.exe is missing."
  ${EndIf}
  DetailPrint "CodeNova installation verified: offline C++ toolchain ready."
!macroend

!macro CODENOVA_HOOK_PREUNINSTALL
  DetailPrint "Preparing CodeNova uninstallation (user settings in %APPDATA%\CodeNova are preserved)..."
!macroend

!macro CODENOVA_HOOK_POSTUNINSTALL
  DetailPrint "CodeNova uninstallation finished."
!macroend
