[CmdletBinding()]
param(
    [switch]$Offline,
    [string]$UpxPath,
    [string]$SignToolPath,
    [ValidatePattern('^[a-fA-F0-9]{40}$')]
    [string]$CertificateThumbprint,
    [ValidateSet('CurrentUser', 'LocalMachine')]
    [string]$CertificateStoreLocation = 'CurrentUser',
    [string]$TimestampUrl = 'http://timestamp.digicert.com'
)

$ErrorActionPreference = 'Stop'
$originalVersionTimeExists = Test-Path -LiteralPath Env:LCL_VERSION_TIME
$originalVersionTime = $env:LCL_VERSION_TIME
$buildTimer = [System.Diagnostics.Stopwatch]::StartNew()
$targetDirectory = Join-Path $PSScriptRoot 'target'
$releaseDirectory = Join-Path $targetDirectory 'release'
$stagingDirectory = Join-Path $releaseDirectory ".staging-$([Guid]::NewGuid().ToString('N'))"
$builds = @(
    @{ Target = 'x86_64-pc-windows-msvc'; Name = 'Light Craft Launcher.exe'; Machine = 0x8664 }
    @{ Target = 'i686-pc-windows-msvc'; Name = 'Light Craft Launcher x86.exe'; Machine = 0x014c }
)

function Get-ReleaseTimestamp {
    return [DateTimeOffset]::Now.ToString("yyyy-MM-dd'T'HH:mm zzz", [Globalization.CultureInfo]::InvariantCulture)
}

function Invoke-RequiredCommand {
    param([string]$FilePath, [string[]]$Arguments, [string]$Description)

    & $FilePath @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Description failed (exit code $LASTEXITCODE)."
    }
}

function Resolve-Upx {
    if ($UpxPath) {
        return (Resolve-Path -LiteralPath $UpxPath).Path
    }

    $command = Get-Command upx.exe -CommandType Application -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }

    $version = '5.3.1'
    $digest = '9FF51D1646153B33E8C595B02A4F042FE76BE6E7F0ABCB752918373AC1F9AF04'
    $package = "upx-$version-win64"
    $archive = Join-Path $stagingDirectory "$package.zip"
    $downloadUrl = "https://github.com/upx/upx/releases/download/v$version/$package.zip"
    Invoke-WebRequest -Uri $downloadUrl -UseBasicParsing -OutFile $archive
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $digest) {
        throw "The UPX $version archive did not match its published SHA-256."
    }

    Expand-Archive -LiteralPath $archive -DestinationPath $stagingDirectory
    return (Resolve-Path -LiteralPath (Join-Path $stagingDirectory "$package/upx.exe")).Path
}

function Resolve-SignTool {
    if ($SignToolPath) {
        return (Resolve-Path -LiteralPath $SignToolPath).Path
    }

    $command = Get-Command signtool.exe -CommandType Application -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }

    $sdkBinaries = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $sdkTool = Get-ChildItem -Path (Join-Path $sdkBinaries '*\x64\signtool.exe') -File -ErrorAction SilentlyContinue |
        Where-Object { (Split-Path (Split-Path $_.DirectoryName) -Leaf) -as [version] } |
        Sort-Object { [version](Split-Path (Split-Path $_.DirectoryName) -Leaf) } -Descending |
        Select-Object -First 1
    if (!$sdkTool) {
        throw 'SignTool was not found. Install the Windows SDK or supply -SignToolPath.'
    }
    return $sdkTool.FullName
}

function Get-SigningCertificate {
    $store = "Cert:\$CertificateStoreLocation\My"
    $now = Get-Date
    if ($CertificateThumbprint) {
        $certificate = Get-Item -LiteralPath (Join-Path $store $CertificateThumbprint)
        if (!$certificate.HasPrivateKey -or $certificate.NotBefore -gt $now -or $certificate.NotAfter -le $now) {
            throw "Certificate $CertificateThumbprint needs a currently valid private key."
        }
        return $certificate
    }
    if ($CertificateStoreLocation -ne 'CurrentUser') {
        throw 'Supply -CertificateThumbprint to sign with a LocalMachine certificate.'
    }

    $certificate = Get-ChildItem -LiteralPath $store -CodeSigningCert |
        Where-Object {
            $_.Subject -eq 'CN=Light Craft Launcher' -and
            $_.Issuer -eq $_.Subject -and
            $_.FriendlyName -eq 'Light Craft Launcher (local code signing)' -and
            $_.HasPrivateKey -and $_.NotBefore -le $now -and $_.NotAfter -gt $now
        } |
        Sort-Object NotAfter -Descending |
        Select-Object -First 1
    if ($certificate) {
        return $certificate
    }

    return New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Light Craft Launcher' `
        -FriendlyName 'Light Craft Launcher (local code signing)' -CertStoreLocation $store `
        -KeyAlgorithm RSA -KeyLength 3072 -KeyUsage DigitalSignature `
        -KeyExportPolicy NonExportable -HashAlgorithm SHA256 -NotAfter $now.AddYears(2)
}

function Confirm-SignedExecutable {
    param([string]$Tool, [string]$Path, $Certificate)

    & $Tool verify /pa /tw /v /sha1 $Certificate.Thumbprint $Path
    $verificationExit = $LASTEXITCODE
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($signature.SignerCertificate.Thumbprint -ne $Certificate.Thumbprint -or !$signature.TimeStamperCertificate) {
        throw 'The executable is missing the selected signer or the RFC 3161 timestamp.'
    }
    if ($verificationExit -eq 0 -and $signature.Status -eq 'Valid') {
        return
    }

    # WinVerifyTrust reports CERT_E_UNTRUSTEDROOT for the local self-signed signer.
    $untrustedRoot = [ComponentModel.Win32Exception]::new([int]0x800b0109)
    $localSigner = $Certificate.Subject -eq $Certificate.Issuer
    if (!$localSigner -or $verificationExit -ne 1 -or $signature.Status -ne 'UnknownError' -or
        $signature.StatusMessage -ne $untrustedRoot.Message) {
        throw "Authenticode verification failed ($($signature.Status)): $($signature.StatusMessage)"
    }

    $chain = [System.Security.Cryptography.X509Certificates.X509Chain]::new()
    try {
        $chain.ChainPolicy.ApplicationPolicy.Add([System.Security.Cryptography.Oid]::new('1.3.6.1.5.5.7.3.8')) | Out-Null
        if (!$chain.Build($signature.TimeStamperCertificate)) {
            throw "Timestamp certificate chain verification failed: $($chain.ChainStatus.Status -join ', ')"
        }
    } finally {
        $chain.Dispose()
    }
    Write-Warning 'Signed with a self-signed certificate. Windows requires trust in this certificate to recognize the publisher.'
}

function Sign-Executable {
    param([string]$Tool, [string[]]$Options, [string]$Path)

    $candidate = Join-Path $stagingDirectory 'signing.exe'
    $maximumAttempts = 3
    for ($attempt = 1; $attempt -le $maximumAttempts; $attempt++) {
        Copy-Item -LiteralPath $Path -Destination $candidate -Force
        & $Tool @Options $candidate
        if ($LASTEXITCODE -eq 0) {
            [IO.File]::Replace($candidate, $Path, [NullString]::Value)
            return
        }
        $signingExit = $LASTEXITCODE
        if ($attempt -lt $maximumAttempts) {
            Write-Warning "SignTool returned exit code $signingExit. Retrying $([IO.Path]::GetFileName($Path))."
            Start-Sleep -Seconds (2 * $attempt)
        }
    }
    throw "SignTool signing failed for $Path after $maximumAttempts attempts (exit code $signingExit)."
}

function Confirm-ExecutableArchitecture {
    param([string]$Path, [int]$ExpectedMachine)

    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x00004550 -or $reader.ReadUInt16() -ne $ExpectedMachine) {
            throw "The executable does not have the expected PE architecture: $Path"
        }
    } finally {
        $reader.Dispose()
    }
}

Push-Location -LiteralPath $PSScriptRoot
try {
    New-Item -ItemType Directory -Path $stagingDirectory | Out-Null
    $upx = Resolve-Upx
    $signTool = Resolve-SignTool
    $certificate = Get-SigningCertificate
    $signOptions = @('sign', '/sha1', $certificate.Thumbprint, '/s', 'My',
        '/fd', 'SHA256', '/tr', $TimestampUrl, '/td', 'SHA256')
    if ($CertificateStoreLocation -eq 'LocalMachine') {
        $signOptions += '/sm'
    }

    $versionTime = Get-ReleaseTimestamp
    $env:LCL_VERSION_TIME = $versionTime

    foreach ($build in $builds) {
        $buildOptions = @('build', '--release', '--locked', '--bin', 'LightCraftLauncher',
            '--target', $build.Target, '--target-dir', $targetDirectory)
        if ($Offline) {
            $buildOptions += '--offline'
        }
        Invoke-RequiredCommand 'cargo' $buildOptions "Cargo release build ($($build.Target))"

        $cargoExecutable = Join-Path $targetDirectory "$($build.Target)/release/LightCraftLauncher.exe"
        $stagedExecutable = Join-Path $stagingDirectory $build.Name
        Copy-Item -LiteralPath $cargoExecutable -Destination $stagedExecutable
        Invoke-RequiredCommand $upx @('--best', $stagedExecutable) "UPX compression ($($build.Target))"
        Invoke-RequiredCommand $upx @('-t', $stagedExecutable) "UPX validation ($($build.Target))"
        Sign-Executable $signTool $signOptions $stagedExecutable
        Confirm-SignedExecutable $signTool $stagedExecutable $certificate
        Confirm-ExecutableArchitecture $stagedExecutable $build.Machine
    }

    foreach ($build in $builds) {
        $stagedExecutable = Join-Path $stagingDirectory $build.Name
        $releaseExecutable = Join-Path $releaseDirectory $build.Name
        if ([IO.File]::Exists($releaseExecutable)) {
            [IO.File]::Replace($stagedExecutable, $releaseExecutable, [NullString]::Value)
        } else {
            [IO.File]::Move($stagedExecutable, $releaseExecutable)
        }
        Write-Output $releaseExecutable
    }
} finally {
    if ($originalVersionTimeExists) {
        $env:LCL_VERSION_TIME = $originalVersionTime
    } else {
        Remove-Item Env:LCL_VERSION_TIME -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $stagingDirectory -PathType Container) {
        $resolvedStaging = (Resolve-Path -LiteralPath $stagingDirectory).Path
        if ($resolvedStaging -eq $stagingDirectory) {
            Remove-Item -LiteralPath $resolvedStaging -Recurse -Force
        }
    }
    Pop-Location
}

$buildTimer.Stop()
Write-Host "VERSION_TIME: $versionTime"
Write-Host "Build completed at: $(Get-ReleaseTimestamp)"
Write-Host "Total build time: $($buildTimer.Elapsed.ToString('hh\:mm\:ss'))"
