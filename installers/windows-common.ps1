$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Native Windows required.' }
$homeDir = $env:USERPROFILE
if ($homeDir -notmatch '^[A-Za-z]:\\' -or $homeDir -match '(^|[\\/])\.\.([\\/]|$)') { throw 'Expected an absolute local user profile.' }
$root = Join-Path $homeDir '.opx'; $bin = Join-Path $root 'bin'; $exe = Join-Path $bin 'opx-connect.exe'
$marker = Join-Path $bin '.opx-connect-path-owned'
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
function Assert-Safe($p, [bool]$directory) {
    try { $item = Get-Item -LiteralPath $p -Force -ErrorAction Stop } catch [System.Management.Automation.ItemNotFoundException] { return }
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $item.PSIsContainer -ne $directory) { throw "Unsafe path: $p" }
    $acl = Get-Acl -LiteralPath $p
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $me) { throw "Unexpected owner: $p" }
    foreach ($rule in $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])) {
        if ($rule.AccessControlType -eq 'Allow' -and $rule.IdentityReference.Value -notin @($me,'S-1-5-18','S-1-5-32-544')) { throw "Review access control: $p" }
    }
}
# The OS user profile is the trust anchor; never traverse an OPX reparse point.
if ((Get-Item -LiteralPath $homeDir -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Linked user profile not supported.' }
Assert-Safe $root $true; Assert-Safe $bin $true; Assert-Safe $exe $false; Assert-Safe $marker $false
function Matches-Bin($entry) { return [Environment]::ExpandEnvironmentVariables($entry.Trim('"')).TrimEnd('\') -ieq $bin }
function New-PrivateFile($path) {
    [IO.File]::Open($path,'CreateNew').Dispose()
    try {
        $acl = [Security.AccessControl.FileSecurity]::new()
        $acl.SetSecurityDescriptorSddlForm("O:${me}D:P(A;;FA;;;$me)(A;;FA;;;SY)(A;;FA;;;BA)")
        Set-Acl -LiteralPath $path -AclObject $acl
        Assert-Safe $path $false
    } catch { [IO.File]::Delete($path); throw }
}
function Copy-PrivateFile($srcPath,$destPath) {
    New-PrivateFile $destPath
    try {
        $inputFile = [IO.File]::OpenRead($srcPath)
        try { $outputFile = [IO.File]::OpenWrite($destPath); try { $inputFile.CopyTo($outputFile) } finally { $outputFile.Dispose() } } finally { $inputFile.Dispose() }
    } catch { [IO.File]::Delete($destPath); throw }
}
function Update-Path([bool]$add,$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment',$true)) {
    try {
        $raw = $key.GetValue('Path','',[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $kind = if ($key.GetValueNames() -contains 'Path') { $key.GetValueKind('Path') } else { [Microsoft.Win32.RegistryValueKind]::ExpandString }
        $entries = @($raw -split ';'); $matchesBin = @($entries | Where-Object { Matches-Bin $_ })
        if ($add -and !$matchesBin.Count) {
            Write-Host "Adding $bin to current-user PATH."
            $next = if ($raw) { "$raw;$bin" } else { $bin }
            $key.SetValue('Path',$next,$kind); if (!(Test-Path -LiteralPath $marker)) { New-PrivateFile $marker }
        } elseif (!$add -and (Test-Path -LiteralPath $marker)) {
            if ($matchesBin.Count -eq 1 -and $matchesBin[0] -ceq $bin) { $next = @($entries | Where-Object { $_ -cne $bin }) -join ';'; $key.SetValue('Path',$next,$kind) }
            [IO.File]::Delete($marker)
        }
    } finally { if ($key) { $key.Dispose() } }
}
