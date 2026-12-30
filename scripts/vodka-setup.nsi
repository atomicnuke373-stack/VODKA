; VODKA per-user Windows installer (NSIS 3.x / MUI2)
; Built by scripts\build-release.ps1 with:
;   /DVERSION=x.y.z /DPAYLOAD=<staged-vodka-win64-dir> /DICON=<icon.ico> /DOUTFILE=<VODKA-Setup.exe>
;
; Installs into %LOCALAPPDATA%\VODKA (no admin / UAC required) so VODKA's
; built-in self-updater can update vodka-launcher.exe and vodka.exe in place.

Unicode True
!ifdef HELPER
  ; The first 0.9.3 Windows launcher validates the PE machine type.
  Target amd64-unicode
!endif

!include "MUI2.nsh"

!ifndef VERSION
  !error "VERSION must be defined (/DVERSION=x.y.z)"
!endif
!ifndef HELPER
!ifndef PAYLOAD
  !error "PAYLOAD must be defined (/DPAYLOAD=path)"
!endif
!endif
!ifndef ICON
  !error "ICON must be defined (/DICON=path)"
!endif
!ifndef OUTFILE
  !error "OUTFILE must be defined (/DOUTFILE=path)"
!endif

!define APP_NAME "VODKA"
!define PUBLISHER "skuza-oss"
!define WEBSITE "https://vodka.build/"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_NAME}"
!define APP_KEY "Software\${APP_NAME}"

!ifdef HELPER & UNIVERSAL
  Name "${APP_NAME} ${VERSION} Update (0.9.2, 0.9.3 or 0.9.4)"
!else
  Name "${APP_NAME} ${VERSION}"
!endif
OutFile "${OUTFILE}"
!ifdef HELPER
  ; When browsing to an existing portable copy, keep the selected folder
  ; exactly as chosen. The trailing slash disables NSIS subfolder appending.
  InstallDir "$LOCALAPPDATA\${APP_NAME}\"
!else
  InstallDir "$LOCALAPPDATA\${APP_NAME}"
!endif
InstallDirRegKey HKCU "${APP_KEY}" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUnInstDetails show

; Modern UI configuration
!define MUI_ABORTWARNING
!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!ifdef HELPER
  VIProductVersion "${VERSION}.0"
  VIAddVersionKey /LANG=1033 "ProductName" "${APP_NAME}"
  VIAddVersionKey /LANG=1033 "FileDescription" "${APP_NAME} Update"
  VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}.0"
  VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"
  VIAddVersionKey /LANG=1033 "LegalCopyright" "VODKA contributors, GPL-3.0-or-later"
  !ifdef UNIVERSAL
    !define MUI_WELCOMEPAGE_TITLE "Update VODKA 0.9.2, 0.9.3 or 0.9.4 to ${VERSION}"
    !define MUI_WELCOMEPAGE_TEXT "Close the game and launcher first.$\r$\n$\r$\nChoose the folder containing your existing VODKA installation. This wizard checks both programs and the shader pack, then updates the launcher and engine together. Your settings, saves, mods and cache stay in place.$\r$\n$\r$\nKeep this wizard and the VODKA rollback before 0.9.5 folder to restore your previous version."
  !else
    !define MUI_WELCOMEPAGE_TITLE "Update ${APP_NAME} to ${VERSION}"
    !define MUI_WELCOMEPAGE_TEXT "Close the game and launcher first.$\r$\n$\r$\nSelect your existing VODKA 0.9.3 folder. This wizard updates the launcher and engine together. Your settings, saves and shader cache stay in place.$\r$\n$\r$\nRun this wizard again to restore 0.9.3 from your backup."
  !endif
  !define MUI_FINISHPAGE_TITLE "VODKA is ready"
  !define MUI_FINISHPAGE_TEXT "The launcher and engine passed verification. You can use your existing VODKA shortcut."
!else
!define MUI_WELCOMEPAGE_TITLE "Install ${APP_NAME} ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "This wizard installs ${APP_NAME} and its launcher into your user folder (no administrator rights needed).$\r$\n$\r$\nAfter installation, launch ${APP_NAME} from your Desktop or Start Menu shortcut to set up your files and start playing."
!endif
!define MUI_FINISHPAGE_RUN "$INSTDIR\vodka-launcher.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APP_NAME}"
!define MUI_FINISHPAGE_NOAUTOCLOSE

!insertmacro MUI_PAGE_WELCOME
!ifdef HELPER
  !define MUI_PAGE_HEADER_TEXT "Choose the VODKA folder"
  !define MUI_PAGE_HEADER_SUBTEXT "Select the folder containing your existing launcher and engine."
  !ifdef UNIVERSAL
    !define MUI_DIRECTORYPAGE_TEXT_TOP "Choose the VODKA 0.9.2, 0.9.3 or 0.9.4 folder to update. For a restore, choose the same folder you updated with this wizard."
  !else
    !define MUI_DIRECTORYPAGE_TEXT_TOP "Choose the VODKA installation to update. Restoring 0.9.3 requires both verified backup files from this wizard."
  !endif
  !define MUI_PAGE_CUSTOMFUNCTION_LEAVE InspectPair
  !define MUI_DIRECTORYPAGE_VERIFYONLEAVE
  InstallButtonText "Continue"
!endif
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!ifndef HELPER
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH
!endif

!insertmacro MUI_LANGUAGE "English"

!ifdef HELPER
!include "windows-update\Update.nsh"
!else
Section "Install" SecInstall
  SetOutPath "$INSTDIR"

  ; Copy only the release payload; never delete user-downloaded runtimes
  ; (dlss, fsr, streamline, D3D12, xess, mfg, mods, bindings.ini) on upgrade.
  File /r "${PAYLOAD}\*.*"

  ; Save install dir for future upgrades
  WriteRegStr HKCU "${APP_KEY}" "InstallDir" "$INSTDIR"

  ; Write uninstaller and HKCU Add/Remove Programs metadata
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Size of the files this installer ships, in KB. Measuring $INSTDIR instead
  ; would walk every runtime, mod and cache the user keeps there, which takes
  ; minutes on an upgrade and delays the shortcuts and registry entries below.
  SectionGetSize ${SecInstall} $0

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "${WEBSITE}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "HelpLink" "${WEBSITE}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\vodka-launcher.exe,0"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0

  ; Start Menu and Desktop shortcuts (WorkingDirectory = $INSTDIR)
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\vodka-launcher.exe" "" "$INSTDIR\vodka-launcher.exe" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe"
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\vodka-launcher.exe" "" "$INSTDIR\vodka-launcher.exe" 0
SectionEnd

Section "Uninstall"
  ; Remove shortcuts
  Delete "$DESKTOP\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"

  ; Remove only files/folders installed by VODKA (preserve user files if any)
  !include "${UNINSTALL_FILES}"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR\shader-replace"
  RMDir "$INSTDIR\scripts"
  RMDir "$INSTDIR\linux"
  RMDir "$INSTDIR\licenses"
  RMDir "$INSTDIR"

  ; Clean registry entries
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "${APP_KEY}"
SectionEnd
!endif
