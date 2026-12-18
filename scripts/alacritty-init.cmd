@echo off
chcp 65001 >nul
doskey ll=dir /B /O:GN $*
doskey ls=dir /B $*
doskey ps=powershell.exe -NoLogo $*
doskey theme=powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%USERPROFILE%\.config\sync-theme.ps1"
doskey restore-win=powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%USERPROFILE%\.config\restore-taskbar.ps1"
doskey term-admin=powershell.exe -NoProfile -Command "Start-Process 'C:\Program Files\Alacritty\alacritty.exe' -Verb RunAs"
prompt $E[38;2;127;132;156m╭─ $E[38;2;219;185;249m%USERNAME% $E[38;2;208;193;218m$P $E[38;2;127;132;156m[$T$H$H$H$H$H$H]$_$E[38;2;127;132;156m╰─$E[38;2;219;185;249m❯$E[0m 
fastfetch 2>nul
