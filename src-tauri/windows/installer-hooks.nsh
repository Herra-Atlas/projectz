; Installer hooks for the ProjectZ terminal command.
;
; The installer puts both projectz-gui.exe (Start Menu / desktop GUI) and
; projectz-cli.exe (console TUI, launched by the generated projectz.cmd) in
; $INSTDIR. Adding that folder to the current user's PATH is what makes typing
; `projectz` in a new terminal open the TUI without manual PATH edits. The
; helper is written to the NSIS plugin folder at install time so the PowerShell
; quoting lives in ordinary script lines rather than in nested NSIS command-line
; strings.

!macro _PZ_WRITE_PATH_SCRIPT
  InitPluginsDir
  FileOpen $0 "$PLUGINSDIR\projectz-path.ps1" w
  FileWrite $0 "$$ErrorActionPreference = 'Stop'$\r$\n"
  FileWrite $0 "$$dir = [System.IO.Path]::GetFullPath($$args[0]).TrimEnd('\\')$\r$\n"
  FileWrite $0 "$$mode = $$args[1]$\r$\n"
  FileWrite $0 "$$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $$true)$\r$\n"
  FileWrite $0 "if ($$null -eq $$key) { if ($$mode -eq 'remove') { exit 0 }; $$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment') }$\r$\n"
  FileWrite $0 "$$raw = $$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)$\r$\n"
  FileWrite $0 "$$kind = [Microsoft.Win32.RegistryValueKind]::ExpandString$\r$\n"
  FileWrite $0 "try { $$kind = $$key.GetValueKind('Path') } catch {} $\r$\n"
  FileWrite $0 "$$parts = @($$raw -split ';' | Where-Object { $$_ -and ($$_.TrimEnd('\\') -ine $$dir) })$\r$\n"
  FileWrite $0 "if ($$mode -eq 'add') { $$parts = @($$dir) + $$parts }$\r$\n"
  FileWrite $0 "$$value = ($$parts -join ';')$\r$\n"
  FileWrite $0 "$$key.SetValue('Path', $$value, $$kind)$\r$\n"
  FileWrite $0 "$$key.Close()$\r$\n"
  FileWrite $0 "$$sig = '[DllImport($\"user32.dll$\", CharSet = System.Runtime.InteropServices.CharSet.Unicode)] public static extern System.IntPtr SendMessageTimeout(System.IntPtr hWnd, uint Msg, System.UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out System.UIntPtr lpdwResult);'$\r$\n"
  FileWrite $0 "Add-Type -MemberDefinition $$sig -Name NativeMethods -Namespace ProjectZNative | Out-Null$\r$\n"
  FileWrite $0 "$$result = [System.UIntPtr]::Zero$\r$\n"
  FileWrite $0 "[ProjectZNative.NativeMethods]::SendMessageTimeout([System.IntPtr]::new(0xffff), 0x001A, [System.UIntPtr]::Zero, 'Environment', 2, 5000, [ref]$$result) | Out-Null$\r$\n"
  FileClose $0
!macroend

!macro NSIS_HOOK_POSTINSTALL
  Push $0
  IfFileExists "$INSTDIR\projectz-cli.exe" 0 pz_path_add_done
  ; `projectz` in a terminal should open the TUI. The install directory holds
  ; projectz-gui.exe (window) and projectz-cli.exe (console); this tiny batch
  ; launcher gives the console binary the plain `projectz` name without
  ; colliding with the old 0.8.1 GUI `projectz.exe` that Tauri's upgrade step
  ; removes.
  FileOpen $0 "$INSTDIR\projectz.cmd" w
  FileWrite $0 "@echo off$\r$\n"
  FileWrite $0 "$\"%~dp0projectz-cli.exe$\" %*$\r$\n"
  FileClose $0
  !insertmacro _PZ_WRITE_PATH_SCRIPT
  nsExec::ExecToLog 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File "$PLUGINSDIR\projectz-path.ps1" "$INSTDIR" add'
  Pop $0
  pz_path_add_done:
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Push $0
  IfFileExists "$INSTDIR\projectz-cli.exe" 0 pz_path_remove_done
  !insertmacro _PZ_WRITE_PATH_SCRIPT
  nsExec::ExecToLog 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File "$PLUGINSDIR\projectz-path.ps1" "$INSTDIR" remove'
  Pop $0
  pz_path_remove_done:
  Pop $0
!macroend
