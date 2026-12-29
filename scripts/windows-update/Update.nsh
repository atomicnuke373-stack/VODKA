; SPDX-License-Identifier: GPL-3.0-or-later
; Update-only branch of the standard VODKA setup wizard.
!include "LogicLib.nsh"
Var action
Var result
Var detail
Var fixture

Function .onInit
  ; No unattended updates of an installation. Silent checks run only in
  ; the explicit disposable directory supplied by the build tests.
  !ifdef PREVIEW_ONLY
    ; An unverified test build cannot open the interactive installation flow.
    IfSilent 0 reject
  !else
    IfSilent 0 prepare
  !endif
    ReadEnvStr $fixture "VODKA_WIZARD_FIXTURE"
    StrCmp $fixture "" reject
    StrCmp $fixture $INSTDIR 0 reject
    IfFileExists "$INSTDIR\.vodka-wizard-fixture" prepare reject
  reject:
    SetErrorLevel 20
    Quit
  prepare:
    InitPluginsDir
    SetOutPath "$PLUGINSDIR"
    File /oname=VODKA-Patch.exe "${HELPER}"
FunctionEnd

Function ExplainError
  StrCpy $detail "VODKA could not verify this update. Keep the rollback folder and try the update again."
  ${If} $result == 10
    StrCpy $detail "Select the supported VODKA 0.9.3 folder with its original files. If recovering, keep the rollback folder intact."
  ${ElseIf} $result == 11
    StrCpy $detail "Close the game and launcher, check free space and folder permissions, then try again. Keep the rollback folder."
  ${ElseIf} $result == 34
    StrCpy $detail "VODKA ${VERSION} is installed. This wizard could not verify both files in the VODKA rollback 0.9.3 folder. No files were changed."
  ${ElseIf} $result == 21
    StrCpy $detail "The installed version changed. Reopen this wizard to check the files again."
  ${EndIf}
  MessageBox MB_OK|MB_ICONEXCLAMATION "$detail" /SD IDOK
FunctionEnd

Function InspectPair
  StrCpy $action ""
  ClearErrors
  ExecWait '"$PLUGINSDIR\VODKA-Patch.exe" --inspect "$INSTDIR\."' $result
  IfErrors fail
  ${If} $result == 30
    StrCpy $action "--update"
  ${ElseIf} $result == 32
    StrCpy $action "--resume"
  ${ElseIf} $result == 31
    MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "VODKA ${VERSION} is already installed. Restore the original launcher and engine to 0.9.3?" IDYES restore
    Abort
    restore:
    StrCpy $action "--restore"
  ${ElseIf} $result == 33
    MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "An update stopped before it finished. Restore the verified 0.9.3 files before trying again?" IDYES recover
    Abort
    recover:
    StrCpy $action "--recover"
  ${Else}
    fail:
    Call ExplainError
    Abort
  ${EndIf}
FunctionEnd

Section "Update"
  IfSilent 0 apply
    ReadEnvStr $action "VODKA_WIZARD_TEST_ACTION"
    StrCmp $action "--update" apply
    StrCmp $action "--restore" apply
    StrCmp $action "--recover" apply
    StrCmp $action "--resume" apply
    SetErrorLevel 20
    Quit
  apply:
    DetailPrint "Checking VODKA files and rollback copies..."
    ClearErrors
    ExecWait '"$PLUGINSDIR\VODKA-Patch.exe" $action "$INSTDIR\."' $result
    IfErrors failed
    StrCmp $result "0" verified
  failed:
    Call ExplainError
    SetErrorLevel 1
    Abort "$detail"
  verified:
    ${If} $action == "--restore"
    ${OrIf} $action == "--recover"
      StrCpy $0 "0.9.3"
    ${Else}
      StrCpy $0 "${VERSION}"
    ${EndIf}
    DetailPrint "Verified VODKA $0."
    IfSilent done
    SetOutPath "$INSTDIR"
    ; Only refresh an existing registration for this exact installation.
    ReadRegStr $1 HKCU "${UNINSTALL_KEY}" "InstallLocation"
    StrCmp $1 $INSTDIR 0 done
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "$0"
  done:
    SetErrorLevel 0
SectionEnd
