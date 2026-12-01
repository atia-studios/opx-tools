try {
    . "$PSScriptRoot/windows-common.ps1"
    if (Test-Path -LiteralPath $exe) { [IO.File]::Delete($exe) }
    if ((Test-Path -LiteralPath $marker) -and !@(Get-ChildItem -LiteralPath $bin -Force | Where-Object FullName -ne $marker).Count) { Update-Path $false }
    Write-Host 'OPX Connect removed. Configuration preserved.'
} catch { [Console]::Error.WriteLine($_.Exception.Message); exit 7 }
