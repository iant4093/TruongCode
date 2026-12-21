# Trusted, constant Windows PowerShell 5.1 input. No command, path, audio or
# transcript from the workspace is passed into the script.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
# Resolve event commands from the installed shell only. Automatic module
# discovery can block before a command ever runs on Windows Server.
$PSModuleAutoLoadingPreference = 'None'
Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.Utility\Microsoft.PowerShell.Utility.psd1')
if ($ProbeOnly) {
    # Exercise the same event queue without allocating a recording device.
    # A broken event host must fail the check even without a language pack.
    $timer = [Timers.Timer]::new(50)
    try {
        $timer.AutoReset = $false
        $null = Register-ObjectEvent $timer Elapsed -SourceIdentifier tick
        $timer.Start()
        $tick = Wait-Event -SourceIdentifier tick -Timeout 3
        if (-not $tick -or -not (Get-Event -SourceIdentifier tick)) { throw 'No timer event' }
    } finally {
        $timer.Dispose()
    }
}
$engine = $null
$failure = 'unavailable'
try {
    # Use the desktop framework assembly directly. The Add-Type lookup
    # can stall in a private Windows PowerShell host even when it is installed.
    $null = [Reflection.Assembly]::Load('System.Speech, Version=4.0.0.0, Culture=neutral, PublicKeyToken=31bf3856ad364e35')
    $recognizers = [System.Speech.Recognition.SpeechRecognitionEngine]::InstalledRecognizers()
    if ($ProbeOnly) {
        [Console]::WriteLine('probe')
        [Console]::Out.Flush()
        exit 0
    }
    if ($recognizers.Count -eq 0) { throw 'Missing language' }
    $engine = [System.Speech.Recognition.SpeechRecognitionEngine]::new()
    $engine.LoadGrammar([System.Speech.Recognition.DictationGrammar]::new())
    $null = Register-ObjectEvent $engine SpeechRecognized -SourceIdentifier words
    $null = Register-ObjectEvent $engine RecognizeCompleted -SourceIdentifier complete
    $failure = 'microphone'
    $engine.SetInputToDefaultAudioDevice()
    $engine.RecognizeAsync([System.Speech.Recognition.RecognizeMode]::Multiple)
    [Console]::WriteLine('ready')
    [Console]::Out.Flush()

    # The parent closes the pipe on cancellation. Only a deliberate finish
    # may produce text. The in-process recognizer queues the completed phrases.
    if ([Console]::ReadLine() -cne 'finish') { return }
    $failure = 'incomplete'
    if (-not (Get-Event -SourceIdentifier complete -ErrorAction SilentlyContinue)) {
        $engine.RecognizeAsyncStop()
    }
    $done = Wait-Event -SourceIdentifier complete -Timeout 7
    if (-not $done -or $done.SourceEventArgs.Error -or $done.SourceEventArgs.Cancelled) {
        throw 'No final result'
    }
    $parts = foreach ($item in (Get-Event -SourceIdentifier words -ErrorAction SilentlyContinue)) {
        $item.SourceEventArgs.Result.Text
    }
    $text = ($parts -join ' ') -replace '[\r\n]+', ' '
    [Console]::WriteLine('text:' + $text)
} catch {
    [Console]::WriteLine($failure)
    [Console]::Out.Flush()
    if ($ProbeOnly) { exit 0 }
} finally {
    if ($null -ne $engine) { $engine.Dispose() }
}
