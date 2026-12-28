@echo off
setlocal
chcp 65001 >nul
set "APP_DIR=%~dp0"
if "%APP_DIR:~-1%"=="\" set "APP_DIR=%APP_DIR:~0,-1%"
set "DC_UNINSTALL_DIR=%APP_DIR%"
set "KILL_ONLY=0"
if /I "%~1"=="--kill-only" set "KILL_ONLY=1"

echo.
echo ========================================================
echo   TidyDrive 一键释放占用 / 彻底卸载工具
echo ========================================================
echo 目标目录: %APP_DIR%
echo.
echo [1/3] 正在关闭残留后台服务与专属窗口进程...
powershell -NoProfile -Command "$d=$env:DC_UNINSTALL_DIR; Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { (($_.Name -in @('python.exe','pythonw.exe','TidyDrive.exe','TidyDriveGlass.exe','TidyDriveNative.exe')) -and (($_.CommandLine -like '*disk_cleaner*') -or ($_.ExecutablePath -and $_.ExecutablePath.StartsWith($d, [System.StringComparison]::OrdinalIgnoreCase)) -or ($_.Name -in @('TidyDriveGlass.exe','TidyDriveNative.exe')))) -or (($_.Name -in @('msedge.exe','chrome.exe')) -and (($_.CommandLine -like '*TidyDriveAppProfile*') -or ($_.CommandLine -like '*DiskCleanerAppProfile*') -or ($_.CommandLine -and $_.CommandLine.IndexOf($d, [System.StringComparison]::OrdinalIgnoreCase) -ge 0))) } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }"
ping -n 2 127.0.0.1 >nul
if exist "%TEMP%\TidyDriveAppProfile" rmdir /s /q "%TEMP%\TidyDriveAppProfile" >nul 2>nul
if exist "%TEMP%\DiskCleanerAppProfile" rmdir /s /q "%TEMP%\DiskCleanerAppProfile" >nul 2>nul
if exist "%TEMP%\TidyDriveWebView2" rmdir /s /q "%TEMP%\TidyDriveWebView2" >nul 2>nul
if exist "%APP_DIR%\data\browser_profile" rmdir /s /q "%APP_DIR%\data\browser_profile" >nul 2>nul
if exist "%TEMP%\disk_cleaner_boot.log" del /f /q "%TEMP%\disk_cleaner_boot.log" >nul 2>nul
if exist "%TEMP%\tidydrive_glass_panic.log" del /f /q "%TEMP%\tidydrive_glass_panic.log" >nul 2>nul

if "%KILL_ONLY%"=="1" (
    echo [完成] 已释放所有进程占用与浏览器缓存锁。
    exit /b 0
)

echo [2/3] 正在检查是否存在未清理的搬家软连接记录...
set "PY_CHK=python"
if exist "%APP_DIR%\runtime\python.exe" set "PY_CHK=%APP_DIR%\runtime\python.exe"
set "PYTHONPATH=%APP_DIR%\src"
"%PY_CHK%" -c "import os,sqlite3; db=os.path.join(os.environ['DC_UNINSTALL_DIR'],'data','ledger.db'); rows=sqlite3.connect(db).execute('SELECT source_path,target_path,status FROM migration_records WHERE status=?',('active_with_backup',)).fetchall() if os.path.isfile(db) else []; print('ACTIVE_MIGRATIONS:',len(rows)); [print('  -',r[0],'->',r[1]) for r in rows]" 2>nul
powershell -NoProfile -Command "$f=Join-Path $env:LOCALAPPDATA 'TidyDrive\native_mig_history.tsv'; if(Test-Path $f){ $hits=@(Get-Content $f -Encoding UTF8 | Where-Object { $_ -like '*active_with_backup*' }); Write-Host ('NATIVE_ACTIVE_MIGRATIONS: ' + $hits.Count); foreach($h in $hits){ $p=$h -split \"`t\"; if($p.Count -ge 4){ Write-Host ('  - ' + $p[2] + ' -> ' + $p[3]) } } } else { Write-Host 'NATIVE_ACTIVE_MIGRATIONS: 0' }"

echo.
echo 请选择接下来的操作（本工具未写任何系统卸载注册表，也绝不会删除你已搬走的数据）：
echo   [1] 仅释放文件占用并退出（保留软件，解决无法重打开/无法手动删问题）
echo   [2] 彻底卸载并删除整个软件文件夹（请确认不在使用后再选）
echo   [0] 取消
set "CHOICE="
set /p "CHOICE=请输入数字 [1 / 2 / 0]: "

if "%CHOICE%"=="1" (
    echo.
    echo [完成] 后台残留与文件夹锁定已全部解除！
    pause
    exit /b 0
)
if NOT "%CHOICE%"=="2" (
    echo 已取消，未删除任何文件。
    exit /b 0
)

echo.
set "CONFIRM_TXT="
set /p "CONFIRM_TXT=确认要永久删除整个软件目录 [%APP_DIR%] 吗？输入 YES 继续: "
if /I NOT "%CONFIRM_TXT%"=="YES" (
    echo 未输入 YES，已安全取消删除。
    pause
    exit /b 0
)

echo [3/3] 正在释放自身脚本句柄并删除软件目录...
set "DEL_LOCAL="
if exist "%LOCALAPPDATA%\TidyDrive" (
    set /p "DEL_LOCAL=是否同时清理本地配置与索引缓存 [%LOCALAPPDATA%\TidyDrive]? (不影响已搬走的数据) [y/N]: "
)
if /I "%DEL_LOCAL%"=="y" rmdir /s /q "%LOCALAPPDATA%\TidyDrive" >nul 2>nul
cd /d "%TEMP%"
start "" /min cmd /c "ping -n 3 127.0.0.1 >nul & rmdir /s /q ""%APP_DIR%"""
echo 已触发卸载清理，窗口即将关闭；约 2 秒后文件夹将被彻底移除。
exit /b 0
