Unicode true

!ifndef VERSION
  !define VERSION "0.4.0"
!endif
!ifndef VERSION_NUMERIC
  !define VERSION_NUMERIC "0.4.0.0"
!endif
!ifndef SOURCE_DIR
  !define SOURCE_DIR "..\..\target\release"
!endif

Name "RustChamber"
Caption "RustChamber ${VERSION}"
OutFile "..\..\dist\RustChamber-${VERSION}-windows-x64.exe"
InstallDir "$LOCALAPPDATA\Programs\RustChamber"
InstallDirRegKey HKCU "Software\RustChamber" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUninstDetails show

VIProductVersion "${VERSION_NUMERIC}"
VIAddVersionKey "ProductName" "RustChamber"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "RustChamber installer"
VIAddVersionKey "CompanyName" "RustChamber"
VIAddVersionKey "LegalCopyright" "MIT License"

!include "MUI2.nsh"
!include "LogicLib.nsh"

!define MUI_ICON "AppIcon.ico"
!define MUI_UNICON "AppIcon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\rchamber.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch RustChamber"
!define MUI_FINISHPAGE_LINK "RustChamber on GitHub"
!define MUI_FINISHPAGE_LINK_LOCATION "https://github.com/rustchamber/rustchamber"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "..\..\LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "RustChamber" SecMain
  SectionIn RO
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  File "${SOURCE_DIR}\rchamber.exe"
  File "/oname=RustChamber.ico" "AppIcon.ico"
  File "..\..\README.md"
  File "..\..\LICENSE"
  File "..\..\NOTICE"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  WriteRegStr HKCU "Software\RustChamber" "InstallDir" "$INSTDIR"

  ; Register the rchamber:// URL scheme for the current user.
  WriteRegStr HKCU "Software\Classes\rchamber" "" "URL:rchamber Protocol"
  WriteRegStr HKCU "Software\Classes\rchamber" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\rchamber\DefaultIcon" "" "$INSTDIR\RustChamber.ico"
  WriteRegStr HKCU "Software\Classes\rchamber\shell\open\command" "" '"$INSTDIR\rchamber.exe" "%1"'

  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustChamber" "DisplayName" "RustChamber"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustChamber" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustChamber" "Publisher" "lipecode"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustChamber" "DisplayIcon" "$INSTDIR\RustChamber.ico"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustChamber" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustChamber" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustChamber" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustChamber" "URLInfoAbout" "https://rustchamber.dev"
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustChamber" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustChamber" "NoRepair" 1

  CreateDirectory "$SMPROGRAMS\RustChamber"
  CreateShortcut "$SMPROGRAMS\RustChamber\RustChamber.lnk" "$INSTDIR\rchamber.exe" "" "$INSTDIR\RustChamber.ico" 0
  CreateShortcut "$SMPROGRAMS\RustChamber\Uninstall RustChamber.lnk" "$INSTDIR\uninstall.exe"
SectionEnd

Section "Desktop shortcut" SecDesktop
  SetShellVarContext current
  CreateShortcut "$DESKTOP\RustChamber.lnk" "$INSTDIR\rchamber.exe" "" "$INSTDIR\RustChamber.ico" 0
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "RustChamber, its icon and documentation."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "Add a RustChamber shortcut to the desktop."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  SetShellVarContext current
  Delete "$DESKTOP\RustChamber.lnk"
  RMDir /r "$SMPROGRAMS\RustChamber"
  Delete "$INSTDIR\rchamber.exe"
  Delete "$INSTDIR\RustChamber.ico"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\NOTICE"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustChamber"
  DeleteRegKey HKCU "Software\RustChamber"
  DeleteRegKey HKCU "Software\Classes\rchamber"
SectionEnd
