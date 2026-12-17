# Fabrique un paquet de mod .spmod (une archive ZIP) à partir d'un dossier contenant mod.rhai
# et, si besoin, les programmes du mod (ex. yt-dlp.exe).
#   .\tools\pack_mod.ps1 -Dossier assets\mods\yt-dlp -Sortie dist\yt-dlp.spmod
param(
    [Parameter(Mandatory = $true)][string]$Dossier,
    [Parameter(Mandatory = $true)][string]$Sortie
)
if (-not (Test-Path (Join-Path $Dossier 'mod.rhai'))) { throw "mod.rhai introuvable dans $Dossier" }
$zip = [IO.Path]::ChangeExtension($Sortie, '.zip')
New-Item -ItemType Directory -Force (Split-Path -Parent $Sortie) | Out-Null
if (Test-Path $zip) { Remove-Item $zip }
if (Test-Path $Sortie) { Remove-Item $Sortie }
Compress-Archive -Path (Join-Path $Dossier '*') -DestinationPath $zip
Rename-Item $zip (Split-Path -Leaf $Sortie)
Write-Host "Paquet créé : $Sortie"
