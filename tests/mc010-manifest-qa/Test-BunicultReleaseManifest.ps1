# MultiCult / BUNICULT — MC-010 Offline L0 Release Manifest & Rollback Negative Test Suite (MIT License)
# Zero network calls, zero committed keys (ephemeral Ed25519 keypair in %TEMP% only), zero live Steam/save/game touches.

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$OpenSsl = (Get-Command openssl -ErrorAction Stop).Source
$MaxManifestBytes = 65536
$MaxSigBytes = 4096
$HardMaxArchiveBytes = 33554432
$HardMaxUncompressedBytes = 67108864
$HardMaxFiles = 64

$AllowedPrefixes = @('BepInEx/plugins/MultiCult/', 'licenses/')
$AllowedRoots = @('LICENSE', 'CREDITS', 'README-ROLLBACK.txt')
$ApprovedOrigins = @('https://api.github.com/repos/RedInsomniac/BUNICULTCOTL/', 'https://github.com/RedInsomniac/BUNICULTCOTL/releases/')

function Get-Sha256Hex([string]$Path) {
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToUpperInvariant()
}

function Test-SafeManifestPath([string]$RelPath) {
    if ([string]::IsNullOrWhiteSpace($RelPath)) { return $false }
    if ($RelPath.IndexOf([char]0) -ge 0) { return $false }
    if ($RelPath.Contains('\')) { return $false }
    if ($RelPath.StartsWith('/') -or $RelPath.StartsWith('\\')) { return $false }
    if ($RelPath -match '^[A-Za-z]:') { return $false }
    $segs = $RelPath.Split('/')
    foreach ($s in $segs) {
        if ($s -eq '' -or $s -eq '.' -or $s -eq '..') { return $false }
    }
    if ($AllowedRoots -contains $RelPath) { return $true }
    foreach ($p in $AllowedPrefixes) {
        if ($RelPath.StartsWith($p, [StringComparison]::Ordinal)) { return $true }
    }
    return $false
}

function Test-ApprovedRemoteUrl([string]$Url, [bool]$PeerSupplied = $false) {
    if ($PeerSupplied) { return $false }
    if ([string]::IsNullOrWhiteSpace($Url)) { return $false }
    if (-not $Url.StartsWith('https://', [StringComparison]::Ordinal)) { return $false }
    foreach ($origin in $ApprovedOrigins) {
        if ($Url.StartsWith($origin, [StringComparison]::Ordinal)) { return $true }
    }
    return $false
}

function Invoke-Ed25519Verify([string]$PubKeyPem, [string]$ManifestPath, [string]$SigB64Path, [string]$WorkDir) {
    if (-not (Test-Path -LiteralPath $SigB64Path)) { return $false }
    $sigInfo = Get-Item -LiteralPath $SigB64Path
    if ($sigInfo.Length -le 0 -or $sigInfo.Length -gt $MaxSigBytes) { return $false }
    try {
        $b64 = ([System.IO.File]::ReadAllText($SigB64Path)).Trim()
        $rawSig = [Convert]::FromBase64String($b64)
        if ($rawSig.Length -ne 64) { return $false }
    } catch {
        return $false
    }
    $rawSigFile = Join-Path $WorkDir ("sig_" + [Guid]::NewGuid().ToString('N') + ".bin")
    try {
        [System.IO.File]::WriteAllBytes($rawSigFile, $rawSig)
        $p = Start-Process -FilePath $OpenSsl -ArgumentList @('pkeyutl', '-verify', '-pubin', '-inkey', $PubKeyPem, '-rawin', '-in', $ManifestPath, '-sigfile', $rawSigFile) -NoNewWindow -Wait -PassThru -RedirectStandardOutput (Join-Path $WorkDir 'ossl_out.txt') -RedirectStandardError (Join-Path $WorkDir 'ossl_err.txt')
        return ($p.ExitCode -eq 0)
    } finally {
        if (Test-Path -LiteralPath $rawSigFile) { Remove-Item -LiteralPath $rawSigFile -Force -ErrorAction SilentlyContinue }
    }
}

function Invoke-LocalReleaseInstall {
    param(
        [string]$ManifestPath,
        [string]$SigPath,
        [string]$ArchivePath,
        [string]$PinnedKeyId,
        [string]$PinnedPubKeyPem,
        [string]$ExpectedChannel,
        [int]$ExpectedFfiAbi,
        [string]$ExpectedProtocol,
        [string]$GameRoot,
        [string]$WorkDir,
        [switch]$SimulateSwapFailure
    )

    # 1. Manifest size & signature pre-flight (before any extraction)
    if (-not (Test-Path -LiteralPath $ManifestPath)) { return @{ Ok = $false; Code = 'ERR_MANIFEST_MISSING' } }
    $mInfo = Get-Item -LiteralPath $ManifestPath
    if ($mInfo.Length -le 0 -or $mInfo.Length -gt $MaxManifestBytes) { return @{ Ok = $false; Code = 'ERR_MANIFEST_OVERSIZED' } }

    try {
        $manifest = ([System.IO.File]::ReadAllText($ManifestPath, [Text.Encoding]::UTF8)) | ConvertFrom-Json
    } catch {
        return @{ Ok = $false; Code = 'ERR_MANIFEST_JSON' }
    }

    if ([string]$manifest.key_id -ne $PinnedKeyId) { return @{ Ok = $false; Code = 'ERR_KEY_ID_MISMATCH' } }
    if (-not (Invoke-Ed25519Verify -PubKeyPem $PinnedPubKeyPem -ManifestPath $ManifestPath -SigB64Path $SigPath -WorkDir $WorkDir)) {
        return @{ Ok = $false; Code = 'ERR_SIG_INVALID' }
    }

    # 2. Schema, channel, project, ABI, protocol, and archive ceiling checks
    if ([int]$manifest.schema_version -ne 1) { return @{ Ok = $false; Code = 'ERR_SCHEMA_VERSION' } }
    if ([string]$manifest.project -ne 'BUNICULT') { return @{ Ok = $false; Code = 'ERR_PROJECT_MISMATCH' } }
    if ([string]$manifest.channel -ne $ExpectedChannel) { return @{ Ok = $false; Code = 'ERR_CHANNEL_MISMATCH' } }
    if ([int]$manifest.ffi_abi_version -ne $ExpectedFfiAbi) { return @{ Ok = $false; Code = 'ERR_ABI_MISMATCH' } }
    if ([string]$manifest.protocol_version -ne $ExpectedProtocol) { return @{ Ok = $false; Code = 'ERR_PROTOCOL_MISMATCH' } }
    if ([long]$manifest.max_archive_bytes -le 0 -or [long]$manifest.max_archive_bytes -gt $HardMaxArchiveBytes) {
        return @{ Ok = $false; Code = 'ERR_ARCHIVE_CAP_EXCEEDED' }
    }

    if (-not (Test-Path -LiteralPath $ArchivePath)) { return @{ Ok = $false; Code = 'ERR_ARCHIVE_MISSING' } }
    $aInfo = Get-Item -LiteralPath $ArchivePath
    if ($aInfo.Length -gt [long]$manifest.max_archive_bytes -or $aInfo.Length -gt $HardMaxArchiveBytes) {
        return @{ Ok = $false; Code = 'ERR_ARCHIVE_OVERSIZED' }
    }
    if ($aInfo.Length -ne [long]$manifest.archive_size_bytes) { return @{ Ok = $false; Code = 'ERR_ARCHIVE_SIZE_MISMATCH' } }
    if ((Get-Sha256Hex $ArchivePath) -ne ([string]$manifest.archive_sha256).ToUpperInvariant()) {
        return @{ Ok = $false; Code = 'ERR_ARCHIVE_SHA256_MISMATCH' }
    }

    $manifestFiles = @($manifest.files)
    if ($manifestFiles.Count -eq 0 -or $manifestFiles.Count -gt $HardMaxFiles) {
        return @{ Ok = $false; Code = 'ERR_FILE_COUNT' }
    }
    $expectedMap = @{}
    foreach ($f in $manifestFiles) {
        $p = [string]$f.path
        if (-not (Test-SafeManifestPath $p)) { return @{ Ok = $false; Code = 'ERR_PATH_TRAVERSAL' } }
        if ($expectedMap.ContainsKey($p)) { return @{ Ok = $false; Code = 'ERR_DUPLICATE_PATH' } }
        $expectedMap[$p] = $f
    }

    # 3. Stage outside BepInEx/plugins with strict zip-slip, extra-file, and uncompressed cap checks
    $stageDir = Join-Path $WorkDir ("stage_" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $stageDir -Force | Out-Null
    $seen = @{}
    [long]$totalUncompressed = 0
    $zip = [System.IO.Compression.ZipFile]::OpenRead($ArchivePath)
    try {
        foreach ($entry in $zip.Entries) {
            if ($entry.FullName.EndsWith('/')) { continue }
            if (-not (Test-SafeManifestPath $entry.FullName)) {
                return @{ Ok = $false; Code = 'ERR_ZIP_SLIP' }
            }
            if (-not $expectedMap.ContainsKey($entry.FullName)) {
                return @{ Ok = $false; Code = 'ERR_UNEXPECTED_FILE' }
            }
            $totalUncompressed += $entry.Length
            if ($totalUncompressed -gt $HardMaxUncompressedBytes) {
                return @{ Ok = $false; Code = 'ERR_UNCOMPRESSED_OVERSIZED' }
            }
            $dest = Join-Path $stageDir ($entry.FullName.Replace('/', '\'))
            $fullStage = [System.IO.Path]::GetFullPath($stageDir)
            $fullDest = [System.IO.Path]::GetFullPath($dest)
            if (-not $fullDest.StartsWith($fullStage + '\', [StringComparison]::OrdinalIgnoreCase)) {
                return @{ Ok = $false; Code = 'ERR_ZIP_SLIP' }
            }
            New-Item -ItemType Directory -Path ([System.IO.Path]::GetDirectoryName($fullDest)) -Force | Out-Null
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $fullDest, $true)
            $exp = $expectedMap[$entry.FullName]
            if ((Get-Item -LiteralPath $fullDest).Length -ne [long]$exp.size_bytes) {
                return @{ Ok = $false; Code = 'ERR_FILE_SIZE_MISMATCH' }
            }
            if ((Get-Sha256Hex $fullDest) -ne ([string]$exp.sha256).ToUpperInvariant()) {
                return @{ Ok = $false; Code = 'ERR_FILE_SHA256_MISMATCH' }
            }
            $seen[$entry.FullName] = $true
        }
    } finally {
        $zip.Dispose()
    }

    foreach ($k in $expectedMap.Keys) {
        if (-not $seen.ContainsKey($k)) {
            return @{ Ok = $false; Code = 'ERR_MISSING_FILE' }
        }
    }

    # 4. Backup + atomic swap + post-install verify + rollback on failure
    $pluginDir = Join-Path $GameRoot 'BepInEx\plugins\MultiCult'
    $backupDir = Join-Path $WorkDir ("backup_" + [Guid]::NewGuid().ToString('N'))
    $hadExisting = Test-Path -LiteralPath $pluginDir
    if ($hadExisting) {
        Copy-Item -LiteralPath $pluginDir -Destination $backupDir -Recurse -Force
    }

    try {
        if ($hadExisting) { Remove-Item -LiteralPath $pluginDir -Recurse -Force }
        New-Item -ItemType Directory -Path $pluginDir -Force | Out-Null

        if ($SimulateSwapFailure) {
            # Write partial file then fault to simulate mid-swap interruption
            [System.IO.File]::WriteAllText((Join-Path $pluginDir 'MultiCult.dll'), 'PARTIAL_CORRUPT')
            throw [System.IO.IOException]::new('Simulated mid-swap I/O interruption')
        }

        Copy-Item -Path (Join-Path $stageDir 'BepInEx\plugins\MultiCult\*') -Destination $pluginDir -Recurse -Force

        # Post-install re-hash check
        foreach ($f in $manifestFiles) {
            $p = [string]$f.path
            if ($p.StartsWith('BepInEx/plugins/MultiCult/', [StringComparison]::Ordinal)) {
                $installed = Join-Path $GameRoot ($p.Replace('/', '\'))
                if ((Get-Sha256Hex $installed) -ne ([string]$f.sha256).ToUpperInvariant()) {
                    throw [System.Exception]::new("Post-install hash mismatch: $p")
                }
            }
        }

        $meta = @{
            build_id = [string]$manifest.build_id
            channel = [string]$manifest.channel
            manifest_sha256 = (Get-Sha256Hex $ManifestPath)
        } | ConvertTo-Json
        [System.IO.File]::WriteAllText((Join-Path $pluginDir 'installed-build.json'), $meta, [Text.Encoding]::UTF8)
        return @{ Ok = $true; Code = 'OK' }
    } catch {
        # Atomic rollback to exact pre-install backup
        if (Test-Path -LiteralPath $pluginDir) { Remove-Item -LiteralPath $pluginDir -Recurse -Force }
        if ($hadExisting -and (Test-Path -LiteralPath $backupDir)) {
            Copy-Item -LiteralPath $backupDir -Destination $pluginDir -Recurse -Force
        }
        return @{ Ok = $false; Code = 'ERR_SWAP_ROLLED_BACK' }
    }
}

function New-SignedFixture {
    param(
        [string]$CaseDir,
        [string]$PrivKeyPem,
        [hashtable]$FileContents,
        [hashtable]$ManifestOverrides = @{},
        [hashtable]$ExtraZipEntries = @{},
        [string[]]$OmitFromZip = @()
    )
    New-Item -ItemType Directory -Path $CaseDir -Force | Out-Null
    $zipPath = Join-Path $CaseDir 'bundle.zip'
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }

    $fileEntries = @()
    $zip = [System.IO.Compression.ZipFile]::Open($zipPath, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($kv in $FileContents.GetEnumerator()) {
            $rel = [string]$kv.Key
            $bytes = [Text.Encoding]::UTF8.GetBytes([string]$kv.Value)
            $tmp = Join-Path $CaseDir ("f_" + [Guid]::NewGuid().ToString('N'))
            [System.IO.File]::WriteAllBytes($tmp, $bytes)
            $sha = Get-Sha256Hex $tmp
            Remove-Item -LiteralPath $tmp -Force

            $fileEntries += [ordered]@{
                path = $rel
                size_bytes = $bytes.Length
                sha256 = $sha
            }

            if ($OmitFromZip -notcontains $rel) {
                $e = $zip.CreateEntry($rel)
                $s = $e.Open()
                $s.Write($bytes, 0, $bytes.Length)
                $s.Dispose()
            }
        }
        foreach ($kv in $ExtraZipEntries.GetEnumerator()) {
            $bytes = [Text.Encoding]::UTF8.GetBytes([string]$kv.Value)
            $e = $zip.CreateEntry([string]$kv.Key)
            $s = $e.Open()
            $s.Write($bytes, 0, $bytes.Length)
            $s.Dispose()
        }
    } finally {
        $zip.Dispose()
    }

    $zInfo = Get-Item -LiteralPath $zipPath
    $m = [ordered]@{
        schema_version = 1
        project = 'BUNICULT'
        channel = 'experimental'
        semver = '0.9.4-bunicult.2'
        build_id = '20261227-655e69a'
        plugin_guid = 'codebuni.cotl.multicult.dev'
        protocol_version = 'legacy-v0.9.4+mcp2-shadow-v1'
        ffi_abi_version = 1
        game_version = '1.5.26.1058'
        published_utc = '2026-12-27T19:40:00Z'
        archive_name = 'bundle.zip'
        archive_sha256 = (Get-Sha256Hex $zipPath)
        archive_size_bytes = $zInfo.Length
        max_archive_bytes = 33554432
        key_id = 'bunicult-rel-2026-01'
        files = $fileEntries
    }
    foreach ($kv in $ManifestOverrides.GetEnumerator()) {
        $m[$kv.Key] = $kv.Value
    }

    $manifestPath = Join-Path $CaseDir 'bunicult-release.json'
    $json = $m | ConvertTo-Json -Depth 6
    [System.IO.File]::WriteAllText($manifestPath, $json, [Text.UTF8Encoding]::new($false))

    $rawSig = Join-Path $CaseDir 'sig.bin'
    $sigPath = Join-Path $CaseDir 'bunicult-release.json.sig'
    $p = Start-Process -FilePath $OpenSsl -ArgumentList @('pkeyutl', '-sign', '-inkey', $PrivKeyPem, '-rawin', '-in', $manifestPath, '-out', $rawSig) -NoNewWindow -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw 'openssl Ed25519 sign failed' }
    $b64 = [Convert]::ToBase64String([System.IO.File]::ReadAllBytes($rawSig))
    [System.IO.File]::WriteAllText($sigPath, $b64, [Text.UTF8Encoding]::new($false))
    Remove-Item -LiteralPath $rawSig -Force

    return @{ Manifest = $manifestPath; Sig = $sigPath; Archive = $zipPath }
}

# === TEST RUNNER ===
$rootTmp = Join-Path ([System.IO.Path]::GetTempPath()) ("bunicult_mc010_qa_" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $rootTmp -Force | Out-Null
$passed = 0; $failed = 0

function Assert-Case([string]$Name, [bool]$Cond, [string]$Detail) {
    if ($Cond) {
        Write-Host "[PASS] $Name ($Detail)"
        $script:passed++
    } else {
        Write-Host "[FAIL] $Name ($Detail)"
        $script:failed++
    }
}

try {
    # Generate ephemeral Ed25519 keypair strictly inside %TEMP%
    $privPem = Join-Path $rootTmp 'ephemeral_ed25519_priv.pem'
    $pubPem = Join-Path $rootTmp 'ephemeral_ed25519_pub.pem'
    $p1 = Start-Process -FilePath $OpenSsl -ArgumentList @('genpkey', '-algorithm', 'ED25519', '-out', $privPem) -NoNewWindow -Wait -PassThru
    $p2 = Start-Process -FilePath $OpenSsl -ArgumentList @('pkey', '-in', $privPem, '-pubout', '-out', $pubPem) -NoNewWindow -Wait -PassThru
    if ($p1.ExitCode -ne 0 -or $p2.ExitCode -ne 0) { throw 'Ephemeral Ed25519 keygen failed' }

    # Set up disposable game root with prior install, config, and disposable save
    $gameRoot = Join-Path $rootTmp 'game_root'
    $pluginDir = Join-Path $gameRoot 'BepInEx\plugins\MultiCult'
    $cfgDir = Join-Path $gameRoot 'BepInEx\config'
    $saveDir = Join-Path $gameRoot 'saves'
    New-Item -ItemType Directory -Path $pluginDir, $cfgDir, $saveDir -Force | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $pluginDir 'MultiCult.dll'), 'PRIOR_V1_DLL')
    [System.IO.File]::WriteAllText((Join-Path $cfgDir 'codebuni.cotl.multicult.dev.cfg'), 'ShadowMode=true')
    [System.IO.File]::WriteAllText((Join-Path $saveDir 'slot_0.json'), '{"day":12,"cult":"Buni"}')
    $origDllHash = Get-Sha256Hex (Join-Path $pluginDir 'MultiCult.dll')
    $origCfgHash = Get-Sha256Hex (Join-Path $cfgDir 'codebuni.cotl.multicult.dev.cfg')
    $origSaveHash = Get-Sha256Hex (Join-Path $saveDir 'slot_0.json')

    $baseFiles = @{
        'BepInEx/plugins/MultiCult/MultiCult.dll' = 'NEW_V2_BUNICULT_DLL_PAYLOAD'
        'BepInEx/plugins/MultiCult/multicult_ffi.dll' = 'NEW_V2_FFI_DLL_PAYLOAD'
        'LICENSE' = 'MIT License'
    }

    # T1: Tampered payload (1-byte flip in archive after manifest signing)
    $t1 = New-SignedFixture -CaseDir (Join-Path $rootTmp 't1') -PrivKeyPem $privPem -FileContents $baseFiles
    $ab = [System.IO.File]::ReadAllBytes($t1.Archive)
    $ab[$ab.Length - 1] = $ab[$ab.Length - 1] -bxor 0x01
    [System.IO.File]::WriteAllBytes($t1.Archive, $ab)
    $r1 = Invoke-LocalReleaseInstall -ManifestPath $t1.Manifest -SigPath $t1.Sig -ArchivePath $t1.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    Assert-Case 'T1_tampered_payload_rejected' ((-not $r1.Ok) -and $r1.Code -eq 'ERR_ARCHIVE_SHA256_MISMATCH' -and (Get-Sha256Hex (Join-Path $pluginDir 'MultiCult.dll')) -eq $origDllHash) "code=$($r1.Code)"

    # T2: Invalid / missing / wrong-keyId signature
    $t2 = New-SignedFixture -CaseDir (Join-Path $rootTmp 't2') -PrivKeyPem $privPem -FileContents $baseFiles
    $r2a = Invoke-LocalReleaseInstall -ManifestPath $t2.Manifest -SigPath (Join-Path $rootTmp 't2\missing.sig') -ArchivePath $t2.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    $r2b = Invoke-LocalReleaseInstall -ManifestPath $t2.Manifest -SigPath $t2.Sig -ArchivePath $t2.Archive -PinnedKeyId 'wrong-key-id' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    $sb = [Convert]::FromBase64String(([System.IO.File]::ReadAllText($t2.Sig)).Trim())
    $sb[0] = $sb[0] -bxor 0x80
    [System.IO.File]::WriteAllText($t2.Sig, [Convert]::ToBase64String($sb))
    $r2c = Invoke-LocalReleaseInstall -ManifestPath $t2.Manifest -SigPath $t2.Sig -ArchivePath $t2.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    Assert-Case 'T2_invalid_missing_wrongkey_sig_rejected' ((-not $r2a.Ok) -and $r2a.Code -eq 'ERR_SIG_INVALID' -and (-not $r2b.Ok) -and $r2b.Code -eq 'ERR_KEY_ID_MISMATCH' -and (-not $r2c.Ok) -and $r2c.Code -eq 'ERR_SIG_INVALID') "codes=$($r2a.Code)/$($r2b.Code)/$($r2c.Code)"

    # T3: Channel / project / ABI / protocol mismatch
    $t3 = New-SignedFixture -CaseDir (Join-Path $rootTmp 't3') -PrivKeyPem $privPem -FileContents $baseFiles
    $r3a = Invoke-LocalReleaseInstall -ManifestPath $t3.Manifest -SigPath $t3.Sig -ArchivePath $t3.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'stable' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    $r3b = Invoke-LocalReleaseInstall -ManifestPath $t3.Manifest -SigPath $t3.Sig -ArchivePath $t3.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 2 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    $t3c = New-SignedFixture -CaseDir (Join-Path $rootTmp 't3c') -PrivKeyPem $privPem -FileContents $baseFiles -ManifestOverrides @{ project = 'OTHERMOD' }
    $r3c = Invoke-LocalReleaseInstall -ManifestPath $t3c.Manifest -SigPath $t3c.Sig -ArchivePath $t3c.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    Assert-Case 'T3_channel_abi_project_mismatch_fail_closed' ($r3a.Code -eq 'ERR_CHANNEL_MISMATCH' -and $r3b.Code -eq 'ERR_ABI_MISMATCH' -and $r3c.Code -eq 'ERR_PROJECT_MISMATCH') "codes=$($r3a.Code)/$($r3b.Code)/$($r3c.Code)"

    # T4: Missing file & unexpected extra file
    $t4a = New-SignedFixture -CaseDir (Join-Path $rootTmp 't4a') -PrivKeyPem $privPem -FileContents $baseFiles -OmitFromZip @('BepInEx/plugins/MultiCult/multicult_ffi.dll')
    $r4a = Invoke-LocalReleaseInstall -ManifestPath $t4a.Manifest -SigPath $t4a.Sig -ArchivePath $t4a.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    $t4b = New-SignedFixture -CaseDir (Join-Path $rootTmp 't4b') -PrivKeyPem $privPem -FileContents $baseFiles -ExtraZipEntries @{ 'BepInEx/plugins/MultiCult/unlisted.dll' = 'SNEAKY' }
    $r4b = Invoke-LocalReleaseInstall -ManifestPath $t4b.Manifest -SigPath $t4b.Sig -ArchivePath $t4b.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    Assert-Case 'T4_missing_and_unexpected_file_rejected' ($r4a.Code -eq 'ERR_MISSING_FILE' -and $r4b.Code -eq 'ERR_UNEXPECTED_FILE') "codes=$($r4a.Code)/$($r4b.Code)"

    # T5: Oversized manifest (> 64 KiB) & oversized archive cap (> 32 MiB)
    $bigManifest = Join-Path $rootTmp 'big_manifest.json'
    [System.IO.File]::WriteAllText($bigManifest, (' ' * 66000))
    $r5a = Invoke-LocalReleaseInstall -ManifestPath $bigManifest -SigPath $t3.Sig -ArchivePath $t3.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    $t5b = New-SignedFixture -CaseDir (Join-Path $rootTmp 't5b') -PrivKeyPem $privPem -FileContents $baseFiles -ManifestOverrides @{ max_archive_bytes = 33554433 }
    $r5b = Invoke-LocalReleaseInstall -ManifestPath $t5b.Manifest -SigPath $t5b.Sig -ArchivePath $t5b.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    Assert-Case 'T5_oversized_manifest_and_archive_cap_rejected' ($r5a.Code -eq 'ERR_MANIFEST_OVERSIZED' -and $r5b.Code -eq 'ERR_ARCHIVE_CAP_EXCEEDED') "codes=$($r5a.Code)/$($r5b.Code)"

    # T6: Path traversal / zip-slip (../, C:\, /etc/, \\server\share, NUL)
    $badPaths = @('../evil.dll', 'BepInEx/plugins/MultiCult/../../evil.dll', 'C:\Windows\evil.dll', '/etc/passwd', '\\server\share\x.dll', "BepInEx/plugins/MultiCult/a$([char]0)b.dll")
    $allBadBlocked = $true
    foreach ($bp in $badPaths) { if (Test-SafeManifestPath $bp) { $allBadBlocked = $false } }
    $t6 = New-SignedFixture -CaseDir (Join-Path $rootTmp 't6') -PrivKeyPem $privPem -FileContents $baseFiles -ExtraZipEntries @{ '../escape.dll' = 'EVIL' }
    $r6 = Invoke-LocalReleaseInstall -ManifestPath $t6.Manifest -SigPath $t6.Sig -ArchivePath $t6.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    Assert-Case 'T6_path_traversal_and_zip_slip_rejected' ($allBadBlocked -and $r6.Code -eq 'ERR_ZIP_SLIP') "badPathsBlocked=$allBadBlocked zipCode=$($r6.Code)"

    # T7: Untrusted origin / non-HTTPS / peer-supplied URL
    $uHttp = Test-ApprovedRemoteUrl 'http://github.com/RedInsomniac/BUNICULTCOTL/releases/latest' $false
    $uEvil = Test-ApprovedRemoteUrl 'https://api.github.com/repos/XDinka/cult_of_the_lamb_co-op_anything/releases' $false
    $uPeer = Test-ApprovedRemoteUrl 'https://github.com/RedInsomniac/BUNICULTCOTL/releases/download/v1/x.zip' $true
    $uGood = Test-ApprovedRemoteUrl 'https://github.com/RedInsomniac/BUNICULTCOTL/releases/download/v1/x.zip' $false
    Assert-Case 'T7_untrusted_origin_and_peer_url_rejected' ((-not $uHttp) -and (-not $uEvil) -and (-not $uPeer) -and $uGood) "http=$uHttp evil=$uEvil peer=$uPeer good=$uGood"

    # T8: Interrupted install & atomic rollback + config/save invariance
    $t8 = New-SignedFixture -CaseDir (Join-Path $rootTmp 't8') -PrivKeyPem $privPem -FileContents $baseFiles
    $r8 = Invoke-LocalReleaseInstall -ManifestPath $t8.Manifest -SigPath $t8.Sig -ArchivePath $t8.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp -SimulateSwapFailure
    $rbDllOk = (Get-Sha256Hex (Join-Path $pluginDir 'MultiCult.dll')) -eq $origDllHash
    $rbCfgOk = (Get-Sha256Hex (Join-Path $cfgDir 'codebuni.cotl.multicult.dev.cfg')) -eq $origCfgHash
    $rbSaveOk = (Get-Sha256Hex (Join-Path $saveDir 'slot_0.json')) -eq $origSaveHash
    Assert-Case 'T8_interrupted_swap_atomic_rollback_and_invariance' ($r8.Code -eq 'ERR_SWAP_ROLLED_BACK' -and $rbDllOk -and $rbCfgOk -and $rbSaveOk) "code=$($r8.Code) dll=$rbDllOk cfg=$rbCfgOk save=$rbSaveOk"

    # T0: Golden valid Ed25519-signed install + config/save invariance + installed-build.json
    $t0 = New-SignedFixture -CaseDir (Join-Path $rootTmp 't0') -PrivKeyPem $privPem -FileContents $baseFiles
    $r0 = Invoke-LocalReleaseInstall -ManifestPath $t0.Manifest -SigPath $t0.Sig -ArchivePath $t0.Archive -PinnedKeyId 'bunicult-rel-2026-01' -PinnedPubKeyPem $pubPem -ExpectedChannel 'experimental' -ExpectedFfiAbi 1 -ExpectedProtocol 'legacy-v0.9.4+mcp2-shadow-v1' -GameRoot $gameRoot -WorkDir $rootTmp
    $newDllOk = [System.IO.File]::ReadAllText((Join-Path $pluginDir 'MultiCult.dll')) -eq 'NEW_V2_BUNICULT_DLL_PAYLOAD'
    $metaOk = Test-Path -LiteralPath (Join-Path $pluginDir 'installed-build.json')
    $invOk = ((Get-Sha256Hex (Join-Path $cfgDir 'codebuni.cotl.multicult.dev.cfg')) -eq $origCfgHash) -and ((Get-Sha256Hex (Join-Path $saveDir 'slot_0.json')) -eq $origSaveHash)
    Assert-Case 'T0_golden_signed_install_and_invariance' ($r0.Ok -and $newDllOk -and $metaOk -and $invOk) "code=$($r0.Code) newDll=$newDllOk meta=$metaOk inv=$invOk"

    Write-Host "SUMMARY: $passed passed, $failed failed"
    if ($failed -gt 0) { exit 1 } else { exit 0 }
} finally {
    if (Test-Path -LiteralPath $rootTmp) {
        Remove-Item -LiteralPath $rootTmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}