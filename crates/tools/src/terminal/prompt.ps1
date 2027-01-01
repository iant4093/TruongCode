# Run only in this interactive child, after its normal profile has loaded.
# Retain the existing prompt and line editor. Emit only OSC 133 boundaries
# and the previous command's status. No command lines are sent to the UI.
if ($ExecutionContext.SessionState.LanguageMode -eq 'FullLanguage' -and
    (Microsoft.PowerShell.Management\Test-Path Function:\prompt) -and
    !(Microsoft.PowerShell.Management\Test-Path Variable:\global:__TruongCodeOriginalPrompt)) {
    $global:__TruongCodeOriginalPrompt = $function:prompt
    $global:__TruongCodeExecuting = $false
    function global:prompt {
        $succeeded = $?
        Microsoft.PowerShell.Core\Set-StrictMode -Off
        $osc = [string][char]27 + ']133;'
        $end = [char]7
        if ($global:__TruongCodeExecuting) {
            $global:__TruongCodeExecuting = $false
            $code = 0
            if (!$succeeded) {
                # A PowerShell error may leave an unrelated native exit code.
                $code = -1
                if ($LASTEXITCODE -and $LASTEXITCODE -is [int]) {
                    $last = Microsoft.PowerShell.Core\Get-History -Count 1
                    if ($last -and $Error[0].InvocationInfo.HistoryId -ne $last.Id) {
                        $code = $LASTEXITCODE
                    }
                }
            }
            [Console]::Write($osc + 'D;' + $code + $end)
        }
        [Console]::Write($osc + 'A' + $end)
        $visible = & $global:__TruongCodeOriginalPrompt
        return ($visible -join '') + $osc + 'B' + $end
    }
    if (Microsoft.PowerShell.Management\Test-Path Function:\PSConsoleHostReadLine) {
        $global:__TruongCodeOriginalReadLine = $function:PSConsoleHostReadLine
        function global:PSConsoleHostReadLine {
            [System.Diagnostics.DebuggerHidden()]
            param()
            $line = & $global:__TruongCodeOriginalReadLine
            if (![string]::IsNullOrWhiteSpace($line)) {
                $global:__TruongCodeExecuting = $true
                [Console]::Write([string][char]27 + ']133;C' + [char]7)
            }
            return $line
        }
    }
}
