# Installs Rusty-Mem on Windows: downloads the release, checks it against the published
# checksum and runs `rusty-mem install`. No administrator rights are needed.
#
#   irm https://github.com/Caezen/rusty-mem/releases/latest/download/install.ps1 | iex
#
# RUSTY_MEM_VERSION picks a release other than the latest, such as v0.1.0.
# RUSTY_MEM_BASE_URL takes the releases from another place, for tests.
# Nothing runs until the last line, so a download that is cut off does nothing.

function Install-RustyMem {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $repo = 'https://github.com/Caezen/rusty-mem'
    $help = "$repo#if-something-goes-wrong"
    $dir = $null
    $failed = $false

    function Get-ReleaseFile($file) {
        try {
            Invoke-WebRequest -Uri "$from/$file" -OutFile (Join-Path $dir $file) -UseBasicParsing
        } catch {
            throw "could not download $from/$file; nothing was changed"
        }
    }

    try {
        if ($env:OS -ne 'Windows_NT') {
            throw 'on macOS and Linux, use install.sh instead; nothing was changed'
        }
        # The first is set in a 32-bit PowerShell on a 64-bit Windows.
        $processor = $env:PROCESSOR_ARCHITEW6432
        if (-not $processor) { $processor = $env:PROCESSOR_ARCHITECTURE }
        if ($processor -ne 'AMD64') {
            throw "there is no download for Windows on $processor; see $repo#build-from-source"
        }

        $path = 'latest/download'
        if ($env:RUSTY_MEM_VERSION) {
            if ($env:RUSTY_MEM_VERSION -notmatch '^v?[0-9][0-9A-Za-z.-]*$') {
                throw 'RUSTY_MEM_VERSION is not a version such as v0.1.0; nothing was changed'
            }
            $path = 'download/v' + ($env:RUSTY_MEM_VERSION -replace '^v', '')
        }
        $base = $env:RUSTY_MEM_BASE_URL
        if (-not $base) { $base = "$repo/releases" }
        if ($base -notmatch '^(https://|http://(127\.0\.0\.1|localhost):[0-9])') {
            throw 'RUSTY_MEM_BASE_URL must be an https address; nothing was changed'
        }
        $from = "$base/$path"

        # Windows PowerShell may not offer TLS 1.2 by itself, and GitHub requires it.
        $protocols = [Net.ServicePointManager]::SecurityProtocol
        if ([int]$protocols -ne 0) {
            [Net.ServicePointManager]::SecurityProtocol = $protocols -bor [Net.SecurityProtocolType]::Tls12
        }

        $dir = Join-Path ([IO.Path]::GetTempPath()) ('rusty-mem-' + [guid]::NewGuid().ToString('N'))
        [IO.Directory]::CreateDirectory($dir) | Out-Null
        $name = 'rusty-mem-windows-x64.zip'
        Get-ReleaseFile $name
        Get-ReleaseFile 'SHA256SUMS'

        $want = $null
        foreach ($line in [IO.File]::ReadAllLines((Join-Path $dir 'SHA256SUMS'))) {
            if ($line -match '^([0-9a-fA-F]{64}) +\*?(.+?) *$' -and $Matches[2] -eq $name) {
                $want = $Matches[1]
            }
        }
        if (-not $want) { throw "SHA256SUMS does not list $name; nothing was changed" }
        # Not Get-FileHash, which fails in Windows PowerShell started from PowerShell 7.
        $stream = [IO.File]::OpenRead((Join-Path $dir $name))
        try {
            $sha = [Security.Cryptography.SHA256]::Create()
            $got = [BitConverter]::ToString($sha.ComputeHash($stream)) -replace '-', ''
        } finally {
            $stream.Dispose()
        }
        if ($got -ne $want) { throw 'the download does not match its checksum; nothing was changed' }

        $unpacked = Join-Path $dir 'unpacked'
        try {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            [IO.Compression.ZipFile]::ExtractToDirectory((Join-Path $dir $name), $unpacked)
        } catch {
            throw "the download could not be unpacked: $($_.Exception.Message)"
        }
        $program = Join-Path $unpacked 'rusty-mem.exe'
        if (-not [IO.File]::Exists($program)) {
            throw "there is no rusty-mem.exe after unpacking; antivirus may have removed it. See $help"
        }

        # What the program writes about problems is not a failure of this script.
        $ErrorActionPreference = 'Continue'
        $global:LASTEXITCODE = $null
        try {
            & $program install
        } catch {
            throw "the program could not be run; Windows or antivirus may have blocked it. See $help"
        }
        if ($null -eq $LASTEXITCODE) {
            throw "the program could not be run; Windows or antivirus may have blocked it. See $help"
        }
        if ($LASTEXITCODE -ne 0) { throw 'install did not finish; see the messages above' }
    } catch {
        $failed = $true
        [Console]::Error.WriteLine('rusty-mem: ' + ($_.Exception.Message -replace '\s+', ' '))
    } finally {
        # A scanner may hold the program for a moment after it has run.
        for ($try = 0; $dir -and (Test-Path -LiteralPath $dir) -and $try -lt 60; $try++) {
            if ($try) { Start-Sleep -Milliseconds 250 }
            Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
    if ($failed) {
        # `exit` would close the window of someone who ran this with `| iex`.
        if ($PSCommandPath) { exit 1 }
        $global:LASTEXITCODE = 1
    }
}

Install-RustyMem
