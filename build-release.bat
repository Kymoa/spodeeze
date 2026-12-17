@echo off
REM Compile Spodeeze en version finale et copie l'executable dans le dossier dist\
cargo build --release
if errorlevel 1 (
    echo.
    echo La compilation a echoue. Verifiez l'espace disque et les messages ci-dessus.
    exit /b 1
)
if not exist dist mkdir dist
copy /Y target\release\spodeeze.exe dist\Spodeeze.exe >nul
echo.
echo Termine : dist\Spodeeze.exe
