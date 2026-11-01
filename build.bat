@echo off
rem Fabrique dist\BilanSantePC\BilanSantePC.exe avec Cargo, puis son installateur avec Inno Setup :
rem dist\BilanSantePC-Installation-vX.Y.Z.exe (version lue dans Cargo.toml).
setlocal
cd /d "%~dp0"

cargo build --release
if errorlevel 1 (
    echo La compilation a echoue.
    exit /b 1
)
if exist dist\BilanSantePC rmdir /s /q dist\BilanSantePC
mkdir dist\BilanSantePC
copy /y target\release\BilanSantePC.exe dist\BilanSantePC\BilanSantePC.exe >nul
if errorlevel 1 (
    echo La copie du .exe a echoue : l'application est peut-etre ouverte.
    exit /b 1
)
echo Termine : dist\BilanSantePC\BilanSantePC.exe

rem Inno Setup 6 (winget install JRSoftware.InnoSetup), installe pour l'utilisateur ou pour tous.
set ISCC=
if exist "%LOCALAPPDATA%\Programs\Inno Setup 6\ISCC.exe" set ISCC=%LOCALAPPDATA%\Programs\Inno Setup 6\ISCC.exe
if exist "%ProgramFiles(x86)%\Inno Setup 6\ISCC.exe" set ISCC=%ProgramFiles(x86)%\Inno Setup 6\ISCC.exe
if not defined ISCC (
    echo Inno Setup introuvable : pas d'installateur. Installe-le avec : winget install JRSoftware.InnoSetup
    exit /b 1
)
for /f %%v in ('powershell -NoProfile -Command "(Select-String -Path Cargo.toml -Pattern '^version = .(.+).$' | Select-Object -First 1).Matches.Groups[1].Value"') do set VERSION=%%v
"%ISCC%" /Q /DVersion=%VERSION% installateur.iss
if errorlevel 1 (
    echo La fabrication de l'installateur a echoue.
    exit /b 1
)
echo Termine : dist\BilanSantePC-Installation-v%VERSION%.exe
