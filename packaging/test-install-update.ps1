# Run with Windows PowerShell 5.1. The fixture executables only write a restart marker.
$ErrorActionPreference = 'Stop'
$temp = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$root = Join-Path $temp ('sp-qa-' + [guid]::NewGuid().ToString('N').Substring(0,16))
$dir = [IO.Directory]::CreateDirectory($root)
$powershell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
function New-TestPlayer([string]$Path, [string]$Version) {
    $code = @"
using System.IO;
using System.Reflection;
[assembly:AssemblyProduct("Stream Player")]
[assembly:AssemblyInformationalVersion("$Version")]
class TestPlayer {
    static void Main() {
        File.WriteAllText(Path.Combine(System.AppDomain.CurrentDomain.BaseDirectory, "restarted.txt"), "$Version");
    }
}
"@
    Add-Type -TypeDefinition $code -OutputAssembly $Path -OutputType WindowsApplication
}
try {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $package = [IO.Directory]::CreateDirectory((Join-Path $root 'package')).FullName
    $old = Join-Path $root 'old.exe'
    New-TestPlayer $old '0.1.0'
    New-TestPlayer (Join-Path $package 'stream-player.exe') '0.2.0'
    [void][IO.Directory]::CreateDirectory((Join-Path $package 'telegram-runtime'))
    foreach ($name in 'WebView2Loader.dll','vulkan-1.dll','libmpv-2.dll','telegram-runtime\tor.exe','telegram-runtime\lyrebird.exe','README.md') {
        [IO.File]::WriteAllText((Join-Path $package $name), 'new')
    }
    foreach ($locked in @($false,$true)) {
        $install = [IO.Directory]::CreateDirectory((Join-Path $root "portable player $locked")).FullName
        $stage = [IO.Directory]::CreateDirectory((Join-Path $install ('.sp-update-' + [guid]::NewGuid().ToString('N').Substring(0,16)))).FullName
        Copy-Item -LiteralPath $old -Destination (Join-Path $install 'stream-player.exe')
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'install-update.ps1') -Destination (Join-Path $stage 'update.ps1')
        [IO.File]::WriteAllText((Join-Path $install 'twitch-client-id.txt'), 'user setting')
        [IO.File]::WriteAllText((Join-Path $install 'WebView2Loader.dll'), 'old')
        [IO.File]::WriteAllText((Join-Path $install 'vulkan-1.dll'), 'old')
        [IO.Compression.ZipFile]::CreateFromDirectory($package,(Join-Path $stage 'package.zip'))
        $script = Join-Path $stage 'update.ps1'
        $errorFile = Join-Path $install 'error.txt'
        & $powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script Prepare 0.2.0 0 $errorFile
        if ($LASTEXITCODE -ne 0) { throw 'Prepare failed.' }
        $handle = $null
        try {
            if ($locked) { $handle = [IO.File]::Open((Join-Path $install 'vulkan-1.dll'), 'Open','Read','Read') }
            # Use a terminated process id, as after the parent app exits.
            $finished = Start-Process -FilePath $powershell -ArgumentList '-NoProfile','-Command','exit' -Wait -WindowStyle Hidden -PassThru
            & $powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $script Install 0.2.0 $finished.Id $errorFile
            if ($LASTEXITCODE -ne 0) { throw 'Installer failed to restart the player.' }
        } finally { if ($handle) { $handle.Dispose() } }
        $expected = if ($locked) { '0.1.0' } else { '0.2.0' }
        $marker = Join-Path $install 'restarted.txt'
        for ($n = 0; $n -lt 100 -and ![IO.File]::Exists($marker); $n++) { Start-Sleep -Milliseconds 50 }
        if ([IO.File]::ReadAllText($marker) -ne $expected) { throw 'Wrong version launched.' }
        if ([IO.File]::ReadAllText((Join-Path $install 'twitch-client-id.txt')) -ne 'user setting') { throw 'Lost user setting.' }
        if ([IO.File]::Exists($errorFile) -ne $locked) { throw 'Unexpected installation result.' }
        if ($locked -and ([IO.File]::Exists((Join-Path $install 'libmpv-2.dll')) -or
            [IO.File]::ReadAllText((Join-Path $install 'WebView2Loader.dll')) -ne 'old')) { throw 'Incomplete rollback.' }
    }
    Write-Output 'Verified update, restart, settings preservation and rollback on a locked file.'
} finally {
    if ($dir.Parent.FullName -eq $temp.TrimEnd('\') -and $dir.Name -match '^sp-qa-[a-f0-9]{16}$' -and
        !($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Remove-Item -LiteralPath $dir.FullName -Recurse -Force
    }
}
