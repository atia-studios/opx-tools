param([Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,[Parameter(Mandatory)][string]$Binary,[Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$Sha256,[switch]$NoPath)
try {
    . "$PSScriptRoot/windows-common.ps1"
    $src = Get-Item -LiteralPath $Binary
    if ($src.PSIsContainer -or ($src.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Expected an ordinary binary.' }
    $stage = Join-Path $homeDir (([Guid]::NewGuid().ToString())+'.exe')
    Copy-PrivateFile $src.FullName $stage
    try {
        if ((Get-FileHash -LiteralPath $stage -Algorithm SHA256).Hash -ne $Sha256) { throw 'Binary SHA-256 mismatch.' }
        $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
        $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($stage))
        try {
            $reader.BaseStream.Position = 0x3c; $reader.BaseStream.Position = $reader.ReadUInt32()
            if ($reader.ReadUInt32() -ne 0x4550) { throw 'Not a Windows executable.' }
            $machine = $reader.ReadUInt16()
            if (!(($arch -eq 'ARM64' -and $machine -eq 0xaa64) -or ($arch -eq 'AMD64' -and $machine -eq 0x8664))) { throw 'Binary architecture mismatch.' }
        } finally { $reader.Dispose() }
        if ((& $stage --version) -ne "opx-connect $Version" -or $LASTEXITCODE) { throw 'Version check failed.' }
        & $stage init; if ($LASTEXITCODE) { throw 'Initialization failed; previous executable preserved.' }
        $slot = Join-Path $bin (([Guid]::NewGuid().ToString())+'.exe'); Copy-PrivateFile $stage $slot
        try { Assert-Safe $slot $false; if ([IO.File]::Exists($exe)) { [IO.File]::Replace($slot,$exe,[System.Management.Automation.Language.NullString]::Value) } else { [IO.File]::Move($slot,$exe) } } finally { [IO.File]::Delete($slot) }
        if ((& $exe --version) -ne "opx-connect $Version" -or $LASTEXITCODE) { throw 'Installed binary did not start.' }
    } finally { [IO.File]::Delete($stage) }
    try { if (!$NoPath) { Update-Path $true } } catch { Write-Warning 'Automatic PATH configuration failed. In PowerShell use: $env:Path += ";$env:USERPROFILE\.opx\bin"' }
    Write-Host "Installed $exe. Sign out and back in to refresh the user environment."
} catch { [Console]::Error.WriteLine($_.Exception.Message); exit 7 }
