param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [Parameter(Mandatory = $true)][string]$OutDir,
    [Parameter(Mandatory = $true)][string]$DataDir
)
# Captura so a janela do app (PrintWindow + PW_RENDERFULLCONTENT | PW_CLIENTONLY) a cada ready.txt.
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class Cap {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
}
"@
# Per-monitor v2: tamanhos em pixels fisicos.
[void][Cap]::SetProcessDpiAwarenessContext([IntPtr](-4))

New-Item -ItemType Directory -Force $OutDir | Out-Null
Remove-Item -Recurse -Force $DataDir -ErrorAction SilentlyContinue
$env:YTMUSIC_DATA_DIR = $DataDir
$p = Start-Process -FilePath $Exe -ArgumentList "--shots", "`"$OutDir`"" -PassThru
$ready = Join-Path $OutDir "ready.txt"
$done = Join-Path $OutDir "done.txt"
$t0 = Get-Date
while ($true) {
    if ((Test-Path $done) -or $p.HasExited) { break }
    if (((Get-Date) - $t0).TotalMinutes -gt 30) { "tempo esgotado"; $p.Kill(); break }
    if (Test-Path $ready) {
        Start-Sleep -Milliseconds 150
        $name = (Get-Content $ready -Raw).Trim()
        $p.Refresh()
        $h = $p.MainWindowHandle
        $r = New-Object Cap+RECT
        [void][Cap]::GetClientRect($h, [ref]$r)
        $w = $r.R - $r.L; $hh = $r.B - $r.T
        if ($w -gt 0 -and $hh -gt 0) {
            $bmp = New-Object System.Drawing.Bitmap $w, $hh
            $g = [System.Drawing.Graphics]::FromImage($bmp)
            $hdc = $g.GetHdc()
            $ok = [Cap]::PrintWindow($h, $hdc, 3)
            $g.ReleaseHdc($hdc); $g.Dispose()
            $bmp.Save((Join-Path $OutDir "$name.png"), [System.Drawing.Imaging.ImageFormat]::Png)
            $bmp.Dispose()
            "{0,-34} {1}x{2} ok={3}" -f $name, $w, $hh, $ok
        } else {
            "$name sem janela"
        }
        Remove-Item $ready -Force
    }
    Start-Sleep -Milliseconds 100
}
if (-not $p.HasExited) { $p.WaitForExit(15000) | Out-Null }
"saida: $($p.ExitCode) em $([int]((Get-Date) - $t0).TotalSeconds) s"
