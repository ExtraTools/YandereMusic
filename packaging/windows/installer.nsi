# Установка и удаление в пределах профиля текущего пользователя.
Target amd64-unicode
Unicode true
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor /SOLID lzma
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "WinVer.nsh"
!include "${STAGE}\files.nsh"

!define NAME "Яндекс Музыка RS"
!define EXE "yamusic-rs.exe"
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\ExtraTools.YandexMusicRS"
# Существующую установку обновляем в её каталоге. Учитываем только
# стандартный каталог предшественника и его собственный деинсталлятор.
!define PREVIOUS "YandereMusic"
!define OLDKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\ExtraTools.${PREVIOUS}"
!define RUNKEY "Software\Microsoft\Windows\CurrentVersion\Run"
Name "${NAME}"
OutFile "${PACKAGE}"
InstallDir "$LOCALAPPDATA\Programs\YandexMusicRS"
ShowInstDetails nevershow
ShowUninstDetails nevershow
VIProductVersion "${NUMERIC_VER}"
VIAddVersionKey /LANG=1049 "ProductName" "${NAME}"
VIAddVersionKey /LANG=1049 "FileDescription" "Установка ${NAME}"
VIAddVersionKey /LANG=1049 "FileVersion" "${VER}"
VIAddVersionKey /LANG=1049 "ProductVersion" "${DISPLAY_VER}"
VIAddVersionKey /LANG=1049 "LegalCopyright" "YandexMusicRS · GPL-3.0-only"
!define MUI_ICON "${STAGE}\app.ico"
!define MUI_UNICON "${STAGE}\app.ico"
# NSIS работает с файлами, нативное окно плагина отображает фактический ход
# распаковки. При тихой установке /S DLL и оформление даже не извлекаются.
!addplugindir /amd64-unicode "${STAGE}\plugins"
!insertmacro MUI_PAGE_INSTFILES
Var Interactive
Var Shortcut
Var Result
!define MUI_UNCONFIRMPAGE_TEXT_TOP "Приложение и ярлыки будут удалены. Скачанная музыка и настройки останутся на компьютере."
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Russian"

# Одновременно с проигрывателем и другим установщиком файлы не трогаем.
!macro BeginInstall
    SetShellVarContext current
    SetRegView 64
    System::Call 'kernel32::CreateMutexW(p0,i0,w "Local\yamusic_rs_single_instance")p.r0 ?e'
    Pop $1
    ${If} $0 == 0
    ${OrIf} $1 == 183
        MessageBox MB_OK|MB_ICONEXCLAMATION "Закрой ${NAME} через меню в трее и повтори установку или удаление." /SD IDOK
        SetErrorLevel 2
        Abort
    ${EndIf}
    StrCpy $9 $0
!macroend

!macro CheckConflict FILE
    IfFileExists "$INSTDIR\${FILE}" conflict
!macroend

Function .onInit
    ${IfNot} ${AtLeastWin10}
        MessageBox MB_OK|MB_ICONSTOP "Нужна Windows 10 или новее." /SD IDOK
        SetErrorLevel 3
        Abort
    ${EndIf}
    !insertmacro BeginInstall
    StrCpy $INSTDIR "$LOCALAPPDATA\Programs\YandexMusicRS"
    ReadRegStr $0 HKCU "${UNKEY}" "InstallLocation"
    ${If} $0 == "$LOCALAPPDATA\Programs\${PREVIOUS}"
        StrCpy $INSTDIR $0
    ${ElseIf} $0 == ""
        ReadRegStr $1 HKCU "${OLDKEY}" "InstallLocation"
        ${If} $1 == "$LOCALAPPDATA\Programs\${PREVIOUS}"
        ${AndIf} ${FileExists} "$1\${EXE}"
        ${AndIf} ${FileExists} "$1\Uninstall.exe"
            StrCpy $INSTDIR $1
            StrCpy $0 $1
        ${EndIf}
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\portable.flag"
        Goto conflict
    ${EndIf}
    ${If} $0 != $INSTDIR
        !insertmacro EachFile CheckConflict
        !insertmacro CheckConflict "Uninstall.exe"
    ${EndIf}
    IfSilent ready
    InitPluginsDir
    File "/oname=$PLUGINSDIR\wave.jpg" "${STAGE}\wave.jpg"
    File "/oname=$PLUGINSDIR\app.ico" "${STAGE}\app.ico"
    StrCpy $Shortcut 0
    ${If} ${FileExists} "$DESKTOP\${NAME}.lnk"
        ReadRegDWORD $0 HKCU "${UNKEY}" "DesktopShortcut"
        ${If} $0 != 1
        ${AndIf} $INSTDIR == "$LOCALAPPDATA\Programs\${PREVIOUS}"
            ReadRegDWORD $0 HKCU "${OLDKEY}" "DesktopShortcut"
        ${EndIf}
        ${If} $0 == 1
            StrCpy $Shortcut 1
        ${EndIf}
    ${EndIf}
    rssetup::Start /NOUNLOAD "$INSTDIR" "$PLUGINSDIR" "${DISPLAY_VER}" "$Shortcut"
    Pop $Shortcut
    ${If} $Shortcut == "cancel"
        SetErrorLevel 1
        Abort
    ${ElseIf} $Shortcut != "1"
    ${AndIf} $Shortcut != "0"
        MessageBox MB_OK|MB_ICONSTOP "Не удалось открыть окно установки." /SD IDOK
        SetErrorLevel 5
        Abort
    ${EndIf}
    StrCpy $Interactive 1
    SetSilent silent
    ready:
    Return
    conflict:
    MessageBox MB_OK|MB_ICONSTOP "В папке $INSTDIR уже есть другая копия. Перемести её в отдельную папку." /SD IDOK
    SetErrorLevel 4
    Abort
FunctionEnd

Function un.onInit
    !insertmacro BeginInstall
    ReadRegStr $0 HKCU "${UNKEY}" "InstallLocation"
    ${If} $0 != $INSTDIR
        SetErrorLevel 4
        Abort
    ${EndIf}
FunctionEnd

Function desktopShortcut
    # Не перезаписываем уже существующую ссылку другого приложения.
    IfFileExists "$DESKTOP\${NAME}.lnk" skipped
    ClearErrors
    CreateShortCut "$DESKTOP\${NAME}.lnk" "$INSTDIR\${EXE}"
    IfErrors skipped
    WriteRegDWORD HKCU "${UNKEY}" "DesktopShortcut" 1
    Return
    skipped:
    StrCpy $Result "no-shortcut"
FunctionEnd

Function endWindow
    ${If} $Interactive == 1
        StrCpy $Interactive 0
        rssetup::Finish /NOUNLOAD "$Result"
        Pop $Result
    ${EndIf}
FunctionEnd

Function .onInstFailed
    StrCpy $Result "error"
    Call endWindow
FunctionEnd

# Каталог $2 содержит только файлы, созданные этим экземпляром установщика.
# Если публикация оборвётся, восстановим и программу, и документы, и удаление.
!macro CommitFile NAME
    ${If} ${FileExists} "$INSTDIR\${NAME}"
        Rename "$INSTDIR\${NAME}" "$2\old-${NAME}"
        IfErrors rollback
    ${EndIf}
    Rename "$2\${NAME}" "$INSTDIR\${NAME}"
    IfErrors rollback
!macroend

!macro RestoreFile NAME
    ${IfNot} ${FileExists} "$2\${NAME}"
        Rename "$INSTDIR\${NAME}" "$2\${NAME}"
    ${EndIf}
    ${If} ${FileExists} "$2\old-${NAME}"
        Rename "$2\old-${NAME}" "$INSTDIR\${NAME}"
    ${EndIf}
!macroend

!macro ExtractFile FILE
    File "${STAGE}\${FILE}"
!macroend

!macro ClearOld FILE
    Delete "$2\old-${FILE}"
!macroend

!macro ClearStage FILE
    Delete "$2\${FILE}"
!macroend

!macro RemoveFile FILE
    Delete "$INSTDIR\${FILE}"
!macroend

Section "${NAME}"
    ClearErrors
    SetOutPath "$INSTDIR"
    IfErrors failed
    GetTempFileName $2 "$INSTDIR"
    IfErrors failed
    StrCmp $2 "" failed
    Delete "$2"
    IfErrors failed
    System::Call 'kernel32::CreateDirectoryW(w r2,p0)i.r0'
    StrCmp $0 0 failed
    SetOutPath "$2"
    IfErrors cleanup
    ${If} $Interactive == 1
        rssetup::Extract /NOUNLOAD "$2" "${SIZE_BYTES}"
        Pop $Result
        StrCmp $Result "ok" +2
        Goto cleanup
    ${EndIf}
    ClearErrors
    !insertmacro EachFile ExtractFile
    WriteUninstaller "$2\Uninstall.exe"
    SetOutPath "$INSTDIR"
    IfErrors cleanup
    ${If} $Interactive == 1
        rssetup::Commit /NOUNLOAD
        Pop $Result
        StrCmp $Result "ok" +2
        Goto cleanup
    ${EndIf}
    ClearErrors
    !insertmacro EachFile CommitFile
    !insertmacro CommitFile "Uninstall.exe"
    !insertmacro EachFile ClearOld
    !insertmacro ClearOld "Uninstall.exe"
    RMDir "$2"
    CreateShortCut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\${EXE}"
    WriteRegStr HKCU "${UNKEY}" "DisplayName" "${NAME}"
    WriteRegStr HKCU "${UNKEY}" "DisplayVersion" "${DISPLAY_VER}"
    WriteRegStr HKCU "${UNKEY}" "Publisher" "ExtraTools"
    WriteRegStr HKCU "${UNKEY}" "DisplayIcon" "$INSTDIR\${EXE}"
    WriteRegStr HKCU "${UNKEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${UNKEY}" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
    WriteRegStr HKCU "${UNKEY}" "QuietUninstallString" '$\"$INSTDIR\Uninstall.exe$\" /S'
    WriteRegDWORD HKCU "${UNKEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNKEY}" "NoRepair" 1
    WriteRegDWORD HKCU "${UNKEY}" "EstimatedSize" ${SIZE_KB}
    # Перенос записи «Установленные приложения» только после успешной записи всех файлов.
    ${If} $INSTDIR == "$LOCALAPPDATA\Programs\${PREVIOUS}"
        ReadRegStr $0 HKCU "${OLDKEY}" "InstallLocation"
        ${If} $0 == $INSTDIR
            ReadRegDWORD $1 HKCU "${OLDKEY}" "DesktopShortcut"
            ${If} $1 == 1
                WriteRegDWORD HKCU "${UNKEY}" "DesktopShortcut" 1
            ${EndIf}
            DeleteRegKey HKCU "${OLDKEY}"
        ${EndIf}
    ${EndIf}
    StrCpy $Result "ok"
    ${If} $Shortcut == 1
        Call desktopShortcut
    ${EndIf}
    # Запуск из окна завершения должен стать первым экземпляром приложения.
    System::Call 'kernel32::CloseHandle(p r9)'
    Call endWindow
    ${If} $Result == "open"
        ClearErrors
        Exec '"$INSTDIR\${EXE}"'
        ${If} ${Errors}
            MessageBox MB_OK|MB_ICONEXCLAMATION "Приложение установлено. Открой его из меню «Пуск»." /SD IDOK
        ${EndIf}
    ${EndIf}
    Goto done
    rollback:
    !insertmacro EachFile RestoreFile
    !insertmacro RestoreFile "Uninstall.exe"
    cleanup:
    SetOutPath "$INSTDIR"
    !insertmacro EachFile ClearStage
    !insertmacro ClearStage "Uninstall.exe"
    RMDir "$2"
    failed:
    ${If} $Result == "cancel"
        Call endWindow
        SetErrorLevel 1
        Abort
    ${EndIf}
    StrCpy $Result "error"
    Call endWindow
    SetErrorLevel 5
    Abort "Не удалось записать файлы. Проверь доступ к папке и свободное место."
    done:
SectionEnd

Section "Uninstall"
    SetOutPath "$TEMP"
    Delete "$INSTDIR\${EXE}"
    ${If} ${FileExists} "$INSTDIR\${EXE}"
        SetErrorLevel 5
        Abort "Не удалось удалить программу. Закрой её и повтори попытку."
    ${EndIf}
    !insertmacro EachFile RemoveFile
    Delete "$SMPROGRAMS\${NAME}.lnk"
    ReadRegDWORD $0 HKCU "${UNKEY}" "DesktopShortcut"
    ${If} $0 == 1
        Delete "$DESKTOP\${NAME}.lnk"
    ${EndIf}
    ReadRegStr $0 HKCU "${RUNKEY}" "yamusic-rs"
    ${If} $0 == '$\"$INSTDIR\${EXE}$\" --tray'
        DeleteRegValue HKCU "${RUNKEY}" "yamusic-rs"
    ${EndIf}
    DeleteRegKey HKCU "${UNKEY}"
    Delete "$INSTDIR\Uninstall.exe"
    # Только пустой каталог. Профиль, треки и пользовательские файлы не удаляются.
    RMDir "$INSTDIR"
SectionEnd
