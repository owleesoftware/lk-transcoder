#Requires -Version 7
<#
The smoke test of the installed app, run by the `installer` job of
.github/workflows/check.yml on a Windows runner after the installer is built:

1. installs the NSIS installer silently (/S) and finds where it went from the
   registry's uninstall key;
2. checks the installed folder: the licences folder holds the app's own files
   and no tools folder is installed;
3. starts the app and waits up to 60 seconds for a top-level window titled
   "Lightkeeper Transcoder", then a few seconds more for the page to draw;
4. takes a picture of the app's window (its rectangle on the screen),
   screens/first-start.png (a first start shows the Tools screen);
5. presses "Download" through UI Automation (the button found by its name in
   the accessibility tree of the window's WebView2, invoked by its Invoke
   pattern: no click at a place on the screen, no keys), waits up to 5
   minutes for the heading of the pairing screen, "Connect this
   transcoder", takes screens/after-download.png, and checks that the data
   folder holds tools\<id>\ffmpeg\ffmpeg.exe;
6. presses "Get a code in Lightkeeper" the same way and, within 15 seconds,
   requires that the window does not say "The browser could not be opened"
   and that a browser process that was not running before the press has
   started (it prints what started, and the handler Windows has for
   `https`); then it ends the processes the press started, and only those;
7. starts the app a second time and sees that second process end, with exit
   code 0, while the first stays;
8. closes the window, which ends the app, and uninstalls silently.

Each step that fails ends the script with a sentence that names it. However
it ends, the app is not left running, an install it made is uninstalled, and
the app's data folder (with the tools downloaded, about 245 MB) is removed,
so nothing leaks into later steps. It
changes nothing in the repository but screens/, needs no secret, and is
meant for a runner, not for a person's own PC: it uninstalls the app and
deletes its data folder.

  pwsh scripts/smoke.ps1 [-Setup <the -setup.exe>] [-Screens screens]
#>
param(
    [string]$Setup = '',
    [string]$Screens = 'screens'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Product = 'Lightkeeper Transcoder'
$Identifier = 'software.owlee.lightkeeper.transcoder'
$WindowWait = 60
$DrawWait = 12
$SecondWait = 30
$EndWait = 30
$LeftWait = 10
$TreeWait = 60
$DownloadWait = 300
$BrowserWait = 15
# The words of the page it looks for, as src/lib/text.ts has them.
$DownloadButton = 'Download'
$ConnectHeading = 'Connect this transcoder'
$LightkeeperButton = 'Get a code in Lightkeeper'
$LightkeeperFailed = 'The browser could not be opened. Go to app.lkpr.site and open Queue.'
# The programs of the browsers a runner may have, without `.exe`; the one the
# handler of `https` names is added to them.
$Browsers = @('msedge', 'chrome', 'firefox', 'brave', 'opera', 'iexplore', 'OpenWith')

Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class SmokeWindows {
    delegate bool EnumProc(IntPtr window, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc proc, IntPtr data);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern int GetWindowTextW(IntPtr window, StringBuilder text, int size);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr window, uint message, IntPtr w, IntPtr l);
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("dwmapi.dll")]
    static extern int DwmGetWindowAttribute(IntPtr window, int attribute, out Rect rect, int size);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Rect rect);

    /// The window's rectangle on the screen, as drawn: the frame Windows
    /// draws around it, without the invisible borders for resizing.
    public static Rect Bounds(IntPtr window) {
        Rect rect;
        if (DwmGetWindowAttribute(window, 9 /* DWMWA_EXTENDED_FRAME_BOUNDS */, out rect, Marshal.SizeOf(typeof(Rect))) != 0) {
            GetWindowRect(window, out rect);
        }
        return rect;
    }

    /// The visible top-level windows of the process `pid`, with their titles.
    public static List<KeyValuePair<IntPtr, string>> Of(uint pid) {
        var found = new List<KeyValuePair<IntPtr, string>>();
        EnumWindows((window, data) => {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner == pid && IsWindowVisible(window)) {
                var text = new StringBuilder(256);
                GetWindowTextW(window, text, text.Capacity);
                found.Add(new KeyValuePair<IntPtr, string>(window, text.ToString()));
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
'@

# The sentence of the step that failed; the first one is kept.
$failure = $null

function Fail([string]$sentence) {
    if (-not $script:failure) { $script:failure = $sentence }
    throw $sentence
}

function Step([string]$name) {
    Write-Host ''
    Write-Host "== $name"
}

# The app's window as UI Automation sees it, the WebView2's page within it.
function Get-Automation([IntPtr]$window) {
    [System.Windows.Automation.AutomationElement]::FromHandle($window)
}

# The first element under `root` whose name is `name` (and whose control type
# is `type`, when one is given), or $null.
function Find-Named($root, [string]$name, $type = $null) {
    $named = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, $name)
    $condition = if ($type) {
        [System.Windows.Automation.AndCondition]::new($named,
            [System.Windows.Automation.PropertyCondition]::new(
                [System.Windows.Automation.AutomationElement]::ControlTypeProperty, $type))
    } else { $named }
    $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}

# Waits up to `seconds` for an element named `name` under `root`.
function Wait-Named($root, [string]$name, $type, [int]$seconds) {
    $deadline = (Get-Date).AddSeconds($seconds)
    do {
        $found = Find-Named $root $name $type
        if ($found) { return $found }
        Start-Sleep -Milliseconds 500
    } while ((Get-Date) -lt $deadline)
    return $null
}

# What the accessibility tree holds under `root`, for a failure's log: each
# element's control type and name, indented by depth, at most `limit` of them.
function Show-Tree($root, [int]$limit = 300) {
    $walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
    $shown = 0
    $stack = [System.Collections.Generic.Stack[object]]::new()
    $stack.Push(@($root, 0))
    while ($stack.Count -gt 0 -and $shown -lt $limit) {
        $element, $depth = $stack.Pop()
        try {
            $current = $element.Current
            Write-Host ("{0}{1} '{2}' ({3})" -f ('  ' * $depth), $current.ControlType.ProgrammaticName,
                $current.Name, $current.ClassName)
        } catch {
            Write-Host ("{0}(an element that could not be read: {1})" -f ('  ' * $depth), $_.Exception.Message)
            continue
        }
        $shown++
        $children = [System.Collections.Generic.List[object]]::new()
        $child = $walker.GetFirstChild($element)
        while ($child) { $children.Add($child); $child = $walker.GetNextSibling($child) }
        for ($i = $children.Count - 1; $i -ge 0; $i--) { $stack.Push(@($children[$i], $depth + 1)) }
    }
    if ($stack.Count -gt 0) { Write-Host "(the tree goes on: only the first $limit elements are shown)" }
}

# A picture of the window's rectangle on the screen, saved as `name` under
# $Screens; fails when it cannot be taken or is of one colour.
function Save-Picture([IntPtr]$window, [string]$name) {
    [SmokeWindows]::SetForegroundWindow($window) | Out-Null
    Start-Sleep -Milliseconds 500
    $bounds = [SmokeWindows]::Bounds($window)
    $width = $bounds.Right - $bounds.Left
    $height = $bounds.Bottom - $bounds.Top
    Write-Host "The window is $width by $height at ($($bounds.Left), $($bounds.Top))."
    if ($width -le 0 -or $height -le 0) { Fail "The window's rectangle is empty ($width by $height)." }
    $picture = Join-Path $Screens $name
    try {
        $bitmap = [System.Drawing.Bitmap]::new($width, $height)
        $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
        $graphics.CopyFromScreen($bounds.Left, $bounds.Top, 0, 0, [System.Drawing.Size]::new($width, $height))
        $bitmap.Save((Join-Path (Resolve-Path $Screens) $name), [System.Drawing.Imaging.ImageFormat]::Png)
    } catch {
        Fail "No picture of the window could be taken for ${name}: $($_.Exception.Message)"
    }
    # A window with nothing to take (no desktop, a locked session) comes out
    # as one colour.
    $colours = [System.Collections.Generic.HashSet[int]]::new()
    for ($x = 0; $x -lt $bitmap.Width; $x += [math]::Max(1, [int]($bitmap.Width / 40))) {
        for ($y = 0; $y -lt $bitmap.Height; $y += [math]::Max(1, [int]($bitmap.Height / 40))) {
            [void]$colours.Add($bitmap.GetPixel($x, $y).ToArgb())
        }
    }
    $graphics.Dispose()
    $bitmap.Dispose()
    Write-Host "Saved $picture ($((Get-Item $picture).Length) bytes, $($colours.Count) colours among the points sampled)."
    if ($colours.Count -le 1) { Fail "The picture $name is a single colour: the runner has no desktop to take a picture of." }
}

$UninstallKeys = @(
    "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$Product",
    "HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$Product"
)

function Get-UninstallEntry {
    foreach ($key in $UninstallKeys) {
        if (Test-Path $key) { return Get-ItemProperty $key }
    }
    return $null
}

# Every process of the app: those started from the install folder, and the
# WebView2 processes of its data folder.
function Get-AppProcesses([string]$dir) {
    Get-CimInstance Win32_Process | Where-Object {
        ($dir -and $_.ExecutablePath -and $_.ExecutablePath.StartsWith($dir, [StringComparison]::OrdinalIgnoreCase)) -or
        ($_.CommandLine -and $_.CommandLine.Contains($Identifier))
    }
}

function Stop-App([string]$dir) {
    foreach ($process in @(Get-AppProcesses $dir)) {
        Write-Host "Ending $($process.Name) ($($process.ProcessId)), still running."
        Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue
    }
}

function Remove-Folder([string]$path) {
    for ($try = 1; (Test-Path $path) -and $try -le 10; $try++) {
        Remove-Item $path -Recurse -Force -ErrorAction SilentlyContinue
        if (Test-Path $path) { Start-Sleep -Seconds 1 }
    }
    return -not (Test-Path $path)
}

function Uninstall([string]$dir) {
    $uninstaller = Join-Path $dir 'uninstall.exe'
    if (-not (Test-Path -PathType Leaf $uninstaller)) { Fail "There is no uninstall.exe in $dir." }
    # `_?=` runs the uninstaller in place, so that waiting for it waits for the
    # uninstall (otherwise it copies itself away and returns at once); it then
    # leaves itself and the folder, removed below.
    $run = Start-Process -FilePath $uninstaller -ArgumentList '/S', "_?=$dir" -Wait -PassThru
    if ($run.ExitCode -ne 0) { Fail "The uninstaller ended with exit code $($run.ExitCode)." }
    if (Get-UninstallEntry) { Fail 'The uninstaller left the uninstall entry in the registry.' }
    if (Test-Path (Join-Path $dir 'licences')) { Fail 'The uninstaller left the licences folder.' }
    if (-not (Remove-Folder $dir)) { Fail "The install folder $dir could not be removed after the uninstall." }
}

# The handler Windows has for `https`: the user's choice and the program its
# class starts, for the log.
function Get-HttpsHandler {
    $choice = 'HKCU:\Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice'
    $progId = if (Test-Path $choice) { (Get-Item $choice).GetValue('ProgId') } else { $null }
    $command = $null
    if ($progId) {
        $key = "Registry::HKEY_CLASSES_ROOT\$progId\shell\open\command"
        if (Test-Path $key) { $command = (Get-Item $key).GetValue('') }
    }
    [pscustomobject]@{ Choice = $choice; ProgId = $progId; Command = $command }
}

# What began since `$before` (a set of process ids), the app's own processes
# left out: `New`, every such process; `Browser`, those whose program is one
# of `$names`; `Opened`, those and every process under one, the press's.
function Get-Started($before, $names, [string]$dir) {
    $appIds = @(Get-AppProcesses $dir | ForEach-Object { [int]$_.ProcessId })
    $new = @(Get-CimInstance Win32_Process |
        Where-Object { -not $before.Contains([int]$_.ProcessId) -and $appIds -notcontains [int]$_.ProcessId })
    $browser = @($new | Where-Object { $names.Contains([System.IO.Path]::GetFileNameWithoutExtension($_.Name)) })
    $ids = [System.Collections.Generic.HashSet[int]]::new()
    foreach ($process in $browser) { [void]$ids.Add([int]$process.ProcessId) }
    do {
        $grew = $false
        foreach ($process in $new) {
            if ($ids.Contains([int]$process.ParentProcessId) -and $ids.Add([int]$process.ProcessId)) { $grew = $true }
        }
    } while ($grew)
    [pscustomobject]@{
        New = $new
        Browser = @($browser | Where-Object { $_.Name -notlike 'OpenWith*' })
        Opened = @($new | Where-Object { $ids.Contains([int]$_.ProcessId) })
    }
}

$data = Join-Path $env:LOCALAPPDATA $Identifier
$dir = $null
$uninstalled = $false
# The processes "Get a code in Lightkeeper" started, ended once seen (and at
# the clean-up, should a step fail between).
$opened = @()

try {
    Step 'What the runner has'
    $webview = 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
        'HKCU:\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' |
        Where-Object { Test-Path $_ } | ForEach-Object { (Get-ItemProperty $_).pv } | Select-Object -First 1
    Write-Host "WebView2 Runtime: $(if ($webview) { $webview } else { 'not found in the registry' })."
    $screen = [System.Windows.Forms.SystemInformation]::VirtualScreen
    Write-Host "Screen: $($screen.Width) by $($screen.Height); interactive session: $([Environment]::UserInteractive)."
    if (Get-UninstallEntry) { Fail "$Product is already installed on this machine; the smoke test needs a machine without it." }
    if (Test-Path $data) {
        Write-Host 'A data folder of the app was there before the test: removed, so that the start is a first start.'
        if (-not (Remove-Folder $data)) { Fail "The app's data folder $data, there before the test, could not be removed." }
    }
    New-Item -ItemType Directory -Force -Path $Screens | Out-Null

    Step 'Install silently'
    $installer = if ($Setup) { Get-Item $Setup } else {
        Get-ChildItem 'target/release/bundle/nsis/*-setup.exe' | Select-Object -First 1
    }
    if (-not $installer) { Fail 'No installer (*-setup.exe) was found under target/release/bundle/nsis.' }
    Write-Host "$($installer.Name): $($installer.Length) bytes ($([math]::Round($installer.Length / 1MB, 2)) MiB)."
    $run = Start-Process -FilePath $installer.FullName -ArgumentList '/S' -Wait -PassThru
    if ($run.ExitCode -ne 0) { Fail "The installer ended with exit code $($run.ExitCode)." }
    $entry = Get-UninstallEntry
    if (-not $entry) { Fail "The installer wrote no uninstall entry for $Product in the registry." }
    $dir = "$($entry.InstallLocation)".Trim('"')
    if (-not $dir -or -not (Test-Path -PathType Container $dir)) {
        Fail "The uninstall entry names the install folder '$dir', which is not there."
    }
    $exe = Join-Path $dir "$($entry.MainBinaryName)"
    if (-not (Test-Path -PathType Leaf $exe)) { Fail "The program the uninstall entry names, $exe, is not there." }
    Write-Host "Installed in $dir, version $($entry.DisplayVersion), the program $($entry.MainBinaryName)."

    Step 'The installed folder'
    Get-ChildItem $dir | ForEach-Object {
        if ($_.PSIsContainer) { "$($_.Name)\" } else { "$($_.Name) ($($_.Length) bytes)" }
    }
    $licences = Join-Path $dir 'licences'
    Write-Host ''
    Write-Host 'The licences folder, its top two levels:'
    Get-ChildItem $licences -Depth 1 | ForEach-Object { $_.FullName.Substring($licences.Length + 1) }
    $files = @(Get-ChildItem $licences -Recurse -File)
    $longest = ($files | ForEach-Object { $_.FullName.Length - $dir.Length - 1 } | Measure-Object -Maximum).Maximum
    $size = ($files | Measure-Object -Property Length -Sum).Sum
    Write-Host "$($files.Count) files, $size bytes; the longest path from the install folder is $longest characters."
    $missing = @('LICENSE', 'LICENSE-EXCEPTION.md', 'THIRD-PARTY.md', 'THIRD-PARTY-NOTICES.txt' |
        Where-Object { -not (Test-Path -PathType Leaf (Join-Path $licences $_)) })
    if ($missing) { Fail "Missing from the installed licences folder: $($missing -join ', ')." }
    if (Test-Path (Join-Path $dir 'tools')) { Fail 'The installer laid down a tools folder: it must carry no tools.' }
    $programs = @(Get-ChildItem $dir -Recurse -File -Include 'ffmpeg.exe', 'ffprobe.exe', 'vips.exe', 'vipsheader.exe')
    if ($programs) { Fail "The installer laid down $($programs.Name -join ', '): it must carry no tools." }

    Step 'Start the app'
    $first = Start-Process -FilePath $exe -PassThru
    $window = [IntPtr]::Zero
    $deadline = (Get-Date).AddSeconds($WindowWait)
    while ((Get-Date) -lt $deadline) {
        if ($first.HasExited) { Fail "The app ended with exit code $($first.ExitCode) before its window appeared." }
        $found = [SmokeWindows]::Of([uint32]$first.Id) | Where-Object { $_.Value -eq $Product } | Select-Object -First 1
        if ($found) { $window = $found.Key; break }
        Start-Sleep -Milliseconds 500
    }
    if ($window -eq [IntPtr]::Zero) {
        $titles = @([SmokeWindows]::Of([uint32]$first.Id) | ForEach-Object { "'$($_.Value)'" })
        Fail ("No window titled '$Product' appeared within $WindowWait seconds (the app's visible windows: " +
            "$(if ($titles) { $titles -join ', ' } else { 'none' }); WebView2 Runtime: " +
            "$(if ($webview) { $webview } else { 'not found' })).")
    }
    Write-Host "The window '$Product' appeared; waiting $DrawWait seconds for the page to draw."
    Start-Sleep -Seconds $DrawWait
    if ($first.HasExited) { Fail "The app ended with exit code $($first.ExitCode) after its window appeared." }

    Step "Take a picture of the app's window"
    Save-Picture $window 'first-start.png'

    Step "Press $DownloadButton"
    $page = Get-Automation $window
    $button = Wait-Named $page $DownloadButton ([System.Windows.Automation.ControlType]::Button) $TreeWait
    if (-not $button) {
        Write-Host "The accessibility tree of the window, with no button '$DownloadButton' in it:"
        Show-Tree $page
        Fail "No button named '$DownloadButton' was found in the window's accessibility tree within $TreeWait seconds."
    }
    Write-Host "Found the button '$($button.Current.Name)' ($($button.Current.FrameworkId)); invoking it."
    $invoke = $null
    if (-not $button.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$invoke)) {
        Fail "The button '$DownloadButton' offers no Invoke pattern."
    }
    $invoke.Invoke()
    $started = Get-Date
    $heading = Wait-Named $page $ConnectHeading $null $DownloadWait
    if (-not $heading) {
        Write-Host "The accessibility tree of the window, with no '$ConnectHeading' in it:"
        Show-Tree $page
        try {
            Fail "The pairing screen ('$ConnectHeading') did not appear within $DownloadWait seconds of pressing '$DownloadButton'."
        } finally {
            # What the window shows instead, kept with the failure's sentence.
            try { Save-Picture $window 'after-download.png' } catch { Write-Host "No picture: $($_.Exception.Message)" }
        }
    }
    Write-Host "'$ConnectHeading' appeared $([int]((Get-Date) - $started).TotalSeconds) seconds after the press."
    if ($first.HasExited) { Fail "The app ended with exit code $($first.ExitCode) during the download." }
    Start-Sleep -Seconds 2
    Save-Picture $window 'after-download.png'
    $fetched = @(Get-ChildItem (Join-Path $data 'tools') -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^[0-9a-f]{12}$' -and (Test-Path -PathType Leaf (Join-Path $_.FullName 'ffmpeg\ffmpeg.exe')) })
    if ($fetched.Count -ne 1) {
        $listed = @(Get-ChildItem (Join-Path $data 'tools') -ErrorAction SilentlyContinue | ForEach-Object { $_.Name })
        Fail ("The data folder holds no tools\<id>\ffmpeg\ffmpeg.exe after the download (tools\ holds: " +
            "$(if ($listed) { $listed -join ', ' } else { 'nothing' })).")
    }
    $size = (Get-ChildItem $data -Recurse -File | Measure-Object -Property Length -Sum).Sum
    Write-Host "The data folder holds tools\$($fetched[0].Name)\ffmpeg\ffmpeg.exe; $size bytes in all."

    Step "Press $LightkeeperButton"
    $handler = Get-HttpsHandler
    Write-Host "The handler of https: ProgId '$($handler.ProgId)' ($($handler.Choice)); its command: $($handler.Command)."
    $names = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($name in $Browsers) { [void]$names.Add($name) }
    if ($handler.Command -match '^\s*"([^"]+)"|^\s*(\S+)') {
        $program = if ($Matches[1]) { $Matches[1] } else { $Matches[2] }
        [void]$names.Add([System.IO.Path]::GetFileNameWithoutExtension($program))
    }
    $button = Wait-Named $page $LightkeeperButton ([System.Windows.Automation.ControlType]::Button) $TreeWait
    if (-not $button) {
        Write-Host "The accessibility tree of the window, with no button '$LightkeeperButton' in it:"
        Show-Tree $page
        Fail "No button named '$LightkeeperButton' was found in the window's accessibility tree within $TreeWait seconds."
    }
    $invoke = $null
    if (-not $button.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$invoke)) {
        Fail "The button '$LightkeeperButton' offers no Invoke pattern."
    }
    $before = [System.Collections.Generic.HashSet[int]]::new()
    foreach ($process in Get-CimInstance Win32_Process) { [void]$before.Add([int]$process.ProcessId) }
    $running = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $names.Contains($_.ProcessName) } |
        ForEach-Object { "$($_.ProcessName) ($($_.Id))" })
    Write-Host "Browsers running before the press: $(if ($running) { $running -join ', ' } else { 'none' })."
    Write-Host "Found the button '$($button.Current.Name)'; invoking it."
    $invoke.Invoke()
    $pressed = Get-Date
    $deadline = $pressed.AddSeconds($BrowserWait)
    do {
        Start-Sleep -Milliseconds 500
        if (Find-Named $page $LightkeeperFailed) {
            Fail "The window says '$LightkeeperFailed' after '$LightkeeperButton' was pressed."
        }
        $seen = Get-Started $before $names $dir
        $opened = $seen.Opened
    } while ((Get-Date) -lt $deadline -and -not $seen.Browser)
    if ($seen.Browser) {
        # A browser starts its other processes in the next moments: those are
        # the press's too.
        Start-Sleep -Seconds 3
        $seen = Get-Started $before $names $dir
        $opened = $seen.Opened
    }
    Write-Host "Processes that began within $([int]((Get-Date) - $pressed).TotalSeconds) seconds of the press:"
    foreach ($process in $seen.New) {
        Write-Host ("  {0} ({1}, parent {2}): {3}" -f $process.Name, $process.ProcessId, $process.ParentProcessId, $process.CommandLine)
    }
    if (Find-Named $page $LightkeeperFailed) {
        Fail "The window says '$LightkeeperFailed' after '$LightkeeperButton' was pressed."
    }
    $started = $seen.Browser
    if (-not $started) {
        Fail ("No browser started within $BrowserWait seconds of pressing '$LightkeeperButton' (the handler of https: " +
            "ProgId '$($handler.ProgId)', command '$($handler.Command)'; browsers looked for: $(@($names) -join ', ')).")
    }
    Write-Host "The press started $($started[0].Name) ($($started[0].ProcessId)): $($started[0].CommandLine)"
    Write-Host 'The window does not say that the browser could not be opened.'
    foreach ($process in $opened) {
        Write-Host "Ending $($process.Name) ($($process.ProcessId)), started by the press."
        Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue
    }
    $opened = @()

    Step 'Start the app a second time'
    $second = Start-Process -FilePath $exe -PassThru
    if (-not $second.WaitForExit($SecondWait * 1000)) {
        Fail "The second start was still running after $SecondWait seconds: one copy at a time did not hold."
    }
    Write-Host "The second process ended, with exit code $($second.ExitCode)."
    if ($second.ExitCode -ne 0) { Fail "The second start ended with exit code $($second.ExitCode), not 0." }
    Start-Sleep -Seconds 2
    if ($first.HasExited) { Fail "The first copy ended (exit code $($first.ExitCode)) when the second started." }
    Write-Host 'The first copy is still running.'

    Step 'End the app'
    # WM_CLOSE: the window's close, as a person's click on its cross. With no
    # job in hand, the app quits.
    [SmokeWindows]::PostMessageW($window, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
    if (-not $first.WaitForExit($EndWait * 1000)) { Fail "The app was still running $EndWait seconds after its window was closed." }
    Write-Host "The app ended, with exit code $($first.ExitCode)."
    # WebView2's processes end on their own once the app has gone, a moment
    # after it (on the runner, more than 2 seconds at times).
    $deadline = (Get-Date).AddSeconds($LeftWait)
    do {
        Start-Sleep -Milliseconds 500
        $left = @(Get-AppProcesses $dir)
    } while ($left -and (Get-Date) -lt $deadline)
    if ($left) { Fail "Processes of the app were left $LeftWait seconds after it had ended: $($left.Name -join ', ')." }
    Write-Host 'No process of the app is left.'

    Step 'Uninstall silently'
    Uninstall $dir
    $uninstalled = $true
    Write-Host 'Uninstalled: the uninstall entry and the install folder are gone.'
} catch {
    if (-not $failure) {
        $failure = "The smoke test stopped on an error: $($_.Exception.Message) ($($_.InvocationInfo.PositionMessage))"
    }
} finally {
    Step 'Clean up'
    foreach ($process in $opened) {
        Write-Host "Ending $($process.Name) ($($process.ProcessId)), started by '$LightkeeperButton'."
        Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue
    }
    Stop-App $dir
    if ($dir -and -not $uninstalled -and (Get-UninstallEntry)) {
        try {
            Uninstall $dir
            Write-Host 'Uninstalled.'
        } catch {
            Write-Host "The uninstall after the failure failed too: $($_.Exception.Message)"
        }
    }
    if (Test-Path $data) {
        if (Remove-Folder $data) { Write-Host "Removed the app's data folder." }
        elseif (-not $failure) { $failure = "The app's data folder $data could not be removed." }
    }
}

if ($failure) {
    Write-Host ''
    Write-Host "::error::$failure"
    exit 1
}
Write-Host ''
Write-Host 'The smoke test passed.'
