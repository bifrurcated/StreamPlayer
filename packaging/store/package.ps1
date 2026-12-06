#Requires -Version 7.3
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $PortableZip,
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9.-]{3,50}$')][string] $IdentityName,
    [Parameter(Mandatory)][ValidateNotNullOrEmpty()][string] $Publisher,
    [Parameter(Mandatory)][ValidateNotNullOrEmpty()][string] $PublisherDisplayName,
    [Parameter(Mandatory)][version] $StoreVersion,
    [ValidateNotNullOrEmpty()][string] $DisplayName = 'TW Stream Player',
    [string] $MakeAppxPath,
    [ValidateSet('x86_64-pc-windows-msvc','x86_64-pc-windows-gnu','x86_64-pc-windows-gnullvm')]
    [string] $Target = 'x86_64-pc-windows-msvc',
    [string] $OutputDirectory
)

$ErrorActionPreference = 'Stop'
$project = (Get-Item -LiteralPath $PSScriptRoot).Parent.Parent.FullName
$zipPath = (Get-Item -LiteralPath $PortableZip).FullName
if ($StoreVersion.Major -lt 1 -or $StoreVersion.Revision -ne 0 -or
    ($StoreVersion.Major, $StoreVersion.Minor, $StoreVersion.Build | Measure-Object -Maximum).Maximum -gt 65535) {
    throw 'Use a four-part Store version with major >= 1, components <= 65535 and revision 0.'
}
if (!$MakeAppxPath) {
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10/bin'
    $sdk = Get-ChildItem -LiteralPath $kits -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^10\.0\.\d+\.\d+$' -and (Test-Path -LiteralPath (Join-Path $_.FullName 'x64/makeappx.exe')) } |
        Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
    if (!$sdk) { throw 'Install the Windows SDK or supply -MakeAppxPath.' }
    $MakeAppxPath = Join-Path $sdk.FullName 'x64/makeappx.exe'
}
$packer = (Get-Item -LiteralPath $MakeAppxPath).FullName
if (!$OutputDirectory) { $OutputDirectory = Join-Path $project 'dist' }
$destination = [IO.Directory]::CreateDirectory($OutputDirectory).FullName
$work = [IO.Directory]::CreateTempSubdirectory('StreamPlayer-msix-').FullName
try {
    $payload = [IO.Directory]::CreateDirectory((Join-Path $work 'payload')).FullName
    $targetArgs = @('--target', $Target)
    if ($Target -eq 'x86_64-pc-windows-gnu' -and
        ((& rustc -vV) -contains "host: $Target") -and !$env:CARGO_BUILD_TARGET) {
        # Native GNU builds also need the configured RUSTFLAGS for build scripts.
        $targetArgs = @()
    }
    $build = & cargo build --manifest-path (Join-Path $project 'Cargo.toml') --target-dir (Join-Path $project 'target/official-only') --locked --release @targetArgs --features official-only --message-format=json-render-diagnostics
    if ($LASTEXITCODE -ne 0) { throw 'The official-only release build failed.' }
    $exe = $build | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.target.name -eq 'stream-player' -and $_.executable } |
        Select-Object -Last 1 -ExpandProperty executable
    Copy-Item -LiteralPath $exe -Destination (Join-Path $payload 'stream-player.exe')
    $licenses = 'licenses/'
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        $files = @('WebView2Loader.dll','LICENSE','assets/desk-icon.png','docs/privacy.md','telegram-runtime/tor.exe','telegram-runtime/lyrebird.exe')
        foreach ($entry in $zip.Entries) {
            $name = $entry.FullName.Replace('\','/')
            if (!$entry.Name -or ($name -notin $files -and !$name.StartsWith($licenses))) { continue }
            $path = [IO.Path]::GetFullPath((Join-Path $payload $name))
            if (!$path.StartsWith($payload + '\',[StringComparison]::OrdinalIgnoreCase) -or
                $name.Split('/') -contains '..' -or $name.Contains(':')) { throw "Invalid ZIP entry: $name" }
            [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path)) | Out-Null
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry,$path)
        }
        foreach ($name in ($files + 'licenses/rust-packages.txt')) {
            if (!(Test-Path -LiteralPath (Join-Path $payload $name) -PathType Leaf)) { throw "Missing release file: $name" }
        }
    } finally { $zip.Dispose() }

    $manifest = [xml]::new()
    $manifest.Load((Join-Path $PSScriptRoot 'AppxManifest.xml'))
    $identity = $manifest.Package.Identity
    $identity.SetAttribute('Name',$IdentityName)
    $identity.SetAttribute('Publisher',$Publisher)
    $identity.SetAttribute('Version',$StoreVersion.ToString())
    $manifest.Package.Properties.PublisherDisplayName = $PublisherDisplayName
    $manifest.Package.Properties.DisplayName = $DisplayName
    $manifest.Package.Applications.Application.VisualElements.SetAttribute('DisplayName',$DisplayName)
    $manifest.Package.Applications.Application.VisualElements.SetAttribute('Description',$DisplayName)
    $manifest.Save((Join-Path $payload 'AppxManifest.xml'))

    Add-Type -AssemblyName System.Drawing
    $art = [IO.Directory]::CreateDirectory((Join-Path $payload 'StoreAssets')).FullName
    $logo = [Drawing.Image]::FromFile((Join-Path $payload 'assets/desk-icon.png'))
    try {
        foreach ($asset in @{StoreLogo=50; Square44=44; Square150=150}.GetEnumerator()) {
            $scaled = [Drawing.Bitmap]::new($asset.Value,$asset.Value)
            try {
                $graphics = [Drawing.Graphics]::FromImage($scaled)
                try {
                    $graphics.InterpolationMode = 'HighQualityBicubic'
                    $graphics.PixelOffsetMode = 'HighQuality'
                    $graphics.DrawImage($logo,0,0,$asset.Value,$asset.Value)
                } finally { $graphics.Dispose() }
                $scaled.Save((Join-Path $art ($asset.Key + '.png')),[Drawing.Imaging.ImageFormat]::Png)
            } finally { $scaled.Dispose() }
        }
    } finally { $logo.Dispose() }
    $candidate = Join-Path $work 'validated.msix'
    $packLog = & $packer pack /d $payload /p $candidate /h SHA256 /o 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "MakeAppx failed ($LASTEXITCODE).`n$(($packLog | Select-Object -Last 16) -join [Environment]::NewLine)"
    }
    $packLog | ForEach-Object { Write-Verbose $_ }
    $result = Join-Path $destination "$IdentityName-$StoreVersion-x64.msix"
    [IO.File]::Copy($candidate,$result,$true)
    Write-Output $result
} finally {
    $tempRoot = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath())
    if ((Get-Item -LiteralPath $work).Parent.FullName -eq $tempRoot -and
        [IO.Path]::GetFileName($work).StartsWith('StreamPlayer-msix-')) {
        Remove-Item -LiteralPath $work -Recurse -Force
    }
}
