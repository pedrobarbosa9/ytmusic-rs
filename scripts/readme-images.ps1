# Gera as imagens do README a partir de capturas reais do app (roteiros --shots v20 e
# v21; a Tocando agora vem do v21, com uma letra em dominio publico)
# e as copia para docs\img. Rode com a tela LIGADA e desbloqueada: com o monitor em
# repouso o DWM nao compoe a janela OpenGL e o PrintWindow devolve uma imagem preta
# (o script recusa capturas assim, em vez de copiar lixo para o repositorio).
#
#   powershell -ExecutionPolicy Bypass -File scripts\readme-images.ps1
#   (opcional: -Exe <caminho do ytmusic-rs.exe>; padrao target\release\ytmusic-rs.exe)
param(
    [string]$Exe = ""
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Exe) { $Exe = Join-Path $root 'target\release\ytmusic-rs.exe' }
if (-not (Test-Path $Exe)) { throw "Executavel nao encontrado: $Exe (rode cargo build --release)" }
$out = Join-Path $env:TEMP "ytm-readme-shots"
$data = Join-Path $env:TEMP "ytm-readme-shots-data"
Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue
& powershell -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'capture-shots.ps1') -Exe $Exe -OutDir $out -DataDir $data -Script v20
$out21 = "$out-v21"
Remove-Item -Recurse -Force $out21 -ErrorAction SilentlyContinue
& powershell -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'capture-shots.ps1') -Exe $Exe -OutDir $out21 -DataDir $data -Script v21
Copy-Item (Join-Path $out21 '*.png') $out -Force
Add-Type -AssemblyName System.Drawing

# Captura "vazia": quase todos os pixels de uma amostra iguais ao primeiro.
function Test-Blank($path) {
    $bmp = [System.Drawing.Bitmap]::FromFile($path)
    try {
        $first = $bmp.GetPixel(0, 0).ToArgb()
        $same = 0; $total = 0
        for ($y = 0; $y -lt $bmp.Height; $y += 7) {
            for ($x = 0; $x -lt $bmp.Width; $x += 7) {
                $total++
                if ($bmp.GetPixel($x, $y).ToArgb() -eq $first) { $same++ }
            }
        }
        return ($same / [Math]::Max(1, $total)) -gt 0.9
    } finally { $bmp.Dispose() }
}

# 2.0.0: todas em 1280x720 (em 900x560 a Tocando agora corta o topo da letra e as
# Configuracoes mostram menos da secao).
$map = [ordered]@{
    'inicio.png'              = '1280x720-padrao-inicio.png'
    'tocando-agora.png'       = '1280x720-padrao-readme-tocando-agora.png'
    'song-request.png'        = '1280x720-padrao-song-request.png'
    'configuracoes-audio.png' = '1280x720-padrao-config-canais-velocidade.png'
    'inspetor.png'            = '1280x720-padrao-inspetor.png'
    'musica-atual.png'        = '1280x720-padrao-config-musica-atual.png'
    'mini-player.png'         = '1280x720-padrao-mini.png'
}
$dest = Join-Path $root 'docs\img'
New-Item -ItemType Directory -Force $dest | Out-Null
foreach ($k in $map.Keys) {
    $src = Join-Path $out $map[$k]
    if (-not (Test-Path $src)) { throw "Captura ausente: $($map[$k])" }
    if (Test-Blank $src) { throw "Captura vazia/preta: $($map[$k]). A tela estava ligada e desbloqueada?" }
}
foreach ($k in $map.Keys) {
    Copy-Item (Join-Path $out $map[$k]) (Join-Path $dest $k) -Force
    "{0,-26} <- {1}" -f $k, $map[$k]
}
"Imagens em $dest. Confira cada uma antes de versionar; as demais capturas (temas Claro e Alto Contraste) ficam em $out."
