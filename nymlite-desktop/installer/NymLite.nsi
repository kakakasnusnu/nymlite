; NymLite installer (NSIS). One elevated setup: app + optional bundled
; nym-vpnd daemon service + shortcuts. The official Nym GUI app is
; never installed — the daemon payload is extracted/registered by
; NymLite.exe --install-daemon (inherits installer elevation).
;
; Build: makensis -DSRCDIR=<dir containing NymLite.exe> NymLite.nsi
; Optional: -DVERSION=x.y.z  -DOUTFILE=name.exe

Unicode True
RequestExecutionLevel admin
SetCompressor /SOLID lzma

!ifndef VERSION
  !define VERSION "0.1.0"
!endif
!ifndef OUTFILE
  !define OUTFILE "NymLite_${VERSION}_x64-setup.exe"
!endif
!ifndef SRCDIR
  !error "Pass -DSRCDIR=<dir containing NymLite.exe>"
!endif

Name "NymLite"
OutFile "${OUTFILE}"
InstallDir "$PROGRAMFILES64\NymLite"
InstallDirRegKey HKLM "Software\NymLite" "InstallDir"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "NymLite"
VIAddVersionKey "FileDescription" "NymLite Installer"
VIAddVersionKey "FileVersion" "${VERSION}.0"
VIAddVersionKey "ProductVersion" "${VERSION}.0"
VIAddVersionKey "CompanyName" "NymLite"
VIAddVersionKey "LegalCopyright" "GPL-3.0"

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "nsDialogs.nsh"
!include "FileFunc.nsh"

!define MUI_ABORTWARNING
!define MUI_ICON "${__FILEDIR__}\assets\installer.ico"
!define MUI_UNICON "${__FILEDIR__}\assets\installer.ico"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_BITMAP "${__FILEDIR__}\assets\header.bmp"
!define MUI_WELCOMEPAGE_BITMAP "${__FILEDIR__}\assets\welcome.bmp"
!define MUI_UNWELCOMEPAGE_BITMAP "${__FILEDIR__}\assets\welcome.bmp"
!define MUI_WELCOMEPAGE_TITLE "Welcome to NymLite Setup"
!define MUI_WELCOMEPAGE_TEXT "NymLite is a native Windows client for the Nym network.$\r$\n$\r$\nSetup installs NymLite and, optionally, the bundled Nym daemon service (nym-vpnd) that provides the tunnel. The official Nym GUI app is not installed.$\r$\n$\r$\nClick Next to continue."
; Auto-launch on Finish, Mullvad-style: no checkbox, plain
; ExecShell from this elevated installer process, so NymLite.exe
; starts elevated (the daemon authenticates it by install path,
; not integrity level). Accepted convenience tradeoff; see
; SECURITY.md. The LEAVE hook is bound just before
; MUI_PAGE_FINISH below (it attaches to the next page macro).

Function FinishLaunch
  ExecShell "open" '"$INSTDIR\NymLite.exe"'
FunctionEnd

Var OptDaemon
Var OptDesktop
Var OptStartMenu
Var OptRemoveDaemon
Var DaemonDetected
Var DaemonOurs

; The install directory must stay under %ProgramFiles%: the daemon
; authenticates its client by install location, which is only sound
; in an admin-writable directory (see SECURITY.md). Enforced on
; leaving the directory page, not just documented.
!define MUI_DIRECTORYPAGE_TEXT_TOP "Setup will install NymLite in the folder below. The folder must be under %ProgramFiles% (the bundled daemon service authenticates the app by its install location, which requires an admin-writable directory):"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${__FILEDIR__}\..\..\LICENSE"
; MUI_PAGE_CUSTOMFUNCTION_LEAVE binds to the first page declared
; after it (the directory page here): validate $INSTDIR on leave.
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE DirGuardLeave
!insertmacro MUI_PAGE_DIRECTORY
Page custom ComponentsPageCreate ComponentsPageLeave
!insertmacro MUI_PAGE_INSTFILES
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE FinishLaunch
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

!insertmacro MUI_LANGUAGE "English"

; FindChar: $R0 = haystack, $R1 = needle character (1-char string).
; Result $R2 = index of first match, or -1. Uses $R7/$R8/$R9.
Function FindChar
  StrLen $R8 $R0
  StrCpy $R9 0
  StrCpy $R2 -1
  ${While} $R9 < $R8
    StrCpy $R7 $R0 1 $R9
    ${If} $R7 == $R1
      StrCpy $R2 $R9
      ${Break}
    ${EndIf}
    IntOp $R9 $R9 + 1
  ${EndWhile}
FunctionEnd

; Rejects an install directory outside %ProgramFiles% (admin-only
; trust anchor for the location-pinned IPC auth; see SECURITY.md).
Function DirGuardLeave
  StrLen $0 $PROGRAMFILES64
  StrCpy $1 $INSTDIR $0
  ${If} $1 != $PROGRAMFILES64
    MessageBox MB_ICONSTOP|MB_OK "NymLite must be installed under $PROGRAMFILES64. Your chosen folder ($INSTDIR) is outside it.$\r$\n$\r$\nThe bundled daemon authenticates NymLite by its install location, which is only safe in an admin-writable directory. Choose a folder under %ProgramFiles%."
    Abort
  ${EndIf}
  ; Boundary check: the character after the prefix must be a path
  ; separator (or end of string), so "%ProgramFiles%\..\evil" style
  ; prefixes and lookalikes like "…\Program Files Evil" fail. Dot
  ; segments are rejected too: the folder must be a plain subpath.
  StrCpy $1 $INSTDIR "" $0
  ${If} $1 == ""
    MessageBox MB_ICONSTOP|MB_OK "Choose a subfolder of $PROGRAMFILES64 (for example $PROGRAMFILES64\NymLite), not $PROGRAMFILES64 itself."
    Abort
  ${EndIf}
  StrCpy $2 $1 1
  ${If} $2 != '\'
    MessageBox MB_ICONSTOP|MB_OK "NymLite must be installed in a folder under $PROGRAMFILES64."
    Abort
  ${EndIf}
  ; Reject ".." segments anywhere (manual scan; NSIS has no Contains).
  StrCpy $3 $INSTDIR
  DirGuardDotLoop:
    StrCpy $R0 $3
    StrCpy $R1 '.'
    Call FindChar
    ${If} $R2 < 0
      Goto DirGuardDotDone
    ${EndIf}
    IntOp $4 $R2 + 1
    StrCpy $5 $3 1 $4
    ${If} $5 == '.'
      MessageBox MB_ICONSTOP|MB_OK "The install folder must not contain '..' path segments."
      Abort
    ${EndIf}
    StrCpy $3 $3 "" $4
    Goto DirGuardDotLoop
  DirGuardDotDone:
FunctionEnd

Function .onInit
  ; Re-validate the install dir at startup too: silent/preset
  ; installs (/S with /D=..., or a pre-seeded InstallDirRegKey) skip
  ; the directory page where DirGuardLeave normally runs.
  Call DirGuardLeave
  ; "Existing daemon" requires the registered binary to actually exist
  ; on disk — a delete-pending/stale registration left by an uninstall
  ; (registry queryable, files gone) must not suppress installation.
  ; Classification matters: OURS (the NymLite-patched daemon next to
  ; its expected install dir) is verified/refreshed in place; a
  ; FOREIGN daemon (e.g. the official Nym app's, which would reject
  ; our unsigned client) is offered for explicit replacement.
  ReadRegStr $0 HKLM "SYSTEM\CurrentControlSet\Services\nym-vpnd" "ImagePath"
  StrCpy $DaemonDetected 0
  StrCpy $DaemonOurs 0
  ${If} $0 != ""
    ; Derive the registered binary path from ImagePath itself
    ; (quoted: `"C:\...\nym-vpnd.exe" -v ...`; unquoted: cut at the
    ; first space) so a daemon registered at a custom path is
    ; detected, not just the two well-known install dirs.
    StrCpy $1 $0 1
    ${If} $1 == '"'
      StrCpy $1 $0 "" 1
      StrCpy $R0 $1
      StrCpy $R1 '"'
      Call FindChar
      ${If} $R2 >= 0
        StrCpy $1 $1 $R2
      ${Else}
        StrCpy $1 ""
      ${EndIf}
    ${Else}
      StrCpy $R0 $0
      StrCpy $R1 ' '
      Call FindChar
      ${If} $R2 >= 0
        StrCpy $1 $1 $R2
      ${Else}
        StrCpy $1 $0
      ${EndIf}
    ${EndIf}
    ${If} ${FileExists} "$1"
      StrCpy $DaemonDetected 1
      ${If} $1 == "$PROGRAMFILES64\NymLite\nym-vpnd.exe"
        StrCpy $DaemonOurs 1
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ${If} ${FileExists} "$PROGRAMFILES64\NymLite\nym-vpnd.exe"
    StrCpy $DaemonDetected 1
    StrCpy $DaemonOurs 1
  ${ElseIf} ${FileExists} "$PROGRAMFILES64\NymVPN\nym-vpnd.exe"
    StrCpy $DaemonDetected 1
  ${EndIf}
FunctionEnd

Function ComponentsPageCreate
  StrCpy $OptDaemon 1
  StrCpy $OptDesktop 0
  StrCpy $OptStartMenu 1
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}
  ${NSD_CreateLabel} 0 0 100% 36u "Choose what to install:"
  Pop $0
  ${NSD_CreateCheckbox} 8u 40u 100% 10u "Install NymLite"
  Pop $0
  ${NSD_SetState} $0 ${BST_CHECKED}
  EnableWindow $0 0
  ${If} $DaemonOurs == 1
    ${NSD_CreateCheckbox} 8u 56u 100% 10u "Nym daemon service (bundled) - existing NymLite daemon detected"
    Pop $1
    StrCpy $OptDaemon 0
    ${NSD_SetState} $1 ${BST_UNCHECKED}
    EnableWindow $1 0
  ${ElseIf} $DaemonDetected == 1
    ; A foreign daemon (e.g. the official Nym app's) would reject our
    ; unsigned client, so never promise it "will be used as-is":
    ; offer explicit replacement of its service registration. Its
    ; files are left untouched; only the registration is replaced.
    ${NSD_CreateCheckbox} 8u 56u 100% 10u "Install Nym daemon service (bundled) - replaces existing non-NymLite daemon"
    Pop $1
    ${NSD_SetState} $1 ${BST_CHECKED}
    ${NSD_OnChange} $1 ComponentsDaemonToggle
  ${Else}
    ${NSD_CreateCheckbox} 8u 56u 100% 10u "Install Nym daemon service (bundled, SHA-256 verified)"
    Pop $1
    ${NSD_SetState} $1 ${BST_CHECKED}
    ${NSD_OnChange} $1 ComponentsDaemonToggle
  ${EndIf}
  ${NSD_CreateCheckbox} 8u 72u 100% 10u "Start Menu shortcut"
  Pop $2
  ${NSD_SetState} $2 ${BST_CHECKED}
  ${NSD_OnChange} $2 ComponentsStartMenuToggle
  ${NSD_CreateCheckbox} 8u 88u 100% 10u "Desktop shortcut"
  Pop $3
  ${NSD_OnChange} $3 ComponentsDesktopToggle
  ${NSD_CreateLabel} 0 104u 100% 36u "The daemon is the NymLite-patched nym-vpnd service, installed from the SHA-256-verified payload bundled in this setup. Existing NymLite daemon: verified and refreshed if needed. Existing non-NymLite daemon: replaced (service registration only, its files untouched) if its checkbox stays ticked. No Nym GUI app is installed or downloaded."
  Pop $0
  nsDialogs::Show
FunctionEnd

Function ComponentsDaemonToggle
  Pop $0
  ${NSD_GetState} $0 $OptDaemon
FunctionEnd

Function ComponentsStartMenuToggle
  Pop $0
  ${NSD_GetState} $0 $OptStartMenu
FunctionEnd

Function ComponentsDesktopToggle
  Pop $0
  ${NSD_GetState} $0 $OptDesktop
FunctionEnd

Function ComponentsPageLeave
FunctionEnd

Section "NymLite" SecApp
  SectionIn RO
  ; Stop a running app first so NymLite.exe is not locked when
  ; overwritten on reinstall/upgrade (mirrors the uninstall section;
  ; the finish-page auto-launch leaves it running after install).
  nsExec::ExecToLog 'taskkill /IM NymLite.exe /F'
  Sleep 500
  SetOutPath "$INSTDIR"
  File "${SRCDIR}\NymLite.exe"

  ${If} $OptDaemon == 1
    DetailPrint "Installing Nym daemon service (bundled)..."
    nsExec::ExecToLog '"$INSTDIR\NymLite.exe" --install-daemon'
    Pop $0
    ; --install-daemon exits 0 only when the service is RUNNING with
    ; its binary on disk. Verify both before claiming success.
    ${If} $0 == 0
    ${AndIf} ${FileExists} "$INSTDIR\nym-vpnd.exe"
      WriteRegStr HKLM "Software\NymLite" "DaemonInstalledByUs" "1"
    ${Else}
      MessageBox MB_ICONSTOP|MB_OK "The Nym daemon service could not be installed (exit $0). NymLite was installed without it; open NymLite and use its setup screen to install the daemon."
    ${EndIf}
  ${ElseIf} $DaemonOurs == 1
    ; Refresh-in-place: --install-daemon re-hashes the registered
    ; binaries against the embedded manifest and only reinstalls
    ; when something is missing or stale.
    DetailPrint "Verifying existing NymLite daemon service..."
    nsExec::ExecToLog '"$INSTDIR\NymLite.exe" --install-daemon'
    Pop $0
    ; Same success bar as the fresh-install branch: exit 0 AND the
    ; daemon binary on disk in this install dir.
    ${If} $0 == 0
    ${AndIf} ${FileExists} "$INSTDIR\nym-vpnd.exe"
      WriteRegStr HKLM "Software\NymLite" "DaemonInstalledByUs" "1"
    ${Else}
      MessageBox MB_ICONEXCLAMATION|MB_OK "The existing Nym daemon service could not be verified/refreshed (exit $0). It was left as-is; open NymLite and use its setup screen if the daemon does not work."
    ${EndIf}
  ${EndIf}

  ${If} $OptStartMenu == 1
    CreateDirectory "$SMPROGRAMS\NymLite"
    CreateShortCut "$SMPROGRAMS\NymLite\NymLite.lnk" "$INSTDIR\NymLite.exe"
  ${EndIf}
  ${If} $OptDesktop == 1
    CreateShortCut "$DESKTOP\NymLite.lnk" "$INSTDIR\NymLite.exe"
  ${EndIf}

  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKLM "Software\NymLite" "InstallDir" "$INSTDIR"
  WriteRegStr HKLM "Software\NymLite" "Version" "${VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NymLite" "DisplayName" "NymLite"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NymLite" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NymLite" "Publisher" "NymLite"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NymLite" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NymLite" "DisplayIcon" '"$INSTDIR\NymLite.exe"'
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NymLite" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NymLite" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NymLite" "NoModify" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NymLite" "NoRepair" 1
SectionEnd

Section "Uninstall"
  ; Stop a running app first so its files are not locked mid-delete.
  nsExec::ExecToLog 'taskkill /IM NymLite.exe /F'
  Sleep 500
  ReadRegStr $0 HKLM "Software\NymLite" "DaemonInstalledByUs"
  StrCpy $OptRemoveDaemon 0
  ${If} $0 == "1"
    ; IDYES jumps +3 to StrCpy 1; IDNO falls through to StrCpy 0.
    MessageBox MB_YESNO|MB_ICONQUESTION "Remove the Nym daemon service installed by this setup?$\r$\n$\r$\nA Nym daemon that was already on this computer before NymLite setup ran is never removed. Your NymLite settings and logs are kept." /SD IDYES IDYES +3
    StrCpy $OptRemoveDaemon 0
    Goto SkipDaemonAsk
    StrCpy $OptRemoveDaemon 1
    SkipDaemonAsk:
  ${EndIf}
  ${If} $OptRemoveDaemon == 1
  ${AndIf} $0 == "1"
    DetailPrint "Removing Nym daemon service..."
    nsExec::ExecToLog 'sc stop nym-vpnd'
    Sleep 1000
    nsExec::ExecToLog 'sc delete nym-vpnd'
    Sleep 1000
    ; Daemon payload files installed by --install-daemon.
    Delete "$INSTDIR\nym-vpnd.exe"
    Delete "$INSTDIR\nym-vpnc.exe"
    Delete "$INSTDIR\nym-socks5-proxy.exe"
    Delete "$INSTDIR\libwg.dll"
    Delete "$INSTDIR\winfw.dll"
    Delete "$INSTDIR\wintun.dll"
    Delete "$INSTDIR\nymvpn-split-tunnel.cat"
    Delete "$INSTDIR\nymvpn-split-tunnel.inf"
    Delete "$INSTDIR\nymvpn-split-tunnel.sys"
    Delete "$INSTDIR\concrt140.dll"
    Delete "$INSTDIR\msvcp140.dll"
    Delete "$INSTDIR\msvcp140_1.dll"
    Delete "$INSTDIR\msvcp140_2.dll"
    Delete "$INSTDIR\msvcp140_atomic_wait.dll"
    Delete "$INSTDIR\msvcp140_codecvt_ids.dll"
    Delete "$INSTDIR\vccorlib140.dll"
    Delete "$INSTDIR\vcruntime140.dll"
    Delete "$INSTDIR\vcruntime140_1.dll"
    Delete "$INSTDIR\vcruntime140_threads.dll"
    DeleteRegValue HKLM "Software\NymLite" "DaemonInstalledByUs"
  ${EndIf}

  Delete "$SMPROGRAMS\NymLite\NymLite.lnk"
  RMDir "$SMPROGRAMS\NymLite"
  Delete "$DESKTOP\NymLite.lnk"
  Delete "$INSTDIR\NymLite.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  ; Best-effort: the elevated installer's HKCU is the installing user.
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "NymLite"
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\NymLite"
  DeleteRegKey HKLM "Software\NymLite"
SectionEnd
