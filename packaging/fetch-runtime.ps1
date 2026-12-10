#Requires -Version 7.3
param([Parameter(Mandatory)][string] $Destination)

$ErrorActionPreference = 'Stop'
$output = [IO.Directory]::CreateDirectory($Destination).FullName
$work = [IO.Directory]::CreateTempSubdirectory('StreamPlayer-runtime-').FullName
try {
    $tor = Join-Path $work 'tor-expert-bundle.tar.gz'
    Invoke-WebRequest 'https://archive.torproject.org/tor-package-archive/torbrowser/16.0.3/tor-expert-bundle-windows-x86_64-16.0.3.tar.gz' -OutFile $tor
    & (Join-Path $PSScriptRoot 'telegram-runtime.ps1') -Archive $tor -Destination $output
    $mpv = Join-Path $work 'mpv.7z'
    $vulkan = Join-Path $work 'vulkan.zip'
    Invoke-WebRequest 'https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261111/mpv-dev-x86_64-20261111-git-bcde6b93cc.7z' -OutFile $mpv
    Invoke-WebRequest 'https://sdk.lunarg.com/sdk/download/1.4.357.0/windows/VulkanRT-X64-1.4.357.0-Components.zip' -OutFile $vulkan
    if ((Get-FileHash -LiteralPath $mpv).Hash -ne '273c079b11ea5575822f972756f4c9a71149a5c10130353abeb8586738938452' -or
        (Get-FileHash -LiteralPath $vulkan).Hash -ne 'a14672efed15aafc7f5a16572d35cd3a3416eadf670aeee3cdf50ee32d5fbf83') {
        throw 'Runtime archive SHA-256 mismatch.'
    }
    & tar.exe -xf $mpv -C $work 'libmpv-2.dll'
    if ($LASTEXITCODE -ne 0) { throw 'Could not extract libmpv-2.dll.' }
    $zip = [IO.Compression.ZipFile]::OpenRead($vulkan)
    try {
        $entry = $zip.GetEntry('VulkanRT-X64-1.4.357.0-Components/x64/vulkan-1.dll')
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry,(Join-Path $work 'vulkan-1.dll'))
    } finally { $zip.Dispose() }
    foreach ($dll in 'libmpv-2.dll','vulkan-1.dll') {
        Copy-Item -LiteralPath (Join-Path $work $dll) -Destination $output -Force
    }
} finally {
    $tempRoot = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath())
    if ((Get-Item -LiteralPath $work).Parent.FullName -eq $tempRoot -and
        [IO.Path]::GetFileName($work).StartsWith('StreamPlayer-runtime-')) {
        Remove-Item -LiteralPath $work -Recurse -Force
    }
}
