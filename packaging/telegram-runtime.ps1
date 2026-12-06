param([Parameter(Mandatory)][string] $Archive, [Parameter(Mandatory)][string] $Destination)

$ErrorActionPreference = 'Stop'
if ((Get-FileHash -LiteralPath $Archive).Hash -ne 'b70cabe2b93b5b1fd144466e42afaabe7a1a470228912657b3b5776e9cb7a9f1') {
    throw 'Unexpected Tor Expert Bundle SHA-256.'
}
$output = [IO.Directory]::CreateDirectory((Join-Path $Destination 'telegram-runtime')).FullName
$docs = [IO.Directory]::CreateDirectory((Join-Path $output 'licenses')).FullName
& tar.exe -xf $Archive -C $output --strip-components 1 tor/tor.exe
if ($LASTEXITCODE) { throw 'Could not extract Tor.' }
& tar.exe -xf $Archive -C $output --strip-components 2 tor/pluggable_transports/lyrebird.exe
if ($LASTEXITCODE) { throw 'Could not extract WebTunnel.' }
& tar.exe -xf $Archive -C $docs --strip-components 1 docs/tor.txt docs/lyrebird.txt docs/openssl.txt docs/libevent.txt docs/zlib.txt
if ($LASTEXITCODE) { throw 'Could not extract Tor licenses.' }
