param(
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9-]+/[A-Za-z0-9_.-]+$')][string] $Repository
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$workflow = "https://github.com/$Repository/actions/workflows/windows.yml"
$badge = "[![Windows CI]($workflow/badge.svg)]($workflow)"
foreach ($relative in 'README.md','docs/README.ru.md') {
    $file = Join-Path $root $relative
    $content = [IO.File]::ReadAllText($file)
    $pattern = '(?m)^\[!\[Windows CI\].*?\)\]\(.*?\)(?=\r?$)'
    if ([regex]::Matches($content,$pattern).Count -ne 1) { throw "Expected one Windows CI badge in $relative." }
    [IO.File]::WriteAllText($file,[regex]::Replace($content,$pattern,$badge),[Text.UTF8Encoding]::new($false))
}
