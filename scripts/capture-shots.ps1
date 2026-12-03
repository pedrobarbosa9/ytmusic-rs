param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [Parameter(Mandatory = $true)][string]$OutDir,
    [Parameter(Mandatory = $true)][string]$DataDir,
    # v1.8.1: "foco" = roteiro curto (mini-player, Tocando agora, geometria da janela).
    [string]$Script = ""
)
# Captura so a janela do app (PrintWindow + PW_RENDERFULLCONTENT | PW_CLIENTONLY) a cada ready.txt.
# v1.8.1: a cada captura grava em geometria.txt a janela, o cliente e a moldura que o
# DWM compoe (DWMWA_EXTENDED_FRAME_BOUNDS), IsZoomed e o DPI. Capturas "moldura-*" (so
# com o mini-player, que fica sempre no topo) copiam da tela o retangulo da propria
# janela, com a barra de titulo nativa: o PrintWindow desenha a moldura por conta
# propria e nao mostra o que o DWM compos.
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class Cap {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr h);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int size);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
}
"@
# Per-monitor v2: tamanhos em pixels fisicos.
[void][Cap]::SetProcessDpiAwarenessContext([IntPtr](-4))

function Show-Rect($r) { "({0},{1}) {2}x{3}" -f $r.L, $r.T, ($r.R - $r.L), ($r.B - $r.T) }

New-Item -ItemType Directory -Force $OutDir | Out-Null
Remove-Item -Recurse -Force $DataDir -ErrorAction SilentlyContinue
$env:YTMUSIC_DATA_DIR = $DataDir
$appArgs = @("--shots", "`"$OutDir`"")
if ($Script) { $appArgs += $Script }
$p = Start-Process -FilePath $Exe -ArgumentList $appArgs -PassThru
$ready = Join-Path $OutDir "ready.txt"
$done = Join-Path $OutDir "done.txt"
$geo = Join-Path $OutDir "geometria.txt"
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
        $wr = New-Object Cap+RECT
        $fr = New-Object Cap+RECT
        [void][Cap]::GetClientRect($h, [ref]$r)
        [void][Cap]::GetWindowRect($h, [ref]$wr)
        [void][Cap]::DwmGetWindowAttribute($h, 9, [ref]$fr, 16)
        $w = $r.R - $r.L; $hh = $r.B - $r.T
        "{0,-40} janela {1} | moldura DWM {2} | cliente {3}x{4} | zoomed={5} dpi={6}" -f $name, (Show-Rect $wr), (Show-Rect $fr), $w, $hh, [Cap]::IsZoomed($h), [Cap]::GetDpiForWindow($h) | Add-Content -Path $geo -Encoding UTF8
        if ($name.StartsWith("moldura-")) {
            $ww = $wr.R - $wr.L; $wh = $wr.B - $wr.T
            $bmp = New-Object System.Drawing.Bitmap $ww, $wh
            $g = [System.Drawing.Graphics]::FromImage($bmp)
            $g.CopyFromScreen($wr.L, $wr.T, 0, 0, (New-Object System.Drawing.Size $ww, $wh))
            $g.Dispose()
            $bmp.Save((Join-Path $OutDir "$name.png"), [System.Drawing.Imaging.ImageFormat]::Png)
            $bmp.Dispose()
            "{0,-34} {1}x{2} (tela)" -f $name, $ww, $wh
        } elseif ($w -gt 0 -and $hh -gt 0) {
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
