@echo off
setlocal
set "PYTHONUTF8=1"
set "PYTHONPATH=%~dp0src"
set "EMBED_PYW=%~dp0runtime\pythonw.exe"
set "EMBED_PY=%~dp0runtime\python.exe"
set "DC_ARGS=%*"
if "%~1"=="" set "DC_ARGS=--app"

if exist "%EMBED_PYW%" (
    if "%~1"=="" (
        if exist "%~dp0launch.pyw" (
            start "" "%EMBED_PYW%" "%~dp0launch.pyw"
        ) else (
            start "" "%EMBED_PYW%" -m disk_cleaner --app
        )
        exit /b 0
    ) else (
        "%EMBED_PY%" -m disk_cleaner %DC_ARGS%
        exit /b %errorlevel%
    )
)
if exist "%EMBED_PY%" (
    "%EMBED_PY%" -m disk_cleaner %DC_ARGS%
    exit /b %errorlevel%
)

if "%~1"=="" (
    where pythonw >nul 2>nul
    if %errorlevel%==0 (
        if exist "%~dp0launch.pyw" (
            start "" pythonw "%~dp0launch.pyw"
        ) else (
            start "" pythonw -m disk_cleaner --app
        )
        exit /b 0
    )
)

where python >nul 2>nul
if %errorlevel%==0 (
    python -m disk_cleaner %DC_ARGS%
    exit /b %errorlevel%
)

chcp 65001 >nul
echo.
echo [TidyDrive] 未检测到内置 runtime\pythonw.exe，且本机未安装 Python 3.12+。
echo 请先安装 Python 3.12+（例如运行: winget install Python.Python.3.12）后重试。
echo.
pause
exit /b 1
