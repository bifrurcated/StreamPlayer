param(
    [ValidateSet('Prepare', 'Install')][string]$Phase,
    [string]$Version,
    [int]$PlayerPid,
    [string]$ErrorFile
)
$ErrorActionPreference = 'Stop'
$stage = [IO.DirectoryInfo]::new($PSScriptRoot)
if ($stage.Name -cnotmatch '^\.sp-update-[a-f0-9]{16}$') { throw 'Unexpected update directory.' }
$install = $stage.Parent.FullName
$payload = Join-Path $stage.FullName 'payload'
$backup = Join-Path $stage.FullName 'backup'
$exeName = 'stream-player.exe'
$exe = Join-Path $install $exeName
$rootFiles = @($exeName,'WebView2Loader.dll','libmpv-2.dll','vulkan-1.dll','LICENSE','README.md','measure-webview.ps1')

function Test-Destination([string]$Relative) {
    $parts = $Relative.Split('\')
    if ($parts.Count -eq 1) {
        if ($Relative -notin $rootFiles) { throw "Unexpected package file: $Relative" }
    } elseif ($parts[0] -notin @('assets','docs','embed','licenses','telegram-runtime')) {
        throw "Unexpected package directory: $Relative"
    }
    $current = $install
    foreach ($part in $parts) {
        if (!$part -or $part -match '[<>:"/|?*\x00-\x1f]|[ .]$|^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)') {
            throw "Invalid package path: $Relative"
        }
        $current = [IO.Path]::Combine($current, $part)
        $item = Get-Item -Force -LiteralPath $current -ErrorAction SilentlyContinue
        if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Linked update destination: $current"
        }
    }
}

if ($Phase -eq 'Prepare') {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [void][IO.Directory]::CreateDirectory($payload)
    $zip = [IO.Compression.ZipFile]::OpenRead((Join-Path $stage.FullName 'package.zip'))
    try {
        [long]$bytes = 0
        if ($zip.Entries.Count -gt 20000) { throw 'Too many ZIP entries.' }
        foreach ($entry in $zip.Entries) {
            $relative = $entry.FullName.Replace('/','\')
            if ($relative.EndsWith('\')) { continue }
            Test-Destination $relative
            $bytes += $entry.Length
            if ($bytes -gt 1GB) { throw 'Package too large.' }
            $to = [IO.Path]::Combine($payload, $relative)
            [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($to))
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $to, $false)
        }
    } finally { $zip.Dispose() }
    foreach ($file in @($exeName,'WebView2Loader.dll','libmpv-2.dll','vulkan-1.dll','telegram-runtime\tor.exe','telegram-runtime\lyrebird.exe')) {
        if (![IO.File]::Exists((Join-Path $payload $file))) { throw "Missing package file: $file" }
    }
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo((Join-Path $payload $exeName))
    if ($info.ProductVersion -ne $Version -or $info.ProductName -ne 'Stream Player') {
        throw 'The executable does not match this release.'
    }
    exit 0
}

$parent = Get-Process -Id $PlayerPid -ErrorAction SilentlyContinue
if ($parent -and !$parent.WaitForExit(60000)) { throw 'The player is still running.' }
$changed = [Collections.Generic.List[string]]::new()
$keepBackup = $false
$lock = $null
try {
    $lock = [IO.FileStream]::new((Join-Path $install '.stream-player-update.lock'), 'OpenOrCreate','ReadWrite','None',4096,'DeleteOnClose')
    if ([version][Diagnostics.FileVersionInfo]::GetVersionInfo($exe).ProductVersion -lt [version]$Version) {
        # Commit the executable last. Each replacement keeps the previous file for rollback.
        $files = @(Get-ChildItem -LiteralPath $payload -Recurse -File | Sort-Object { $_.FullName -eq (Join-Path $payload $exeName) })
        foreach ($file in $files) {
            $relative = $file.FullName.Substring($payload.Length + 1)
            Test-Destination $relative
            $to = [IO.Path]::Combine($install, $relative)
            [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($to))
            if ([IO.File]::Exists($to)) {
                $old = [IO.Path]::Combine($backup, $relative)
                [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($old))
                [IO.File]::Replace($file.FullName, $to, $old, $true)
            } else {
                [IO.File]::Move($file.FullName, $to)
            }
            $changed.Add($relative)
        }
    }
} catch {
    $message = $_.Exception.Message
    for ($i = $changed.Count - 1; $i -ge 0; $i--) {
        $relative = $changed[$i]
        $old = [IO.Path]::Combine($backup, $relative)
        $to = [IO.Path]::Combine($install, $relative)
        try {
            if ([IO.File]::Exists($old)) { [IO.File]::Copy($old, $to, $true) }
            else { [IO.File]::Delete($to) }
        } catch { $keepBackup = $true }
    }
    if ($keepBackup) { $message += " Backup: $backup" }
    [IO.File]::WriteAllText($ErrorFile, $message)
} finally {
    if ($lock) { $lock.Dispose() }
    Start-Process -FilePath $exe -WorkingDirectory $install
    if (!$keepBackup -and $stage.Parent.FullName -eq $install -and !($stage.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Remove-Item -LiteralPath $stage.FullName -Recurse -Force
    }
}
