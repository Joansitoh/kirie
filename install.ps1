<#
.SYNOPSIS
    Installs, updates or uninstalls Kirie for the current user.

.DESCRIPTION
    Quick install (PowerShell):

        irm https://raw.githubusercontent.com/Joansitoh/kirie/main/install.ps1 | iex

    Running it again detects the installed version and offers to update.
    Options can be passed with a script block:

        & ([scriptblock]::Create((irm https://raw.githubusercontent.com/Joansitoh/kirie/main/install.ps1))) -Uninstall

    or with environment variables (handy with `irm | iex`):
        KIRIE_VERSION       install a specific version (e.g. 0.1.0)
        KIRIE_INSTALL_DIR   install location (default: %LOCALAPPDATA%\Programs\Kirie)
        KIRIE_YES=1         do not ask for confirmation
        GITHUB_TOKEN        token used for private repositories (falls back to `gh auth token`)

    No administrator rights are needed. Nothing is written outside the user profile.
#>
param(
    [string]$Version = $env:KIRIE_VERSION,
    [string]$InstallDir = $env:KIRIE_INSTALL_DIR,
    [switch]$Uninstall,
    [switch]$Purge,
    [switch]$Force,
    [switch]$Yes,
    [switch]$Autostart,
    [switch]$NoShortcut,
    [switch]$NoLaunch
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Repo = 'Joansitoh/kirie'
$AppName = 'Kirie'
if (-not $InstallDir) { $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\Kirie' }
if ($env:KIRIE_YES -eq '1') { $Yes = $true }
$Exe = Join-Path $InstallDir 'kirie.exe'
$VersionFile = Join-Path $InstallDir 'version.txt'
$StartMenuLink = Join-Path ([Environment]::GetFolderPath('Programs')) 'Kirie.lnk'
$UninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Kirie'
$RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
# Created by Kirie itself while "Start with Windows" is on (crates/kirie-app/src/autostart.rs).
$LogonTask = "Kirie ($env:USERNAME)"

# --- Messages (Spanish when the UI language is Spanish, English otherwise) ------------------

$es = (Get-UICulture).TwoLetterISOLanguageName -eq 'es'
function T([string]$EsText, [string]$EnText) { if ($es) { $EsText } else { $EnText } }

function Write-Banner {
    Write-Host ''
    Write-Host '   _  ___      _      ' -ForegroundColor Magenta
    Write-Host '  | |/ (_)_ __(_) ___ ' -ForegroundColor Magenta
    Write-Host "  | ' /| | '__| |/ _ \" -ForegroundColor Magenta
    Write-Host '  | . \| | |  | |  __/' -ForegroundColor Magenta
    Write-Host '  |_|\_\_|_|  |_|\___|' -ForegroundColor Magenta
    Write-Host ('  ' + (T 'Herramienta de recortes nativa para Windows' 'Native snipping tool for Windows')) -ForegroundColor DarkGray
    Write-Host ''
}

function Write-Step([string]$Text) { Write-Host "  > $Text" -ForegroundColor Cyan }
function Write-Ok([string]$Text) { Write-Host "  + $Text" -ForegroundColor Green }
function Write-Note([string]$Text) { Write-Host "  ! $Text" -ForegroundColor Yellow }
function Stop-WithError([string]$Text) {
    Write-Host "  x $Text" -ForegroundColor Red
    Write-Host ''
    throw $Text
}

function Confirm-Action([string]$Question) {
    if ($Yes) { return $true }
    try {
        $answer = Read-Host "  ? $Question $(T '[S/n]' '[Y/n]')"
    } catch {
        return $true
    }
    return ($answer -eq '' -or $answer -match '^(s|si|sí|y|yes)$')
}

# --- Helpers ----------------------------------------------------------------------------------

function Get-InstalledVersion {
    if (-not (Test-Path $Exe)) { return $null }
    if (Test-Path $VersionFile) {
        $v = (Get-Content $VersionFile -Raw).Trim()
        if ($v) { return $v.TrimStart('v') }
    }
    $pv = (Get-Item $Exe).VersionInfo.ProductVersion
    if ($pv) { return $pv.Trim() }
    return '0.0.0'
}

function ConvertTo-Version([string]$Text) {
    $clean = ($Text -replace '^v', '') -replace '[-+].*$', ''
    $parsed = $null
    if ([version]::TryParse($clean, [ref]$parsed)) { return $parsed }
    return [version]'0.0.0'
}

function Get-GitHubHeaders {
    $headers = @{ 'User-Agent' = 'kirie-installer'; 'Accept' = 'application/vnd.github+json' }
    $token = $env:GITHUB_TOKEN
    if (-not $token -and (Get-Command gh -ErrorAction SilentlyContinue)) {
        try { $token = (& gh auth token 2>$null | Select-Object -First 1) } catch { $token = $null }
    }
    if ($token) { $headers['Authorization'] = "Bearer $($token.Trim())" }
    return $headers
}

function Get-Release($Headers) {
    $url = if ($Version) {
        "https://api.github.com/repos/$Repo/releases/tags/v$($Version.TrimStart('v'))"
    } else {
        "https://api.github.com/repos/$Repo/releases/latest"
    }
    try {
        return Invoke-RestMethod -Uri $url -Headers $Headers -UseBasicParsing
    } catch {
        if ($Headers.ContainsKey('Authorization')) {
            Stop-WithError (T "No se encontro ninguna version publicada de $AppName$(if ($Version) { " $Version" })." `
                             "No published $AppName release$(if ($Version) { " $Version" }) was found.")
        }
        Stop-WithError (T "No se encontro ninguna version publicada de $AppName. Si el repositorio es privado, inicia sesion con 'gh auth login' o define GITHUB_TOKEN." `
                         "No published $AppName release was found. If the repository is private, run 'gh auth login' or set GITHUB_TOKEN.")
    }
}

function Save-Asset($Asset, $Headers, [string]$Destination) {
    if ($Headers.ContainsKey('Authorization')) {
        $h = $Headers.Clone()
        $h['Accept'] = 'application/octet-stream'
        Invoke-WebRequest -Uri $Asset.url -Headers $h -OutFile $Destination -UseBasicParsing
    } else {
        Invoke-WebRequest -Uri $Asset.browser_download_url -OutFile $Destination -UseBasicParsing
    }
}

function Stop-Kirie([switch]$RemoveTask) {
    # With "Run as administrator" on, Kirie hides its path from a normal console, which cannot
    # close it or remove its task either: Windows asks for permission then.
    $running = Get-Process -Name 'kirie' -ErrorAction SilentlyContinue |
        Where-Object { -not $_.Path -or ($_.Path -ieq $Exe) }
    if ($running) {
        Write-Step (T 'Cerrando Kirie...' 'Closing Kirie...')
        try {
            $running | Stop-Process -Force
        } catch {
            $command = "Stop-Process -Id $(@($running.Id) -join ',') -Force"
            if ($RemoveTask) { $command += "; Unregister-ScheduledTask -TaskPath '\' -TaskName '$LogonTask' -Confirm:`$false" }
            Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList "-NoProfile -Command `"$command`""
        }
        Start-Sleep -Milliseconds 400
    }
}

function New-Shortcut {
    $shell = New-Object -ComObject WScript.Shell
    $lnk = $shell.CreateShortcut($StartMenuLink)
    $lnk.TargetPath = $Exe
    $lnk.WorkingDirectory = $InstallDir
    $lnk.IconLocation = "$Exe,0"
    $lnk.Description = T 'Herramienta de recortes' 'Snipping tool'
    $lnk.Save()
}

$UninstallScript = @'
# Kirie uninstaller (generated by install.ps1)
param([switch]$Purge)
$ErrorActionPreference = 'SilentlyContinue'
$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$exe = Join-Path $dir 'kirie.exe'
$task = "Kirie ($env:USERNAME)"
$running = Get-Process -Name 'kirie' | Where-Object { -not $_.Path -or $_.Path -ieq $exe }
if ($running) {
    try {
        $running | Stop-Process -Force -ErrorAction Stop
    } catch {
        # It runs as administrator: closing it and removing its task takes the same rights.
        $command = "Stop-Process -Id $(@($running.Id) -join ',') -Force; Unregister-ScheduledTask -TaskPath '\' -TaskName '$task' -Confirm:`$false"
        Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait -ArgumentList "-NoProfile -Command `"$command`""
    }
}
Start-Sleep -Milliseconds 400
Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'Kirie'
Unregister-ScheduledTask -TaskPath '\' -TaskName $task -Confirm:$false
Remove-Item -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Kirie' -Recurse -Force
Remove-Item -Path (Join-Path ([Environment]::GetFolderPath('Programs')) 'Kirie.lnk') -Force
if ($Purge) { Remove-Item -Path (Join-Path $env:APPDATA 'Kirie') -Recurse -Force }
Set-Location $env:TEMP
Remove-Item -Path $dir -Recurse -Force
Write-Host 'Kirie has been uninstalled.'
'@

function Register-Uninstaller([string]$Ver) {
    $script = Join-Path $InstallDir 'uninstall.ps1'
    Set-Content -Path $script -Value $UninstallScript -Encoding UTF8
    if (-not (Test-Path $UninstallKey)) { New-Item -Path $UninstallKey -Force | Out-Null }
    $sizeKb = [int]((Get-Item $Exe).Length / 1KB)
    $values = @{
        DisplayName     = $AppName
        DisplayVersion  = $Ver
        Publisher       = 'Joansitoh'
        DisplayIcon     = "$Exe,0"
        InstallLocation = $InstallDir
        URLInfoAbout    = "https://github.com/$Repo"
        UninstallString = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$script`""
    }
    foreach ($k in $values.Keys) { Set-ItemProperty -Path $UninstallKey -Name $k -Value $values[$k] }
    Set-ItemProperty -Path $UninstallKey -Name 'EstimatedSize' -Value $sizeKb -Type DWord
    Set-ItemProperty -Path $UninstallKey -Name 'NoModify' -Value 1 -Type DWord
    Set-ItemProperty -Path $UninstallKey -Name 'NoRepair' -Value 1 -Type DWord
}

function Uninstall-Kirie {
    if (-not (Test-Path $Exe)) {
        Write-Note (T "Kirie no esta instalado en $InstallDir." "Kirie is not installed in $InstallDir.")
        return
    }
    if (-not (Confirm-Action (T 'Desinstalar Kirie?' 'Uninstall Kirie?'))) { return }
    Stop-Kirie -RemoveTask
    Write-Step (T 'Eliminando archivos y accesos directos...' 'Removing files and shortcuts...')
    Remove-ItemProperty -Path $RunKey -Name 'Kirie' -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskPath '\' -TaskName $LogonTask -Confirm:$false -ErrorAction SilentlyContinue
    Remove-Item -Path $UninstallKey -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $StartMenuLink -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $InstallDir -Recurse -Force -ErrorAction SilentlyContinue
    if ($Purge) {
        Remove-Item -Path (Join-Path $env:APPDATA 'Kirie') -Recurse -Force -ErrorAction SilentlyContinue
    }
    Write-Ok (T 'Kirie se ha desinstalado.' 'Kirie has been uninstalled.')
}

# --- Main -------------------------------------------------------------------------------------

Write-Banner

if ([Environment]::OSVersion.Platform -ne 'Win32NT') {
    Stop-WithError (T 'Kirie solo funciona en Windows.' 'Kirie only runs on Windows.')
}
if (-not [Environment]::Is64BitOperatingSystem) {
    Stop-WithError (T 'Kirie necesita Windows de 64 bits.' 'Kirie requires 64-bit Windows.')
}
if ([Environment]::OSVersion.Version.Build -lt 17763) {
    Stop-WithError (T 'Kirie necesita Windows 10 1809 o posterior.' 'Kirie requires Windows 10 1809 or later.')
}
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch { }

if ($Uninstall) {
    Uninstall-Kirie
    return
}

$installed = Get-InstalledVersion
$headers = Get-GitHubHeaders
Write-Step (T 'Buscando la ultima version...' 'Looking for the latest release...')
$release = Get-Release $headers
$latest = $release.tag_name.TrimStart('v')

if ($installed) {
    $cmp = (ConvertTo-Version $installed).CompareTo((ConvertTo-Version $latest))
    if ($cmp -eq 0 -and -not $Force) {
        Write-Ok (T "Kirie $installed ya esta instalado y actualizado." "Kirie $installed is already installed and up to date.")
        Write-Host ''
        return
    }
    if ($cmp -gt 0 -and -not $Force) {
        Write-Note (T "La version instalada ($installed) es mas reciente que $latest. Usa -Force para reinstalar." `
                      "The installed version ($installed) is newer than $latest. Use -Force to reinstall.")
        return
    }
    if ($cmp -lt 0) {
        Write-Note (T "Actualizacion disponible: $installed -> $latest" "Update available: $installed -> $latest")
        if (-not (Confirm-Action (T 'Actualizar ahora?' 'Update now?'))) { return }
    }
} else {
    Write-Step (T "Instalando Kirie $latest en $InstallDir" "Installing Kirie $latest to $InstallDir")
}

$exeAsset = $release.assets | Where-Object { $_.name -eq 'kirie.exe' } | Select-Object -First 1
if (-not $exeAsset) { Stop-WithError (T 'La version no contiene kirie.exe.' 'The release does not contain kirie.exe.') }
$sumAsset = $release.assets | Where-Object { $_.name -eq 'SHA256SUMS.txt' } | Select-Object -First 1

$tmpDir = Join-Path ([IO.Path]::GetTempPath()) ("kirie-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
try {
    $tmpExe = Join-Path $tmpDir 'kirie.exe'
    Write-Step (T 'Descargando...' 'Downloading...')
    Save-Asset $exeAsset $headers $tmpExe

    if ($sumAsset) {
        $tmpSums = Join-Path $tmpDir 'SHA256SUMS.txt'
        Save-Asset $sumAsset $headers $tmpSums
        $expected = (Get-Content $tmpSums | Where-Object { $_ -match '\skirie\.exe$' } | Select-Object -First 1) -split '\s+' | Select-Object -First 1
        $actual = (Get-FileHash -Path $tmpExe -Algorithm SHA256).Hash.ToLower()
        if (-not $expected -or $expected.ToLower() -ne $actual) {
            Stop-WithError (T 'La suma SHA-256 no coincide; instalacion cancelada.' 'SHA-256 checksum mismatch; installation aborted.')
        }
        Write-Ok (T 'Suma SHA-256 verificada' 'SHA-256 checksum verified')
    } else {
        Write-Note (T 'La version no incluye SHA256SUMS.txt; se omite la verificacion.' 'The release has no SHA256SUMS.txt; skipping verification.')
    }

    Stop-Kirie
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Copy-Item -Path $tmpExe -Destination $Exe -Force
    Unblock-File -Path $Exe -ErrorAction SilentlyContinue
    Set-Content -Path $VersionFile -Value $latest -Encoding ASCII
} finally {
    Remove-Item -Path $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
}

if (-not $NoShortcut) { New-Shortcut }
Register-Uninstaller $latest
if ($Autostart) {
    Set-ItemProperty -Path $RunKey -Name 'Kirie' -Value "`"$Exe`" --background"
}

if ($installed) {
    Write-Ok (T "Kirie actualizado a $latest" "Kirie updated to $latest")
} else {
    Write-Ok (T "Kirie $latest instalado" "Kirie $latest installed")
}
Write-Host ''
Write-Host ('  ' + (T 'Pulsa Win + Mayus + S para recortar. Kirie queda en la bandeja del sistema.' `
                      'Press Win + Shift + S to snip. Kirie lives in the system tray.')) -ForegroundColor Gray
Write-Host ('  ' + (T 'Desinstalar: Configuracion > Aplicaciones, o vuelve a ejecutar con -Uninstall.' `
                      'Uninstall: Settings > Apps, or run again with -Uninstall.')) -ForegroundColor DarkGray
Write-Host ''

if (-not $NoLaunch) {
    Start-Process -FilePath $Exe
}
