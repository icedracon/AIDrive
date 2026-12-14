; AIDrive installer additions (Tauri NSIS installerHooks).
;
; Tauri includes this file before it declares its pages, so the SHOW and
; LEAVE callbacks defined here attach to the first page, the welcome page:
; that is where the "Start AIDrive when I sign in to Windows" checkbox lives.
; The Run value it writes is the one the app's tray toggle uses and the one
; Tauri's uninstaller removes (HKCU ...\Run, value named after the product).

!include LogicLib.nsh
!include nsDialogs.nsh

!define AIDRIVE_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define AIDRIVE_KEY "Software\AIDrive\Desktop"
; Tauri's per-user default is %LOCALAPPDATA%\<product>, which for AIDrive is
; the data folder of aidrive-api and the `aidrive` CLI (local.key, bin\).
; Programs go to the usual per-user programs folder instead.
!define AIDRIVE_DATA_FOLDER "$LOCALAPPDATA\AIDrive"
!define AIDRIVE_PROGRAM_FOLDER "$LOCALAPPDATA\Programs\AIDrive"

Var AIDriveAutostartBox
; "1" checked, "0" unchecked, "" the page was not shown (silent or passive).
Var AIDriveAutostart
; Assistants to connect at the app's first healthy start (the database does
; not exist yet while installing): one box each, checked when the client is
; found on this PC, greyed out when it is not. "" = the page was not shown.
Var AIDriveClaudeBox
Var AIDriveCodexBox
Var AIDriveOpenCodeBox
Var AIDriveConnect

; A client counts as found when its folder or program exists: the folder for
; an install that has run once, the program for npm or the native installer.
!macro AIDRIVE_CLIENT_BOX BOX FOLDER EXE NPM
  StrCpy $0 "0"
  IfFileExists "${FOLDER}\*.*" 0 +2
    StrCpy $0 "1"
  IfFileExists "${EXE}" 0 +2
    StrCpy $0 "1"
  IfFileExists "${NPM}" 0 +2
    StrCpy $0 "1"
  SetCtlColors ${BOX} "" "${MUI_BGCOLOR}"
  ${If} $0 == "1"
    ${NSD_Check} ${BOX}
  ${Else}
    EnableWindow ${BOX} 0
  ${EndIf}
!macroend

!define MUI_PAGE_CUSTOMFUNCTION_SHOW AIDriveWelcomeShow
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE AIDriveWelcomeLeave

Function AIDriveWelcomeShow
  ${If} $INSTDIR == "${AIDRIVE_DATA_FOLDER}"
    StrCpy $INSTDIR "${AIDRIVE_PROGRAM_FOLDER}"
  ${EndIf}
  ${NSD_CreateCheckbox} 120u 142u 195u 12u "Start AIDrive when I sign in to Windows"
  Pop $AIDriveAutostartBox
  SetCtlColors $AIDriveAutostartBox "" "${MUI_BGCOLOR}"
  ${NSD_CreateLabel} 120u 158u 195u 10u "Connect the assistants found on this PC:"
  Pop $0
  SetCtlColors $0 "" "${MUI_BGCOLOR}"
  ${NSD_CreateCheckbox} 120u 170u 64u 12u "Claude Code"
  Pop $AIDriveClaudeBox
  ${NSD_CreateCheckbox} 186u 170u 50u 12u "Codex"
  Pop $AIDriveCodexBox
  ${NSD_CreateCheckbox} 238u 170u 64u 12u "OpenCode"
  Pop $AIDriveOpenCodeBox
  !insertmacro AIDRIVE_CLIENT_BOX $AIDriveClaudeBox "$PROFILE\.claude" "$PROFILE\.local\bin\claude.exe" "$APPDATA\npm\claude.cmd"
  !insertmacro AIDRIVE_CLIENT_BOX $AIDriveCodexBox "$PROFILE\.codex" "$PROFILE\.codex\bin\codex.exe" "$APPDATA\npm\codex.cmd"
  !insertmacro AIDRIVE_CLIENT_BOX $AIDriveOpenCodeBox "$PROFILE\.config\opencode" "$PROFILE\.opencode\bin\opencode.exe" "$APPDATA\npm\opencode.cmd"
  ; Fresh install: on. Update: keep what the owner has now.
  ReadRegStr $0 HKCU "${AIDRIVE_KEY}" "Installed"
  ReadRegStr $1 HKCU "${AIDRIVE_RUN_KEY}" "AIDrive"
  ${If} $0 != "1"
  ${OrIf} $1 != ""
    ${NSD_Check} $AIDriveAutostartBox
  ${EndIf}
FunctionEnd

Function AIDriveWelcomeLeave
  ${NSD_GetState} $AIDriveAutostartBox $AIDriveAutostart
  ; "claude,codex,opencode" or a subset; "none" when every box is clear.
  StrCpy $AIDriveConnect ""
  ${NSD_GetState} $AIDriveClaudeBox $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $1 "claude,"
    StrCpy $AIDriveConnect "$AIDriveConnect$1"
  ${EndIf}
  ${NSD_GetState} $AIDriveCodexBox $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $1 "codex,"
    StrCpy $AIDriveConnect "$AIDriveConnect$1"
  ${EndIf}
  ${NSD_GetState} $AIDriveOpenCodeBox $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $1 "opencode,"
    StrCpy $AIDriveConnect "$AIDriveConnect$1"
  ${EndIf}
  ${If} $AIDriveConnect == ""
    StrCpy $AIDriveConnect "none"
  ${EndIf}
FunctionEnd

; A running AIDrive is asked to stop its database cleanly before files are
; replaced or removed; Tauri's own check would end it without that.
!macro AIDRIVE_QUIT_RUNNING
  IfFileExists "$INSTDIR\${MAINBINARYNAME}.exe" 0 +2
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --quit'
!macroend

!macro NSIS_HOOK_PREINSTALL
  ${If} $INSTDIR == "${AIDRIVE_DATA_FOLDER}"
    StrCpy $INSTDIR "${AIDRIVE_PROGRAM_FOLDER}"
    SetOutPath $INSTDIR
  ${EndIf}
  !insertmacro AIDRIVE_QUIT_RUNNING
!macroend

!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr HKCU "${AIDRIVE_KEY}" "Installed" "1"
  ${If} $AIDriveAutostart == "1"
    WriteRegStr HKCU "${AIDRIVE_RUN_KEY}" "${PRODUCTNAME}" '"$INSTDIR\${MAINBINARYNAME}.exe" --autostart'
  ${ElseIf} $AIDriveAutostart == "0"
    DeleteRegValue HKCU "${AIDRIVE_RUN_KEY}" "${PRODUCTNAME}"
  ${EndIf}
  ; The app connects these at its first healthy start, then clears the value.
  ${If} $AIDriveConnect != ""
    WriteRegStr HKCU "${AIDRIVE_KEY}" "ConnectClients" "$AIDriveConnect"
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro AIDRIVE_QUIT_RUNNING
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegKey HKCU "${AIDRIVE_KEY}"
    DeleteRegKey /ifempty HKCU "Software\AIDrive"
  ${EndIf}
!macroend
