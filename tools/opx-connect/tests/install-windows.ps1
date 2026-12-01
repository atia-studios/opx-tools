param([Parameter(Mandatory)][string]$Binary)
$ErrorActionPreference = 'Stop'
$dir = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString()); [IO.Directory]::CreateDirectory($dir) | Out-Null
$prior = $env:USERPROFILE; $env:USERPROFILE = $dir
try {
    $sha = (Get-FileHash -LiteralPath $Binary).Hash
    function Install-Test($hash,$code) {
        & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File installers/install.ps1 -Version 0.1.0 -Binary $Binary -Sha256 $hash -NoPath
        if ($LASTEXITCODE -ne $code) { throw "Unexpected install exit $LASTEXITCODE" }
    }
    Install-Test ('0'*64) 7; Install-Test $sha 0; Install-Test $sha 0
    $config = Join-Path $dir '.opx/config/connect.json'; $before = (Get-FileHash $config).Hash
    foreach ($i in 1..2) { & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File installers/uninstall.ps1; if ($LASTEXITCODE) { throw 'Uninstall failed.' } }
    if ((Test-Path (Join-Path $dir '.opx/bin/opx-connect.exe')) -or (Get-FileHash $config).Hash -ne $before) { throw 'Unexpected uninstall result.' }
    Install-Test $sha 0
    # Exercise the registry adapter against an in-memory stand-in, not HKCU.
    . ./installers/windows-common.ps1
    $fake = [pscustomobject]@{ Raw = '%SystemRoot%\\local;C:\\Other Tools' }; $original = $fake.Raw
    $fake | Add-Member ScriptMethod GetValue { param($name,$default,$options) $this.Raw }
    $fake | Add-Member ScriptMethod GetValueNames { @('Path') }
    $fake | Add-Member ScriptMethod GetValueKind { [Microsoft.Win32.RegistryValueKind]::ExpandString }
    $fake | Add-Member ScriptMethod SetValue { param($name,$value,$kind) $this.Raw = $value }
    $fake | Add-Member ScriptMethod Dispose {}
    Update-Path $true $fake; Update-Path $true $fake
    if ($fake.Raw -cne "$original;$bin") { throw 'PATH duplication or unrelated change.' }
    Update-Path $false $fake
    if ($fake.Raw -cne $original) { throw 'PATH not restored.' }
} finally { $env:USERPROFILE = $prior; Remove-Item -LiteralPath $dir -Force -Recurse }
