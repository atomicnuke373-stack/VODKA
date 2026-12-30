; SPDX-License-Identifier: GPL-3.0-or-later
; Update-only branch of the standard VODKA setup wizard.
!include "LogicLib.nsh"
Var action
Var result
Var detail
Var fixture
!ifdef UNIVERSAL
Var paircode
Var previous
!endif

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
  !ifdef UNIVERSAL
    StrCpy $detail "Select an intact VODKA 0.9.2, 0.9.3, 0.9.4 or 0.9.5 folder with its matching launcher, engine and shader pack. Keep any rollback folders intact."
  !else
    StrCpy $detail "Select the supported VODKA 0.9.3 folder with its original files. If recovering, keep the rollback folder intact."
  !endif
  ${ElseIf} $result == 11
    StrCpy $detail "Close the game and launcher, check free space and folder permissions, then try again. Keep the rollback folder."
  ${ElseIf} $result == 34
  !ifdef UNIVERSAL
    StrCpy $detail "VODKA ${VERSION} is installed. This wizard could not verify the previous files in VODKA rollback before 0.9.6. No files were changed."
  !else
    StrCpy $detail "VODKA ${VERSION} is installed. This wizard could not verify both files in the VODKA rollback 0.9.3 folder. No files were changed."
  !endif
  ${ElseIf} $result == 21
    StrCpy $detail "The installed version changed. Reopen this wizard to check the files again."
  ${EndIf}
  MessageBox MB_OK|MB_ICONEXCLAMATION "$detail" /SD IDOK
FunctionEnd

!ifdef UNIVERSAL
Function ReadPair
  ; Pass the complete edition and state code back to the helper. Never
  ; select a different installation or rollback edition after confirmation.
  StrCpy $paircode ""
  StrCpy $result 12
  ClearErrors
  ExecWait '"$PLUGINSDIR\VODKA-Patch.exe" --inspect "$INSTDIR\."' $result
  IfErrors reject
  ${If} $result >= 40
  ${AndIf} $result <= 59
    StrCpy $paircode $result
    ${If} $paircode < 44
      StrCpy $previous "0.9.2"
    ${ElseIf} $paircode < 52
      StrCpy $previous "0.9.3"
    ${ElseIf} $paircode < 56
      StrCpy $previous "0.9.4"
    ${Else}
      StrCpy $previous "0.9.5"
    ${EndIf}
    IntOp $result $paircode % 4
    IntOp $result $result + 30
  ${EndIf}
  reject:
FunctionEnd
!endif

Function InspectPair
  StrCpy $action ""
  !ifdef UNIVERSAL
  Call ReadPair
  StrCmp $paircode "" fail
  !else
  ClearErrors
  ExecWait '"$PLUGINSDIR\VODKA-Patch.exe" --inspect "$INSTDIR\."' $result
  IfErrors fail
  !endif
  ${If} $result == 30
    StrCpy $action "--update"
  !ifndef UNIVERSAL
  ${ElseIf} $result == 32
    StrCpy $action "--resume"
  !endif
  ${ElseIf} $result == 31
    !ifdef UNIVERSAL
    MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "VODKA ${VERSION} is already installed. Restore your verified $previous launcher and engine?" IDYES restore
    !else
    MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "VODKA ${VERSION} is already installed. Restore the original launcher and engine to 0.9.3?" IDYES restore
    !endif
    Abort
    restore:
    StrCpy $action "--restore"
  ${ElseIf} $result == 33
    !ifdef UNIVERSAL
    ${OrIf} $result == 32
    MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "An update stopped before it finished. Restore your verified $previous launcher and engine before trying again?" IDYES recover
    !else
    MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "An update stopped before it finished. Restore the verified 0.9.3 files before trying again?" IDYES recover
    !endif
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
    !ifdef UNIVERSAL
    Call ReadPair
    StrCmp $paircode "" failed
    !endif
    ReadEnvStr $action "VODKA_WIZARD_TEST_ACTION"
    StrCmp $action "--update" apply
    StrCmp $action "--restore" apply
    StrCmp $action "--recover" apply
    !ifndef UNIVERSAL
    StrCmp $action "--resume" apply
    !endif
    SetErrorLevel 20
    Quit
  apply:
    DetailPrint "Checking VODKA files and rollback copies..."
    ClearErrors
    !ifdef UNIVERSAL
    ExecWait '"$PLUGINSDIR\VODKA-Patch.exe" $action "$INSTDIR\." $paircode' $result
    !else
    ExecWait '"$PLUGINSDIR\VODKA-Patch.exe" $action "$INSTDIR\."' $result
    !endif
    IfErrors failed
    StrCmp $result "0" verified
  failed:
    Call ExplainError
    SetErrorLevel 1
    Abort "$detail"
  verified:
    ${If} $action == "--restore"
    ${OrIf} $action == "--recover"
      !ifdef UNIVERSAL
      StrCpy $0 $previous
      !else
      StrCpy $0 "0.9.3"
      !endif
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
