param(
    [string] $ExecutablePath,
    [string] $Target = '',
    [string] $HlsRuntimeDirectory,
    [string] $OutputDirectory
)

$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$cache = [IO.Path]::GetTempPath()
$stage = $null
$tempZip = $null

Push-Location $project
try {
    if (!$HlsRuntimeDirectory) {
        $HlsRuntimeDirectory = Join-Path $project 'dist/hls-runtime'
        if (!(Test-Path -LiteralPath $HlsRuntimeDirectory)) {
            $previous = Get-ChildItem -LiteralPath (Join-Path $project 'dist') -Directory -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -match '^StreamPlayer-\d+\.\d+\.\d+(?:-windows-x64)?$' -and
                    (Test-Path -LiteralPath (Join-Path $_.FullName 'libmpv-2.dll') -PathType Leaf) -and
                    (Test-Path -LiteralPath (Join-Path $_.FullName 'telegram-runtime/tor.exe') -PathType Leaf) } |
                Sort-Object { [version]($_.Name.Split('-')[1]) } -Descending |
                Select-Object -First 1
            if ($previous) { $HlsRuntimeDirectory = $previous.FullName }
        }
    }
    $runtime = [ordered]@{
        'libmpv-2.dll' = '88504EE5560942A955405E99DFB5971368E4CF851321F36565BF2A667271DB1B'
        'vulkan-1.dll' = 'CD862090370454630B31B174E3D4EB474FDA38EA034998D1FE1767B0C99A8696'
    }
    foreach ($dll in $runtime.Keys) {
        $path = Join-Path $HlsRuntimeDirectory $dll
        if (!(Test-Path -LiteralPath $path -PathType Leaf)) {
            throw "Missing runtime DLL: $path. See the packaging instructions in docs/build.md."
        }
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $runtime[$dll]) {
            throw "SHA-256 mismatch for $path. See the packaging instructions in docs/build.md."
        }
    }
    if (!$Target) {
        $version = & rustc -vV
        if ($LASTEXITCODE -ne 0) { throw 'rustc -vV failed.' }
        $Target = (($version | Where-Object { $_ -like 'host:*' }) -replace '^host:\s*','').Trim()
    }
    if ($Target -notin @('x86_64-pc-windows-msvc','x86_64-pc-windows-gnu','x86_64-pc-windows-gnullvm')) {
        throw "The portable package requires a Windows x64 Rust target. Received $Target."
    }
    if (!$ExecutablePath) {
        $artifacts = & cargo build --release --locked --target $Target --message-format=json-render-diagnostics
        if ($LASTEXITCODE -ne 0) { throw 'The release build failed.' }
        $ExecutablePath = $artifacts | ForEach-Object { $_ | ConvertFrom-Json } |
            Where-Object { $_.target.name -eq 'stream-player' -and $_.executable } |
            Select-Object -Last 1 -ExpandProperty executable
    }
    if (!$ExecutablePath -or !(Test-Path -LiteralPath $ExecutablePath -PathType Leaf)) {
        throw 'Missing release executable.'
    }
    $rawMeta = & cargo metadata --locked --format-version 1 --filter-platform $Target
    if ($LASTEXITCODE -ne 0) { throw 'Could not resolve dependency notices.' }
    $meta = ($rawMeta -join [Environment]::NewLine) | ConvertFrom-Json
    $app = $meta.packages | Where-Object { $_.id -eq $meta.resolve.root }
    $binary = (Get-Item -LiteralPath $ExecutablePath).VersionInfo
    if ($binary.ProductName -ne 'Stream Player' -or $binary.ProductVersion -ne $app.version) {
        throw "Expected a Stream Player executable built from Cargo version $($app.version)."
    }
    $stage = Join-Path $cache ('StreamPlayer-portable-' + [guid]::NewGuid())
    $notices = Join-Path $stage 'licenses'
    New-Item -ItemType Directory -Path $notices -Force | Out-Null
    Copy-Item -LiteralPath $ExecutablePath -Destination (Join-Path $stage 'stream-player.exe')
    $tor = Join-Path $HlsRuntimeDirectory 'telegram-runtime'
    $transportFiles = @{
        'tor.exe' = 'A6FDDB8087ECE9E931B565A7289ED9E4DA593C4D76DB2CE16406884E83DD82B9'
        'lyrebird.exe' = 'A4DB7E0D98079297231B804DEE9F530FACE815BC1127B19636A158EEF77A417C'
    }
    $transportDest = [IO.Directory]::CreateDirectory((Join-Path $stage 'telegram-runtime')).FullName
    foreach ($name in $transportFiles.Keys) {
        $file = Join-Path $tor $name
        if ((Get-FileHash -LiteralPath $file).Hash -ne $transportFiles[$name]) { throw "Unexpected Telegram runtime: $file" }
        Copy-Item -LiteralPath $file -Destination $transportDest
    }
    $torNotices = [IO.Directory]::CreateDirectory((Join-Path $notices 'tor')).FullName
    $sourceNotices = Join-Path $tor 'licenses'
    if (!(Test-Path -LiteralPath $sourceNotices)) { $sourceNotices = Join-Path $HlsRuntimeDirectory 'licenses/tor' }
    foreach ($name in 'tor.txt','lyrebird.txt','openssl.txt','libevent.txt','zlib.txt') {
        Copy-Item -LiteralPath (Join-Path $sourceNotices $name) -Destination $torNotices
    }
    foreach ($dll in $runtime.Keys) {
        Copy-Item -LiteralPath (Join-Path $HlsRuntimeDirectory $dll) -Destination $stage
    }
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'libmpv') -Destination $notices -Recurse
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'VulkanRT-License.txt') -Destination $notices
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'HLS-NOTICES.txt') -Destination $notices
    $bindings = $meta.packages | Where-Object { $_.name -eq 'webview2-com-sys' } | Select-Object -First 1
    $loader = Join-Path (Split-Path -Parent $bindings.manifest_path) 'x64/WebView2Loader.dll'
    Copy-Item -LiteralPath $loader -Destination $stage
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'THIRD-PARTY.txt') -Destination $notices
    Copy-Item -LiteralPath (Join-Path $project 'assets/fonts/OFL.txt') -Destination (Join-Path $notices 'UI-CJK-OFL.txt')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'WebView2-SDK-LICENSE.txt') -Destination $notices
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'measure-webview.ps1') -Destination $stage
    Copy-Item -LiteralPath (Join-Path $project 'assets/embed') -Destination $stage -Recurse
    $assets = New-Item -ItemType Directory -Path (Join-Path $stage 'assets')
    Copy-Item -LiteralPath (Join-Path $project 'assets/desk-icon.png') -Destination $assets.FullName
    Copy-Item -LiteralPath (Join-Path $project 'LICENSE') -Destination $stage
    if (Test-Path -LiteralPath (Join-Path $project 'README.md')) {
        Copy-Item -LiteralPath (Join-Path $project 'README.md') -Destination $stage
    }
    Copy-Item -LiteralPath (Join-Path $project 'docs') -Destination $stage -Recurse
    $entries = foreach ($dep in $meta.packages | Sort-Object name,version) {
        if (!$dep.source) { continue }
        $crateDir = Split-Path -Parent $dep.manifest_path
        $crateNotices = @(Get-ChildItem -LiteralPath $crateDir |
            Where-Object { $_.Name -match '^(licen[sc]e|copying|copyright|notice)([._-]|s$|$)' })
        if ($dep.license_file) {
            $explicit = Join-Path $crateDir $dep.license_file
            if (Test-Path -LiteralPath $explicit) { $crateNotices += Get-Item -LiteralPath $explicit }
        }
        if ($crateNotices) {
            $dest = Join-Path $notices ('rust/' + $dep.name + '-' + $dep.version)
            New-Item -ItemType Directory -Path $dest -Force | Out-Null
            foreach ($file in $crateNotices | Sort-Object FullName -Unique) {
                Copy-Item -LiteralPath $file.FullName -Destination $dest -Recurse -Force
            }
        }
        "$($dep.name) $($dep.version)   $($dep.license)   https://crates.io/crates/$($dep.name)/$($dep.version)"
    }
    $entries | Set-Content -LiteralPath (Join-Path $notices 'rust-packages.txt') -Encoding UTF8
    $dist = if ($OutputDirectory) { [IO.Path]::GetFullPath($OutputDirectory) } else { Join-Path $project 'dist' }
    New-Item -ItemType Directory -Path $dist -Force | Out-Null
    $zip = Join-Path $dist ("StreamPlayer-" + $app.version + "-windows-x64.zip")
    # Use a new archive each run so removed dependencies cannot persist.
    $tempZip = Join-Path $dist ([guid]::NewGuid().ToString() + '.zip')
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::CreateFromDirectory($stage, $tempZip)
    Move-Item -LiteralPath $tempZip -Destination $zip -Force
    Write-Output $zip
}
finally {
    Pop-Location
    if ($tempZip -and (Test-Path -LiteralPath $tempZip -PathType Leaf)) {
        Remove-Item -LiteralPath $tempZip -Force
    }
    if ($stage -and (Test-Path -LiteralPath $stage -PathType Container)) {
        $created = Get-Item -LiteralPath $stage
        if ($created.Parent.FullName -eq $cache.TrimEnd('\','/') -and
            $created.Name -match '^StreamPlayer-portable-[a-f0-9-]{36}$' -and
            !($created.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            Remove-Item -LiteralPath $created.FullName -Recurse -Force
        }
    }
}
