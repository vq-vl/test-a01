; CodeNova Windows x86_64 NSIS Installer
; Primary deliverable: dist/CodeNova-<version>-win-x64-setup.exe
;
; Constraints & design notes:
; - Zero third-party NSIS DLL plugins: only built-in MUI2.nsh, LogicLib.nsh, FileFunc.nsh.
; - Strictly per-user install (RequestExecutionLevel user, %LOCALAPPDATA%\Programs\CodeNova,
;   and per-user HKCU registry hive via ${UNINSTALL_REGISTRY_KEY} — never machine-wide).
; - All input/output paths MUST be supplied as absolute paths via /D... because makensis
;   resolves relative paths against this .nsi file's directory rather than CWD.
; - Default Target (x86-unicode) works across Windows 10/11 and NSIS 3.09 / 3.10 / 3.13.
; - Silent install:   CodeNova-1.0.0-win-x64-setup.exe /S /D=C:\Path With Spaces\CodeNova
;                     (/D= MUST be the final argument and unquoted!)
; - Silent uninstall: Uninstall.exe /S _?=C:\Path With Spaces\CodeNova
;                     (_?= runs synchronously in-place for CI / automation.)

Unicode True

; --- Required absolute path defines (pass via makensis /DNAME=VALUE) ---
!ifndef APP_EXE
  !error "APP_EXE must be defined as an absolute path via /DAPP_EXE=..."
!endif
!ifndef W64DEVKIT_SFX
  !error "W64DEVKIT_SFX must be defined as an absolute path via /DW64DEVKIT_SFX=..."
!endif
!ifndef ICON_PATH
  !error "ICON_PATH must be defined as an absolute path via /DICON_PATH=..."
!endif
!ifndef TEMPLATES_DIR
  !error "TEMPLATES_DIR must be defined as an absolute path via /DTEMPLATES_DIR=... (no trailing slash)"
!endif
!ifndef COPYING_FILE
  !error "COPYING_FILE must be defined as an absolute path via /DCOPYING_FILE=..."
!endif
!ifndef OUT_FILE
  !error "OUT_FILE must be defined as an absolute path via /DOUT_FILE=..."
!endif

!ifndef APP_VERSION
  !define APP_VERSION "1.0.0"
!endif
!ifndef APP_VI_VERSION
  !define APP_VI_VERSION "1.0.0.0"
!endif

!define APP_NAME "CodeNova"
!define APP_PUBLISHER "CodeNova"
!define APP_URL "https://github.com/vq-vl/test-a01"
!define W64DEVKIT_VERSION "2.12.1"
!define W64DEVKIT_SFX_NAME "w64devkit-x64-${W64DEVKIT_VERSION}.7z.exe"
!define UNINSTALL_REGISTRY_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\CodeNova"
!define START_MENU_FOLDER "CodeNova"

; --- Compression ---
; Intentionally omit /SOLID so per-file `SetCompress off` below actually works!
; With /SOLID enabled, NSIS ignores per-file SetCompress off and wastes time
; re-compressing the already LZMA2-packed 66.3 MiB w64devkit SFX archive.
SetCompressor /FINAL lzma

; --- Standard built-in headers only (zero third-party plugins) ---
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"

; --- Installer attributes ---
Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\CodeNova"
InstallDirRegKey HKCU "${UNINSTALL_REGISTRY_KEY}" "InstallLocation"
RequestExecutionLevel user
ShowInstDetails show
ShowUnInstDetails show
SetOverwrite on

; --- PE VersionInfo ---
VIProductVersion "${APP_VI_VERSION}"
VIAddVersionKey /LANG=1033 "ProductName" "${APP_NAME}"
VIAddVersionKey /LANG=1033 "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=1033 "FileDescription" "${APP_NAME} Setup Installer (with offline w64devkit C++ toolchain)"
VIAddVersionKey /LANG=1033 "FileVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=1033 "ProductVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "CodeNova; bundles MinGW-w64 / w64devkit (see COPYING.MinGW-w64-runtime.txt)"

; --- Branding & MUI2 configuration ---
!define MUI_ICON "${ICON_PATH}"
!define MUI_UNICON "${ICON_PATH}"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TITLE "Welcome to ${APP_NAME} ${APP_VERSION} Setup"
!define MUI_WELCOMEPAGE_TEXT "This wizard installs ${APP_NAME} — a Rust-powered C++ IDE — together with the offline w64devkit v${W64DEVKIT_VERSION} toolchain (g++, gdb, cmake, ninja, make, bash).$\r$\n$\r$\nNo administrator rights or internet connection are required."
!define MUI_FINISHPAGE_RUN "$INSTDIR\codenova.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APP_NAME}"

; --- Installer wizard pages (automatically skipped in /S silent mode) ---
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${COPYING_FILE}"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

; --- Uninstaller wizard pages ---
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

; --- Lifecycle hooks ---
!include "hooks.nsh"

Function .onInit
  SetShellVarContext current
FunctionEnd

Function un.onInit
  SetShellVarContext current
FunctionEnd

Section "${APP_NAME} (Required)" SecMain
  SectionIn RO
  SetShellVarContext current

  !insertmacro CODENOVA_HOOK_PREINSTALL

  ; 1. Install core CodeNova binary (compressed with lzma).
  SetOutPath "$INSTDIR"
  File "/oname=codenova.exe" "${APP_EXE}"

  ; 2. Replace starter C++ project templates cleanly on upgrades.
  RMDir /r "$INSTDIR\templates"
  SetOutPath "$INSTDIR\templates"
  File /r "${TEMPLATES_DIR}\*"

  ; 3. Ship MinGW-w64 / winpthreads redistribution notice alongside THIRD_PARTY_NOTICES.
  ;    (w64devkit\COPYING.MinGW-w64-runtime.txt is also unpacked from the archive root.)
  SetOutPath "$INSTDIR\THIRD_PARTY_NOTICES"
  File "/oname=COPYING.MinGW-w64-runtime.txt" "${COPYING_FILE}"

  ; 4. Stage w64devkit v2.12.1 7-Zip SFX uncompressed to preserve its Authenticode
  ;    signature and avoid slow LZMA re-compression (66.3 MiB stored verbatim).
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  SetCompress off
  File "/oname=${W64DEVKIT_SFX_NAME}" "${W64DEVKIT_SFX}"
  SetCompress auto

  ; 5. Strip trailing slash(es) from $INSTDIR into $R0 before passing -o"$R0" so a
  ;    trailing backslash never escapes the closing double quote in the SFX command line.
  ;    For a bare drive root like "C:\", append "." -> "C:\.".
  StrCpy $R0 "$INSTDIR"
  ${Do}
    StrCpy $R1 $R0 1 -1
    ${If} $R1 == "\"
    ${OrIf} $R1 == "/"
      StrLen $R2 $R0
      ${If} $R2 <= 3
        StrCpy $R0 "$R0."
        ${Break}
      ${EndIf}
      StrCpy $R0 $R0 -1
    ${Else}
      ${Break}
    ${EndIf}
  ${Loop}

  ; 6. Extract offline w64devkit toolchain into $INSTDIR (archive has PREFIX=/w64devkit,
  ;    producing $INSTDIR\w64devkit\bin\g++.exe).
  ;    Note: w64devkit's bundled SFX is 7-Zip SFXWin (-mwindows), so it shows a 7-Zip
  ;    progress dialog even during NSIS /S silent installs. Replacing this call with a
  ;    console 7z.exe/7zr.exe invocation is required if fully windowless CI output is desired.
  DetailPrint "Extracting offline w64devkit v${W64DEVKIT_VERSION} toolchain to $INSTDIR..."
  SetOutPath "$INSTDIR"
  ExecWait '"$PLUGINSDIR\${W64DEVKIT_SFX_NAME}" -o"$R0" -y' $R3

  ; Remove staged SFX immediately (NSIS also cleans $PLUGINSDIR on exit).
  Delete "$PLUGINSDIR\${W64DEVKIT_SFX_NAME}"

  ${If} $R3 != 0
    DetailPrint "ERROR: w64devkit extraction failed with exit code $R3."
    ${IfNot} ${Silent}
      MessageBox MB_OK|MB_ICONSTOP "Failed to extract the bundled w64devkit C++ toolchain (exit code $R3).$\r$\nInstallation cannot continue."
    ${EndIf}
    SetErrorLevel 1
    Abort "w64devkit extraction failed (exit code $R3)."
  ${EndIf}

  ${IfNot} ${FileExists} "$INSTDIR\w64devkit\bin\g++.exe"
    DetailPrint "ERROR: Expected toolchain binary missing: $INSTDIR\w64devkit\bin\g++.exe"
    ${IfNot} ${Silent}
      MessageBox MB_OK|MB_ICONSTOP "Bundled toolchain verification failed: w64devkit\bin\g++.exe was not found after extraction."
    ${EndIf}
    SetErrorLevel 1
    Abort "w64devkit\bin\g++.exe missing after extraction."
  ${EndIf}

  ; 7. Write uninstaller.
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; 8. Per-user Start Menu and Desktop shortcuts.
  CreateDirectory "$SMPROGRAMS\${START_MENU_FOLDER}"
  CreateShortcut "$SMPROGRAMS\${START_MENU_FOLDER}\${APP_NAME}.lnk" "$INSTDIR\codenova.exe" "" "$INSTDIR\codenova.exe" 0
  CreateShortcut "$SMPROGRAMS\${START_MENU_FOLDER}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\Uninstall.exe" 0
  CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\codenova.exe" "" "$INSTDIR\codenova.exe" 0

  ; 9. Register Add/Remove Programs entry strictly under HKCU.
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0

  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" "URLInfoAbout" "${APP_URL}"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" "DisplayIcon" "$INSTDIR\codenova.exe,0"
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_REGISTRY_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_REGISTRY_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_REGISTRY_KEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNINSTALL_REGISTRY_KEY}" "EstimatedSize" "$0"

  !insertmacro CODENOVA_HOOK_POSTINSTALL
SectionEnd

Section "Uninstall"
  SetShellVarContext current

  !insertmacro CODENOVA_HOOK_PREUNINSTALL

  ; Remove shortcuts.
  Delete "$DESKTOP\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${START_MENU_FOLDER}\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${START_MENU_FOLDER}\Uninstall ${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${START_MENU_FOLDER}"

  ; Remove installed application, templates, notices, and bundled toolchain.
  ; User configuration in %APPDATA%\CodeNova is intentionally preserved.
  Delete "$INSTDIR\codenova.exe"
  RMDir /r "$INSTDIR\w64devkit"
  RMDir /r "$INSTDIR\templates"
  RMDir /r "$INSTDIR\THIRD_PARTY_NOTICES"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  ; Remove per-user Add/Remove Programs registration.
  DeleteRegKey HKCU "${UNINSTALL_REGISTRY_KEY}"

  !insertmacro CODENOVA_HOOK_POSTUNINSTALL
SectionEnd
