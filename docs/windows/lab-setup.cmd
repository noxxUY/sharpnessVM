@echo off
rem Prepares this Windows as a VM of the malware analysis lab (docs/lab.md). Run it as administrator, once.
rem It turns protections off: never run it in a Windows that is used for anything else.
net session >nul 2>&1 || (echo Right click this file and choose "Run as administrator". & pause & exit /b 1)

copy /y "%~dp0HELPER.EXE" "%SystemRoot%\sharpnessvm-helper.exe" >nul || (echo The helper could not be copied. & pause & exit /b 1)
schtasks /create /f /tn SharpnessVM /sc onlogon /rl highest /tr "%SystemRoot%\sharpnessvm-helper.exe COM1" || (echo The task could not be created. & pause & exit /b 1)

rem The helper starts when somebody logs on, so this user does it alone. It needs an account without a password.
set LOGON=HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon
reg add "%LOGON%" /v AutoAdminLogon /t REG_SZ /d 1 /f >nul
reg add "%LOGON%" /v DefaultUserName /t REG_SZ /d "%USERNAME%" /f >nul
reg add "%LOGON%" /v DefaultPassword /t REG_SZ /d "" /f >nul
reg delete "%LOGON%" /v AutoLogonCount /f >nul 2>&1
powercfg /change standby-timeout-ac 0

rem Defender would take the sample away. This only works once Tamper Protection is off, which has to be done by hand.
set DEFENDER=HKLM\SOFTWARE\Policies\Microsoft\Windows Defender
reg add "%DEFENDER%\Real-Time Protection" /v DisableRealtimeMonitoring /t REG_DWORD /d 1 /f >nul
reg add "%DEFENDER%\Spynet" /v SubmitSamplesConsent /t REG_DWORD /d 2 /f >nul

echo.
echo Done. Check in Windows Security that Tamper Protection and real-time protection are off, then shut down.
pause
