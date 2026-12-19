@echo off
chcp 65001 >nul
if exist "%USERPROFILE%\.config\doskey.mac" doskey /MACROFILE="%USERPROFILE%\.config\doskey.mac" >nul 2>&1
prompt $E[38;2;127;132;156m╭─ $E[38;2;219;185;249m%USERNAME% $E[38;2;208;193;218m$P $E[38;2;127;132;156m[$T$H$H$H$H$H$H]$_$E[38;2;127;132;156m╰─$E[38;2;219;185;249m❯$E[0m 
if not "%CAELESTIA_FASTFETCH%"=="0" fastfetch 2>nul
