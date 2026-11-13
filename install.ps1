# Instalación local de Farol (sin instalador compilado).
# Uso:  powershell -ExecutionPolicy Bypass -File install.ps1 [-Autostart]

param(
    [switch]$Autostart
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$dest = Join-Path $env:LOCALAPPDATA "Farol"
$release = Join-Path $root "target\release"

$exes = @("farol.exe", "farol-ui.exe")
foreach ($exe in $exes) {
    $path = Join-Path $release $exe
    if (-not (Test-Path $path)) {
        throw "Falta $path. Compilá primero con: cargo build --release"
    }
}

New-Item -ItemType Directory -Force -Path $dest | Out-Null

# Si Farol está corriendo, lo cerramos para poder reemplazar los binarios.
Get-Process farol-ui, farol -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 400

foreach ($exe in $exes) {
    Copy-Item (Join-Path $release $exe) (Join-Path $dest $exe) -Force
}
Copy-Item (Join-Path $root "assets\farol.ico") (Join-Path $dest "farol.ico") -Force
Write-Host "Binarios copiados a $dest"

# Acceso directo en el menú Inicio
$startMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
$shortcut = Join-Path $startMenu "Farol.lnk"
$shell = New-Object -ComObject WScript.Shell
$lnk = $shell.CreateShortcut($shortcut)
$lnk.TargetPath = Join-Path $dest "farol-ui.exe"
$lnk.WorkingDirectory = $dest
$lnk.IconLocation = (Join-Path $dest "farol.ico")
$lnk.Description = "Brillo de pantallas y dispositivos Bluetooth"
$lnk.Save()
Write-Host "Acceso creado en $shortcut"

# Arranque automático (opcional o por parámetro)
$startup = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Startup"
$autoLink = Join-Path $startup "Farol (bandeja).lnk"
if ($Autostart) {
    $auto = $shell.CreateShortcut($autoLink)
    $auto.TargetPath = Join-Path $dest "farol-ui.exe"
    $auto.WorkingDirectory = $dest
    $auto.IconLocation = (Join-Path $dest "farol.ico")
    $auto.Save()
    Write-Host "Arranque automático activado"
}

Write-Host "Listo. Abrí Farol desde el menú Inicio o con: $dest\farol-ui.exe"
