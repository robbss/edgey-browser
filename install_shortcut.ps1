param(
    [switch]$Desktop
)

$exePath = Join-Path $PSScriptRoot "target\release\edgey.exe"
if (-not (Test-Path $exePath)) {
    Write-Error "Release binary not found at $exePath. Run 'cargo build --release' first."
    exit 1
}

$wsh = New-Object -ComObject WScript.Shell
$startMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Edgey.lnk"
$sc = $wsh.CreateShortcut($startMenu)
$sc.TargetPath = $exePath
$sc.WorkingDirectory = $PSScriptRoot
$sc.IconLocation = "$exePath,0"
$sc.Description = "Edgey Personal Web Browser"
$sc.Save()
Write-Host "Created Start Menu shortcut: $startMenu"

if ($Desktop) {
    $desktopPath = Join-Path ([Environment]::GetFolderPath("Desktop")) "Edgey.lnk"
    $dsc = $wsh.CreateShortcut($desktopPath)
    $dsc.TargetPath = $exePath
    $dsc.WorkingDirectory = $PSScriptRoot
    $dsc.IconLocation = "$exePath,0"
    $dsc.Description = "Edgey Personal Web Browser"
    $dsc.Save()
    Write-Host "Created Desktop shortcut: $desktopPath"
}
