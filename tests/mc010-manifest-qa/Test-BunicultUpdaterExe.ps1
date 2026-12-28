$ErrorActionPreference = 'Stop'

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$exe = Join-Path $repoRoot 'crates\bunicult-updater\target\release\BUNICULTUpdater.exe'
$openssl = 'C:\Program Files\Git\mingw64\bin\openssl.exe'

if (-not (Test-Path $exe)) { throw "Missing BUNICULTUpdater.exe at $exe" }
if (-not (Test-Path $openssl)) { throw "Missing openssl.exe at $openssl" }

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$results = [System.Collections.Generic.List[object]]::new()
function Record-Result([string]$Name, [bool]$Passed, [string]$Detail) {
    $results.Add([pscustomobject]@{ Test = $Name; Pass = $Passed; Detail = $Detail })
    $tag = if ($Passed) { 'PASS' } else { 'FAIL' }
    Write-Output "[$tag] $Name - $Detail"
}

function Invoke-Updater([string[]]$ArgsList, [string]$StdinText = $null) {
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $exe
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.RedirectStandardInput = ($null -ne $StdinText)
    $psi.CreateNoWindow = $true
    $escaped = $ArgsList | ForEach-Object {
        if ($_ -match '[\s"]') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ }
    }
    $psi.Arguments = ($escaped -join ' ')
    $p = [System.Diagnostics.Process]::Start($psi)
    if ($null -ne $StdinText) {
        $p.StandardInput.Write($StdinText)
        $p.StandardInput.Close()
    }
    $stdout = $p.StandardOutput.ReadToEnd()
    $stderr = $p.StandardError.ReadToEnd()
    $p.WaitForExit()
    return [pscustomobject]@{
        ExitCode = $p.ExitCode
        StdOut   = $stdout
        StdErr   = $stderr
        Combined = ($stdout + "`n" + $stderr)
    }
}

function Get-Sha256Lower([string]$Path) {
    return (Get-FileHash -Path $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function New-FakeGameDir([string]$Root, [bool]$WithLegacyH = $true) {
    New-Item -ItemType Directory -Force -Path $Root | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $Root 'Cult Of The Lamb.exe'), 'FAKE-GAME-EXE')
    $bep = Join-Path $Root 'BepInEx'
    $plugins = Join-Path $bep 'plugins'
    $cfg = Join-Path $bep 'config'
    $saves = Join-Path $Root 'MockSaves'
    New-Item -ItemType Directory -Force -Path $plugins, $cfg, $saves | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $cfg 'codebuni.cotl.multicult.dev.cfg'), "MultiCult Shadow Mode = true`n")
    [System.IO.File]::WriteAllText((Join-Path $saves 'slot_0.json'), '{"cult":"BuniTest","day":42}')
    if ($WithLegacyH) {
        $legacy = Join-Path $plugins 'COTLMP'
        New-Item -ItemType Directory -Force -Path $legacy | Out-Null
        [System.IO.File]::WriteAllText((Join-Path $legacy 'COTLMP.dll'), 'LEGACY-H-DLL-BYTES-094')
    }
}

function New-ZipFromEntries([string]$ZipPath, [hashtable]$Entries) {
    if (Test-Path $ZipPath) { Remove-Item $ZipPath -Force }
    $fs = [System.IO.File]::Open($ZipPath, [System.IO.FileMode]::Create)
    try {
        $zip = [System.IO.Compression.ZipArchive]::new($fs, [System.IO.Compression.ZipArchiveMode]::Create)
        try {
            foreach ($k in $Entries.Keys) {
                $entry = $zip.CreateEntry($k)
                $s = $entry.Open()
                try {
                    $bytes = [System.Text.Encoding]::UTF8.GetBytes([string]$Entries[$k])
                    $s.Write($bytes, 0, $bytes.Length)
                } finally { $s.Dispose() }
            }
        } finally { $zip.Dispose() }
    } finally { $fs.Dispose() }
}

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("bunicult-exe-qa-" + [Guid]::NewGuid().ToString('N').Substring(0,8))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null

try {
    # Ephemeral Ed25519 test keypair via openssl (temp-only)
    $privPem = Join-Path $tmp 'test-ed25519-priv.pem'
    $pubDer  = Join-Path $tmp 'test-ed25519-pub.der'
    & $openssl genpkey -algorithm ED25519 -out $privPem 2>$null
    & $openssl pkey -in $privPem -pubout -outform DER -out $pubDer 2>$null
    $pubDerBytes = [System.IO.File]::ReadAllBytes($pubDer)
    $rawPub32 = $pubDerBytes[($pubDerBytes.Length - 32)..($pubDerBytes.Length - 1)]
    $pubB64 = [Convert]::ToBase64String($rawPub32)
    $testKeyId = 'TEST-FIXTURE-KEY-QA-01'
    $testKeySpec = "${testKeyId}:${pubB64}"

    function Sign-Manifest([string]$ManifestPath, [string]$SigPath) {
        $rawSig = "$SigPath.raw"
        & $openssl pkeyutl -sign -inkey $privPem -rawin -in $ManifestPath -out $rawSig 2>$null
        $sigB64 = [Convert]::ToBase64String([System.IO.File]::ReadAllBytes($rawSig))
        [System.IO.File]::WriteAllText($SigPath, $sigB64, [System.Text.UTF8Encoding]::new($false))
        Remove-Item $rawSig -Force
    }

    function Build-SignedBundle([string]$Dir, [string]$Semver, [string]$BuildId, [string]$Channel = 'experimental', [string]$Project = 'BUNICULT', [int]$Abi = 1, [string]$KeyId = $testKeyId, [hashtable]$ExtraZipEntries = $null) {
        New-Item -ItemType Directory -Force -Path $Dir | Out-Null
        $entries = @{
            'BepInEx/plugins/MultiCult/MultiCult.dll'        = "BUNICULT-DLL-$Semver-$BuildId"
            'BepInEx/plugins/MultiCult/MultiCult.Bridge.dll' = "BUNICULT-BRIDGE-$Semver-$BuildId"
            'BepInEx/plugins/MultiCult/multicult_ffi.dll'    = "BUNICULT-FFI-$Semver-$BuildId"
            'LICENSE'                                        = 'MIT License - XDinka/cult_of_the_lamb_co-op_anything + BUNICULT'
        }
        $zipEntries = @{}
        foreach ($k in $entries.Keys) { $zipEntries[$k] = $entries[$k] }
        if ($null -ne $ExtraZipEntries) {
            foreach ($k in $ExtraZipEntries.Keys) { $zipEntries[$k] = $ExtraZipEntries[$k] }
        }
        $zipName = "BUNICULT-$Semver-$BuildId.zip"
        $zipPath = Join-Path $Dir $zipName
        New-ZipFromEntries -ZipPath $zipPath -Entries $zipEntries
        $zipBytes = [System.IO.File]::ReadAllBytes($zipPath)
        $zipSha = Get-Sha256Lower $zipPath
        $filesList = @()
        foreach ($k in ($entries.Keys | Sort-Object)) {
            $b = [System.Text.Encoding]::UTF8.GetBytes($entries[$k])
            $sha = ([System.BitConverter]::ToString([System.Security.Cryptography.SHA256]::Create().ComputeHash($b)) -replace '-', '').ToLowerInvariant()
            $filesList += [ordered]@{ path = $k; size_bytes = $b.Length; sha256 = $sha }
        }
        $manifestObj = [ordered]@{
            schema_version     = 1
            project            = $Project
            channel            = $Channel
            semver             = $Semver
            build_id           = $BuildId
            plugin_guid        = 'codebuni.cotl.multicult.dev'
            protocol_version   = 'mcp2-draft-1'
            ffi_abi_version    = $Abi
            game_version       = '1.5.26.1058'
            published_utc      = '2026-12-28T01:00:00Z'
            archive_name       = $zipName
            archive_sha256     = $zipSha
            archive_size_bytes = $zipBytes.Length
            max_archive_bytes  = 33554432
            key_id             = $KeyId
            files              = $filesList
        }
        $manifestPath = Join-Path $Dir 'bunicult-release.json'
        $sigPath = Join-Path $Dir 'bunicult-release.json.sig'
        $json = $manifestObj | ConvertTo-Json -Depth 6
        [System.IO.File]::WriteAllText($manifestPath, $json, [System.Text.UTF8Encoding]::new($false))
        Sign-Manifest -ManifestPath $manifestPath -SigPath $sigPath
        return [pscustomobject]@{ Manifest = $manifestPath; Sig = $sigPath; Archive = $zipPath; ArchiveName = $zipName }
    }

    # E01: Binary PE x64 + zero embedded secrets/upstream URLs + --token CLI arg refused
    $exeBytes = [System.IO.File]::ReadAllBytes($exe)
    $peOffset = [BitConverter]::ToInt32($exeBytes, 0x3C)
    $machine = [BitConverter]::ToUInt16($exeBytes, $peOffset + 4)
    $ascii = [System.Text.Encoding]::ASCII.GetString($exeBytes)
    $badHits = @()
    foreach ($pat in @('api.github.com/repos/XDinka', 'CotlCoopInstaller', 'ghp_', 'github_pat_', 'BEGIN PRIVATE KEY')) {
        if ($ascii.Contains($pat)) { $badHits += $pat }
    }
    $tokArg = Invoke-Updater @('auth', 'status', '--token', 'ghp_should_never_be_accepted')
    $e01Ok = ($machine -eq 0x8664) -and ($badHits.Count -eq 0) -and ($tokArg.ExitCode -ne 0)
    $exeSha = (Get-FileHash $exe -Algorithm SHA256).Hash
    Record-Result 'E01_BinarySanity' $e01Ok ("PE=0x{0:X4} size={1} sha256={2} badHits={3} cliTokenRefused={4}" -f $machine, $exeBytes.Length, $exeSha.Substring(0,12), $badHits.Count, ($tokArg.ExitCode -ne 0))

    # E02: Steam discovery (stale drive, canonical dedup, distinct installs fail-closed requiring --game-dir, zero-root fail-closed)
    $steamRoot = Join-Path $tmp 'SteamFixture'
    $libA = Join-Path $tmp 'SteamLibA'
    $libB = Join-Path $tmp 'SteamLibB'
    $gameA = Join-Path $libA 'steamapps\common\Cult of the Lamb'
    $gameB = Join-Path $libB 'steamapps\common\Cult of the Lamb'
    New-FakeGameDir $gameA $true
    New-FakeGameDir $gameB $true
    New-Item -ItemType Directory -Force -Path (Join-Path $steamRoot 'steamapps') | Out-Null

    $vdfDedup = Join-Path $tmp 'libraryfolders_dedup.vdf'
    $libAEsc = ($libA -replace '\\', '\\')
    $libAUpperEsc = (($libA.ToUpperInvariant()) -replace '\\', '\\') + '\\'
    [System.IO.File]::WriteAllText($vdfDedup, @"
"libraryfolders"
{
    "0" { "path" "Z:\\NonExistentStaleDrive\\SteamLib" }
    "1" { "path" "$libAEsc" }
    "2" { "path" "$libAUpperEsc" }
}
"@)
    $rDedup = Invoke-Updater @('discover', '--steam-root', $steamRoot, '--library-vdf', $vdfDedup)
    $dedupCount = ([regex]::Matches($rDedup.StdOut, 'Cult of the Lamb')).Count

    $vdfMulti = Join-Path $tmp 'libraryfolders_multi.vdf'
    $libBEsc = ($libB -replace '\\', '\\')
    [System.IO.File]::WriteAllText($vdfMulti, @"
"libraryfolders"
{
    "0" { "path" "Z:\\NonExistentStaleDrive\\SteamLib" }
    "1" { "path" "$libAEsc" }
    "2" { "path" "$libBEsc" }
}
"@)
    $bValid = Build-SignedBundle (Join-Path $tmp 'bundle_v1') '0.9.4.2' 'qa-v1'
    $rMultiDisc = Invoke-Updater @('discover', '--steam-root', $steamRoot, '--library-vdf', $vdfMulti)
    $multiListed = ([regex]::Matches($rMultiDisc.StdOut, 'Cult of the Lamb')).Count
    $rMultiInst = Invoke-Updater @('install', '--steam-root', $steamRoot, '--library-vdf', $vdfMulti, '--manifest', $bValid.Manifest, '--test-pubkey', $testKeySpec, '--yes')

    $vdfEmpty = Join-Path $tmp 'libraryfolders_empty.vdf'
    [System.IO.File]::WriteAllText($vdfEmpty, '"libraryfolders" { "0" { "path" "Z:\\Nope" } }')
    $rEmpty = Invoke-Updater @('discover', '--steam-root', (Join-Path $tmp 'EmptySteam'), '--library-vdf', $vdfEmpty)

    $e02Ok = ($rDedup.ExitCode -eq 0) -and ($dedupCount -eq 1) -and ($multiListed -eq 2) -and ($rMultiDisc.Combined -match 'ERR_MULTIPLE_INSTALLS') -and ($rMultiInst.ExitCode -ne 0) -and ($rEmpty.ExitCode -ne 0)
    Record-Result 'E02_SteamDiscovery' $e02Ok ("dedupExit=$($rDedup.ExitCode) dedupHits=$dedupCount multiListed=$multiListed multiErrFlag=$($rMultiDisc.Combined -match 'ERR_MULTIPLE_INSTALLS') multiInstRefused=$($rMultiInst.ExitCode -ne 0) zeroRootFail=$($rEmpty.ExitCode -ne 0)")

    # E03: Golden H -> BUNICULT upgrade + auth guard + verify + idempotence + config/save invariance
    $gameGolden = Join-Path $tmp 'GameGolden'
    New-FakeGameDir $gameGolden $true
    $cfgPath = Join-Path $gameGolden 'BepInEx\config\codebuni.cotl.multicult.dev.cfg'
    $savePath = Join-Path $gameGolden 'MockSaves\slot_0.json'
    $cfgSha0 = Get-Sha256Lower $cfgPath
    $saveSha0 = Get-Sha256Lower $savePath

    $rCheck0 = Invoke-Updater @('check', '--game-dir', $gameGolden, '--manifest', $bValid.Manifest, '--test-pubkey', $testKeySpec)
    $rNoYes  = Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bValid.Manifest, '--test-pubkey', $testKeySpec)
    $rInst1  = Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bValid.Manifest, '--test-pubkey', $testKeySpec, '--yes')
    $rVerify = Invoke-Updater @('verify', '--game-dir', $gameGolden)
    $rIdemp  = Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bValid.Manifest, '--test-pubkey', $testKeySpec, '--yes')

    $cfgSha1 = Get-Sha256Lower $cfgPath
    $saveSha1 = Get-Sha256Lower $savePath
    $legacyGone = -not (Test-Path (Join-Path $gameGolden 'BepInEx\plugins\COTLMP\COTLMP.dll'))
    $e03Ok = ($rCheck0.ExitCode -eq 0) -and ($rNoYes.ExitCode -ne 0) -and ($rInst1.ExitCode -eq 0) -and ($rVerify.ExitCode -eq 0) -and ($rVerify.StdOut -match 'VERIFY_OK') -and ($rIdemp.ExitCode -eq 0) -and ($cfgSha0 -eq $cfgSha1) -and ($saveSha0 -eq $saveSha1) -and $legacyGone
    Record-Result 'E03_GoldenUpgradeIdempotent' $e03Ok ("check=$($rCheck0.ExitCode) noYesRefused=$($rNoYes.ExitCode -ne 0) inst=$($rInst1.ExitCode) verify=$($rVerify.ExitCode) idemp=$($rIdemp.ExitCode) cfg/saveInv=$($cfgSha0 -eq $cfgSha1 -and $saveSha0 -eq $saveSha1) legacyCleaned=$legacyGone")

    # E04: Closed-game guard
    $bV2 = Build-SignedBundle (Join-Path $tmp 'bundle_v2') '0.9.4.3' 'qa-v2'
    $dllBefore = Get-Sha256Lower (Join-Path $gameGolden 'BepInEx\plugins\MultiCult\MultiCult.dll')
    $rRunning = Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bV2.Manifest, '--test-pubkey', $testKeySpec, '--yes', '--simulate-game-running')
    $dllAfter = Get-Sha256Lower (Join-Path $gameGolden 'BepInEx\plugins\MultiCult\MultiCult.dll')
    $e04Ok = ($rRunning.ExitCode -ne 0) -and ($dllBefore -eq $dllAfter)
    Record-Result 'E04_ClosedGameGuard' $e04Ok ("exit=$($rRunning.ExitCode) dllUnchanged=$($dllBefore -eq $dllAfter)")

    # E05: Tamper & mismatch negative matrix
    $negChecks = @()
    $bTamperZip = Build-SignedBundle (Join-Path $tmp 'neg_tamper_zip') '0.9.4.3' 'neg-zip'
    $zb = [System.IO.File]::ReadAllBytes($bTamperZip.Archive)
    $zb[0] = $zb[0] -bxor 0xFF
    [System.IO.File]::WriteAllBytes($bTamperZip.Archive, $zb)
    $negChecks += ('tamperZip=' + ((Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bTamperZip.Manifest, '--test-pubkey', $testKeySpec, '--yes')).ExitCode -ne 0))

    $bBadSig = Build-SignedBundle (Join-Path $tmp 'neg_bad_sig') '0.9.4.3' 'neg-sig'
    [System.IO.File]::WriteAllText($bBadSig.Sig, ([Convert]::ToBase64String([byte[]](1..64))))
    $negChecks += ('badSig=' + ((Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bBadSig.Manifest, '--test-pubkey', $testKeySpec, '--yes')).ExitCode -ne 0))

    $bNoSig = Build-SignedBundle (Join-Path $tmp 'neg_no_sig') '0.9.4.3' 'neg-nosig'
    Remove-Item $bNoSig.Sig -Force
    $negChecks += ('noSig=' + ((Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bNoSig.Manifest, '--test-pubkey', $testKeySpec, '--yes')).ExitCode -ne 0))

    $bWrongKey = Build-SignedBundle (Join-Path $tmp 'neg_wrong_key') '0.9.4.3' 'neg-key' -KeyId 'UNKNOWN-KEY-99'
    $negChecks += ('wrongKey=' + ((Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bWrongKey.Manifest, '--test-pubkey', $testKeySpec, '--yes')).ExitCode -ne 0))

    $negChecks += ('chanMismatch=' + ((Invoke-Updater @('install', '--game-dir', $gameGolden, '--channel', 'stable', '--manifest', $bV2.Manifest, '--test-pubkey', $testKeySpec, '--yes')).ExitCode -ne 0))

    $bBadAbi = Build-SignedBundle (Join-Path $tmp 'neg_bad_abi') '0.9.4.3' 'neg-abi' -Abi 99
    $negChecks += ('abiMismatch=' + ((Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bBadAbi.Manifest, '--test-pubkey', $testKeySpec, '--yes')).ExitCode -ne 0))

    $bBadProj = Build-SignedBundle (Join-Path $tmp 'neg_bad_proj') '0.9.4.3' 'neg-proj' -Project 'NOTBUNICULT'
    $negChecks += ('projMismatch=' + ((Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bBadProj.Manifest, '--test-pubkey', $testKeySpec, '--yes')).ExitCode -ne 0))

    $bSlip = Build-SignedBundle (Join-Path $tmp 'neg_zipslip') '0.9.4.3' 'neg-slip' -ExtraZipEntries @{ '../evil.dll' = 'EVIL' }
    $negChecks += ('zipSlip=' + ((Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bSlip.Manifest, '--test-pubkey', $testKeySpec, '--yes')).ExitCode -ne 0))

    $bExtra = Build-SignedBundle (Join-Path $tmp 'neg_extra') '0.9.4.3' 'neg-extra' -ExtraZipEntries @{ 'BepInEx/plugins/MultiCult/unexpected.dll' = 'EXTRA' }
    $negChecks += ('extraFile=' + ((Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bExtra.Manifest, '--test-pubkey', $testKeySpec, '--yes')).ExitCode -ne 0))

    $dllAfterNeg = Get-Sha256Lower (Join-Path $gameGolden 'BepInEx\plugins\MultiCult\MultiCult.dll')
    $allNegTrue = ($negChecks | Where-Object { $_ -notlike '*=True' }).Count -eq 0
    $e05Ok = $allNegTrue -and ($dllBefore -eq $dllAfterNeg)
    Record-Result 'E05_TamperMismatchFailClosed' $e05Ok (($negChecks -join ' ') + " dllInv=$($dllBefore -eq $dllAfterNeg)")

    # E06: Mid-swap fault auto-rollback + explicit rollback to legacy H on fresh H->v1 dir
    $rFault = Invoke-Updater @('install', '--game-dir', $gameGolden, '--manifest', $bV2.Manifest, '--test-pubkey', $testKeySpec, '--yes', '--simulate-swap-fault')
    $dllAfterFault = Get-Sha256Lower (Join-Path $gameGolden 'BepInEx\plugins\MultiCult\MultiCult.dll')

    $gameRb = Join-Path $tmp 'GameRollback'
    New-FakeGameDir $gameRb $true
    $rbCfgSha0 = Get-Sha256Lower (Join-Path $gameRb 'BepInEx\config\codebuni.cotl.multicult.dev.cfg')
    $rbSaveSha0 = Get-Sha256Lower (Join-Path $gameRb 'MockSaves\slot_0.json')
    $rbHSha0 = Get-Sha256Lower (Join-Path $gameRb 'BepInEx\plugins\COTLMP\COTLMP.dll')
    $rRbInst  = Invoke-Updater @('install', '--game-dir', $gameRb, '--manifest', $bValid.Manifest, '--test-pubkey', $testKeySpec, '--yes')
    $rRbNoYes = Invoke-Updater @('rollback', '--game-dir', $gameRb)
    $rRbYes   = Invoke-Updater @('rollback', '--game-dir', $gameRb, '--yes')
    $legacyPath = Join-Path $gameRb 'BepInEx\plugins\COTLMP\COTLMP.dll'
    $legacyRestored = (Test-Path $legacyPath) -and ((Get-Sha256Lower $legacyPath) -eq $rbHSha0)
    $rbCfgInv = (Get-Sha256Lower (Join-Path $gameRb 'BepInEx\config\codebuni.cotl.multicult.dev.cfg')) -eq $rbCfgSha0
    $rbSaveInv = (Get-Sha256Lower (Join-Path $gameRb 'MockSaves\slot_0.json')) -eq $rbSaveSha0
    $e06Ok = ($rFault.ExitCode -ne 0) -and ($dllBefore -eq $dllAfterFault) -and ($rRbInst.ExitCode -eq 0) -and ($rRbNoYes.ExitCode -ne 0) -and ($rRbYes.ExitCode -eq 0) -and $legacyRestored -and $rbCfgInv -and $rbSaveInv
    Record-Result 'E06_SwapFaultAndRollback' $e06Ok ("faultExit=$($rFault.ExitCode) autoRbInv=$($dllBefore -eq $dllAfterFault) rbNoYesRefused=$($rRbNoYes.ExitCode -ne 0) rbYes=$($rRbYes.ExitCode) legacyShaRestored=$legacyRestored cfg/saveInv=$($rbCfgInv -and $rbSaveInv)")

    # E07: Strict anti-downgrade (non-bypassable even with --force) + local rollback preserved
    $gameDg = Join-Path $tmp 'GameDg'
    New-FakeGameDir $gameDg $true
    $bNew = Build-SignedBundle (Join-Path $tmp 'bundle_dg_new') '0.9.5' 'qa-dg-new'
    $bOld = Build-SignedBundle (Join-Path $tmp 'bundle_dg_old') '0.9.4' 'qa-dg-old'
    $rDgUp = Invoke-Updater @('install', '--game-dir', $gameDg, '--manifest', $bNew.Manifest, '--sig', $bNew.Sig, '--archive', $bNew.Archive, '--test-pubkey', $testKeySpec, '--yes')
    $dgDllBefore = Get-Sha256Lower (Join-Path $gameDg 'BepInEx\plugins\MultiCult\MultiCult.dll')
    $rDgBlk1 = Invoke-Updater @('install', '--game-dir', $gameDg, '--manifest', $bOld.Manifest, '--sig', $bOld.Sig, '--archive', $bOld.Archive, '--test-pubkey', $testKeySpec, '--yes')
    $rDgBlk2 = Invoke-Updater @('install', '--game-dir', $gameDg, '--manifest', $bOld.Manifest, '--sig', $bOld.Sig, '--archive', $bOld.Archive, '--test-pubkey', $testKeySpec, '--yes', '--force')
    $dgDllAfter = Get-Sha256Lower (Join-Path $gameDg 'BepInEx\plugins\MultiCult\MultiCult.dll')
    $rDgRb = Invoke-Updater @('rollback', '--game-dir', $gameDg, '--yes')
    $e07Ok = ($rDgUp.ExitCode -eq 0) -and ($rDgBlk1.ExitCode -ne 0) -and ($rDgBlk1.Combined -match 'ERR_DOWNGRADE_BLOCKED') -and ($rDgBlk2.ExitCode -ne 0) -and ($rDgBlk2.Combined -match 'ERR_DOWNGRADE_BLOCKED') -and ($dgDllBefore -eq $dgDllAfter) -and ($rDgRb.ExitCode -eq 0)
    Record-Result 'E07_AntiDowngradeAndRollback' $e07Ok ("up=$($rDgUp.ExitCode) blk=$($rDgBlk1.Combined -match 'ERR_DOWNGRADE_BLOCKED') forceBlk=$($rDgBlk2.Combined -match 'ERR_DOWNGRADE_BLOCKED') dllInv=$($dgDllBefore -eq $dgDllAfter) rb=$($rDgRb.ExitCode)")

    # E08: Local loopback raw TcpListener mock PUBLIC unauthenticated GitHub Releases REST server (per 20:14 ET directive)

    $bGh = Build-SignedBundle (Join-Path $tmp 'bundle_gh') '0.9.4.4' 'qa-gh1'
    $gameGh = Join-Path $tmp 'GameGh'
    New-FakeGameDir $gameGh $true

    $tcpListener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $tcpListener.Start()
    $port = $tcpListener.LocalEndpoint.Port
    $baseUrl = "http://127.0.0.1:$port"

    $rs = [runspacefactory]::CreateRunspace()
    $rs.Open()
    $ps = [powershell]::Create()
    $ps.Runspace = $rs
    $null = $ps.AddScript({
        param($Listener, $Prefix, $ExpectedToken, $ManifestPath, $SigPath, $ZipPath, $ArchiveName)
        function Send-Http($Stream, [string]$StatusLine, [string]$ExtraHeaders, [byte[]]$Body) {
            $hdr = "HTTP/1.1 $StatusLine`r`nContent-Length: $($Body.Length)`r`nConnection: close`r`n$ExtraHeaders`r`n"
            $hb = [Text.Encoding]::ASCII.GetBytes($hdr)
            $Stream.Write($hb, 0, $hb.Length)
            if ($Body.Length -gt 0) { $Stream.Write($Body, 0, $Body.Length) }
            $Stream.Flush()
        }
        try {
            $handled = 0
            while ($handled -lt 40) {
                $client = $Listener.AcceptTcpClient()
                $handled++
                try {
                    $s = $client.GetStream()
                    $buf = New-Object byte[] 8192
                    $n = $s.Read($buf, 0, $buf.Length)
                    if ($n -le 0) { continue }
                    $reqTxt = [Text.Encoding]::ASCII.GetString($buf, 0, $n)
                    $firstLine = ($reqTxt -split "`r`n")[0]
                    $rawPath = ($firstLine -split ' ')[1]
                    $path = ($rawPath -split '\?')[0]
                    if ($path -eq '/stop') {
                        Send-Http $s '200 OK' '' ([byte[]]@())
                        break
                    }
                    if ($reqTxt -match '(?im)^(Authorization|Cookie):') {
                        Send-Http $s '400 Bad Request' '' ([Text.Encoding]::UTF8.GetBytes('{"message":"Unexpected Authorization header on public route"}'))
                        continue
                    }
                    if ($path.StartsWith('/mode-429/')) {
                        Send-Http $s '429 Too Many Requests' '' ([Text.Encoding]::UTF8.GetBytes('{"message":"Rate limited"}'))
                        continue
                    }
                    if ($path.StartsWith('/mode-403/')) {
                        Send-Http $s '403 Forbidden' "X-RateLimit-Remaining: 0`r`n" ([Text.Encoding]::UTF8.GetBytes('{"message":"API rate limit exceeded"}'))
                        continue
                    }
                    if ($path.StartsWith('/mode-redir/')) {
                        Send-Http $s '302 Found' "Location: https://evil.example/payload.zip`r`n" ([byte[]]@())
                        continue
                    }
                    if ($path -eq '/ok/repos/RedInsomniac/BUNICULTCOTL/releases') {
                        $mLen = (Get-Item $ManifestPath).Length
                        $sLen = (Get-Item $SigPath).Length
                        $zLen = (Get-Item $ZipPath).Length
                        $json = "[" + (@{ tag_name = 'v0.9.4.4-exp'; prerelease = $true; draft = $false; assets = @(@{ name = 'bunicult-release.json'; url = "$Prefix/ok/assets/manifest"; size = $mLen }, @{ name = 'bunicult-release.json.sig'; url = "$Prefix/ok/assets/sig"; size = $sLen }, @{ name = $ArchiveName; url = "$Prefix/ok/assets/zip"; size = $zLen }) } | ConvertTo-Json -Depth 5 -Compress) + "]"
                        Send-Http $s '200 OK' "Content-Type: application/json`r`n" ([Text.Encoding]::UTF8.GetBytes($json))
                        continue
                    }
                    if ($path -eq '/ok/assets/manifest') {
                        Send-Http $s '200 OK' '' ([IO.File]::ReadAllBytes($ManifestPath)); continue
                    }
                    if ($path -eq '/ok/assets/sig') {
                        Send-Http $s '200 OK' '' ([IO.File]::ReadAllBytes($SigPath)); continue
                    }
                    if ($path -eq '/ok/assets/zip') {
                        Send-Http $s '200 OK' '' ([IO.File]::ReadAllBytes($ZipPath)); continue
                    }
                    Send-Http $s '404 Not Found' '' ([byte[]]@())
                } finally { $client.Close() }
            }
        } finally {
            $Listener.Stop()
        }
    }).AddArgument($tcpListener).AddArgument($baseUrl).AddArgument($sentinel).AddArgument($bGh.Manifest).AddArgument($bGh.Sig).AddArgument($bGh.Archive).AddArgument($bGh.ArchiveName)

    $handle = $ps.BeginInvoke()
    try {
        
        $r429 = Invoke-Updater @('check', '--github', '--github-api-base', "$baseUrl/mode-429", '--allow-loopback-test-http', '--game-dir', $gameGh, '--test-pubkey', $testKeySpec)
        $r403 = Invoke-Updater @('check', '--github', '--github-api-base', "$baseUrl/mode-403", '--allow-loopback-test-http', '--game-dir', $gameGh, '--test-pubkey', $testKeySpec)
        $rRedir = Invoke-Updater @('check', '--github', '--github-api-base', "$baseUrl/mode-redir", '--allow-loopback-test-http', '--game-dir', $gameGh, '--test-pubkey', $testKeySpec)
        $rOffline = Invoke-Updater @('check', '--github', '--github-api-base', 'http://127.0.0.1:1', '--allow-loopback-test-http', '--game-dir', $gameGh, '--test-pubkey', $testKeySpec)
        $rGhCheck = Invoke-Updater @('check', '--github', '--github-api-base', "$baseUrl/ok", '--allow-loopback-test-http', '--game-dir', $gameGh, '--test-pubkey', $testKeySpec)
        $rGhInst  = Invoke-Updater @('install', '--github', '--github-api-base', "$baseUrl/ok", '--allow-loopback-test-http', '--game-dir', $gameGh, '--test-pubkey', $testKeySpec, '--yes')
        $rGhVer   = Invoke-Updater @('verify', '--game-dir', $gameGh)

        $e08Ok = ($r429.ExitCode -ne 0) -and ($r429.Combined -match 'ERR_RATE_LIMITED') -and ($r403.ExitCode -ne 0) -and ($r403.Combined -match 'ERR_RATE_LIMITED_OR_FORBIDDEN') -and ($rRedir.ExitCode -ne 0) -and ($rRedir.Combined -match 'ERR_UNTRUSTED_ORIGIN') -and ($rOffline.ExitCode -ne 0) -and ($rGhCheck.ExitCode -eq 0) -and ($rGhInst.ExitCode -eq 0) -and ($rGhVer.ExitCode -eq 0) -and ($rGhVer.StdOut -match 'VERIFY_OK')
        Record-Result 'E08_PublicUnauthGitHubRest' $e08Ok ("noAuthHdr=True 429=$($r429.Combined -match 'ERR_RATE_LIMITED') 403=$($r403.Combined -match 'ERR_RATE_LIMITED_OR_FORBIDDEN') redir=$($rRedir.Combined -match 'ERR_UNTRUSTED_ORIGIN') offline=$($rOffline.ExitCode -ne 0) check=$($rGhCheck.ExitCode) inst=$($rGhInst.ExitCode) verify=$($rGhVer.ExitCode)")
    } finally {
        try {
            $c = [System.Net.Sockets.TcpClient]::new('127.0.0.1', $port)
            $b = [Text.Encoding]::ASCII.GetBytes("GET /stop HTTP/1.1`r`nHost: 127.0.0.1`r`n`r`n")
            $c.GetStream().Write($b, 0, $b.Length); $c.Close()
        } catch {}
        try { $ps.EndInvoke($handle) | Out-Null } catch {}
        $ps.Dispose()
        $rs.Close()
        $rs.Dispose()
    }

    $passed = ($results | Where-Object { $_.Pass }).Count
    $total = $results.Count
    Write-Output "SUMMARY: $passed/$total PASS"
    if ($passed -ne $total) { exit 1 }
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $tmp
}












