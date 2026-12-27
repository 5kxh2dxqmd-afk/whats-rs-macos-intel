# Offline smoke of a verified desktop preview ZIP in an interactive Windows session.
# Usage: .\packaging\smoke-desktop.ps1 -ZipPath <zip> -ExpectedSha256 <trusted hash>
# The ZIP, app state, and fixture are staged in a fresh temporary directory.
# No WhatsApp connection, contacts, or pairing are involved.
#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ZipPath,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9a-fA-F]{64}\z')][string]$ExpectedSha256
)

$ErrorActionPreference = 'Stop'
if (!$IsWindows -or ![Environment]::UserInteractive) {
    throw 'This smoke requires an interactive Windows desktop.'
}

$fixtureSource = @'
import { realpathSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';

const { DAK_DATA, DAK_DESKTOP_SMOKE_MARKERS, DAK_DESKTOP_SMOKE_NODE } = process.env;
const data = process.argv[2];
const expected = ['whats-rs-preview', 'state', 'accounts', '1', 'baileys'];
if (!DAK_DATA || !DAK_DESKTOP_SMOKE_MARKERS || !DAK_DESKTOP_SMOKE_NODE || !data ||
    resolve(data).toLowerCase() !== resolve(DAK_DATA, ...expected).toLowerCase() ||
    realpathSync.native(process.execPath).toLowerCase() !==
      realpathSync.native(DAK_DESKTOP_SMOKE_NODE).toLowerCase()) {
  process.exit(2);
}

const mark = (name, text = 'ok') => writeFileSync(join(DAK_DESKTOP_SMOKE_MARKERS, name), text);
const reply = (id, ok, done) => process.stdout.write(`${JSON.stringify({ id, ok })}\n`, done);
mark('bridge.pid', String(process.pid));
let phase = 'hello';
process.exitCode = 1; // EOF without a completed shutdown is a failure.
const requests = createInterface({ input: process.stdin, crlfDelay: Infinity });
requests.on('line', (line) => {
  const { id, method, params } = JSON.parse(line);
  if (!Number.isSafeInteger(id)) process.exit(2);
  if (phase === 'hello' && method === 'hello' && params?.protocol === 1 &&
      params.accountProof?.owner === null && params.accountProof?.store === null) {
    phase = 'connect';
    reply(id, { protocol: 1, store: 'desktop-smoke', lockedChats: [], account: null }, () => mark('hello'));
  } else if (phase === 'connect' && method === 'connect') {
    phase = 'ready';
    // The desktop only sends connect after accepting the hello response.
    reply(id, {}, () => mark('ready'));
  } else if (phase === 'ready' && method === 'ack') {
    reply(id, {});
  } else if (phase === 'ready' && method === 'shutdown') {
    phase = 'stopping';
    reply(id, {}, () => {
      mark('shutdown');
      process.exit(0);
    });
  } else {
    mark('protocol-error');
    process.exit(2);
  }
});
'@

# The desktop creates a Windows archive credential even for an empty profile.
# Match desktop/src/archive/encryption.rs and remove only this run's exact target.
$nativeHelpers = @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using Microsoft.Win32.SafeHandles;

public static class DesktopSmokeCredential
{
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern SafeFileHandle CreateFileW(string path, uint access, uint share,
        IntPtr security, uint disposition, uint flags, IntPtr template);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern uint GetFinalPathNameByHandleW(SafeFileHandle handle,
        StringBuilder path, uint capacity, uint flags);

    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CredDeleteW(string target, uint type, uint flags);

    private static string CanonicalDirectory(string path)
    {
        const uint ShareAll = 7, OpenExisting = 3, BackupSemantics = 0x02000000;
        using var directory = CreateFileW(path, 0, ShareAll, IntPtr.Zero, OpenExisting,
            BackupSemantics, IntPtr.Zero);
        if (directory.IsInvalid) throw new Win32Exception();
        var result = new StringBuilder(32768);
        uint size = GetFinalPathNameByHandleW(directory, result, (uint)result.Capacity, 0);
        if (size == 0) throw new Win32Exception();
        if (size >= result.Capacity) throw new InvalidOperationException("Archive path is too long.");
        return result.ToString();
    }

    public static string Target(string profile, string archiveDirectory)
    {
        string scope = CanonicalDirectory(profile) + @"\";
        string path = CanonicalDirectory(archiveDirectory);
        if (!path.StartsWith(scope, StringComparison.OrdinalIgnoreCase))
            throw new InvalidOperationException("Archive directory escaped the smoke profile.");
        string hash = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(path))).ToLowerInvariant();
        return $"archive-{hash}.dev.whats-rs.preview";
    }

    public static void Remove(string target)
    {
        const uint GenericCredential = 1;
        const int NotFound = 1168;
        if (!CredDeleteW(target, GenericCredential, 0))
        {
            int error = Marshal.GetLastWin32Error();
            if (error != NotFound) throw new Win32Exception(error);
        }
    }
}

public static class DesktopSmokeWindow
{
    [return: MarshalAs(UnmanagedType.Bool)]
    private delegate bool WindowCallback(IntPtr window, IntPtr parameter);

    [DllImport("user32.dll", ExactSpelling = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool EnumWindows(WindowCallback callback, IntPtr parameter);

    [DllImport("user32.dll", ExactSpelling = true)]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);

    [DllImport("user32.dll", ExactSpelling = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsWindowVisible(IntPtr window);

    [DllImport("user32.dll", ExactSpelling = true)]
    private static extern IntPtr GetWindow(IntPtr window, uint command);

    [DllImport("user32.dll", ExactSpelling = true)]
    private static extern IntPtr SendMessageTimeoutW(IntPtr window, uint message, IntPtr wParam,
        IntPtr lParam, uint flags, uint timeout, out IntPtr result);

    [DllImport("user32.dll", ExactSpelling = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool PostMessageW(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);

    private static bool BelongsTo(IntPtr window, int processId)
    {
        return GetWindowThreadProcessId(window, out uint owner) != 0 && owner == processId;
    }

    public static IntPtr FindResponsive(int processId)
    {
        const uint GetOwner = 4, NullMessage = 0, AbortIfHung = 2, ErrorOnExit = 32;
        IntPtr found = IntPtr.Zero;
        EnumWindows((window, parameter) =>
        {
            if (!BelongsTo(window, processId) || !IsWindowVisible(window) ||
                GetWindow(window, GetOwner) != IntPtr.Zero)
                return true;
            if (SendMessageTimeoutW(window, NullMessage, IntPtr.Zero, IntPtr.Zero,
                    AbortIfHung | ErrorOnExit, 200, out _) == IntPtr.Zero)
                return true;
            found = window;
            return false;
        }, IntPtr.Zero);
        return found;
    }

    public static bool Close(IntPtr window, int processId)
    {
        const uint CloseMessage = 0x0010;
        return BelongsTo(window, processId) &&
            PostMessageW(window, CloseMessage, IntPtr.Zero, IntPtr.Zero);
    }
}
'@

function Get-FixtureProcess {
    if (!(Test-Path -LiteralPath $pidFile -PathType Leaf)) { return }
    $fixtureId = 0
    if (![int]::TryParse((Get-Content -LiteralPath $pidFile -Raw), [ref]$fixtureId)) { return }
    $process = Get-Process -Id $fixtureId -ErrorAction SilentlyContinue
    if ($process -and [string]::Equals($process.Path, $node, [StringComparison]::OrdinalIgnoreCase)) {
        # Hold a handle while the child is still running, so ExitCode is available after it exits.
        [void]$process.Handle
        return $process
    }
    if ($process) { $process.Dispose() }
}

$root = Join-Path ([IO.Path]::GetTempPath()) ("whats-rs-desktop-smoke-" + [guid]::NewGuid())
$unpacked = Join-Path $root 'preview'
$profile = Join-Path $root 'profile'
$settingsDir = Join-Path $profile 'whats-rs-preview\config'
$archiveDir = Join-Path $profile 'whats-rs-preview\state\accounts\1\baileys'
$markers = Join-Path $root 'markers'
$pidFile = Join-Path $markers 'bridge.pid'
$fixture = Join-Path $root 'bridge-fixture.mjs'
$node = Join-Path $unpacked 'runtime\node.exe'
$app = $null
$bridge = $null
$checksPassed = $false
$cleanupErrors = [System.Collections.Generic.List[string]]::new()

try {
    New-Item -ItemType Directory -Path $root | Out-Null
    $zip = Join-Path $root 'preview.zip'
    Copy-Item -LiteralPath $ZipPath -Destination $zip
    if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $ExpectedSha256) {
        throw 'Preview ZIP SHA-256 does not match the supplied hash.'
    }
    Expand-Archive -LiteralPath $zip -DestinationPath $unpacked
    $exe = Join-Path $unpacked 'whats-rs.exe'
    foreach ($file in $exe, $node, (Join-Path $unpacked 'bridge\bridge.mjs')) {
        if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Preview file is missing: $file" }
    }

    New-Item -ItemType Directory -Path $settingsDir, $markers | Out-Null
    Set-Content -LiteralPath (Join-Path $settingsDir 'settings.json') -Encoding utf8NoBOM -Value @'
{"keep_running_in_background":false,"notifications":false,"check_for_updates":false,"download_updates_automatically":false}
'@
    Set-Content -LiteralPath $fixture -Value $fixtureSource -Encoding utf8NoBOM
    if (!('DesktopSmokeWindow' -as [type])) { Add-Type -TypeDefinition $nativeHelpers }

    $info = [Diagnostics.ProcessStartInfo]::new($exe)
    $info.UseShellExecute = $false
    # The debug executable has a console subsystem, but creates its own GUI later.
    $info.CreateNoWindow = $true
    $info.WorkingDirectory = $unpacked
    $info.Environment['DAK_DATA'] = $profile
    $info.Environment['DAK_BRIDGE'] = $fixture
    $info.Environment['DAK_DESKTOP_SMOKE_MARKERS'] = $markers
    $info.Environment['DAK_DESKTOP_SMOKE_NODE'] = $node
    foreach ($variable in 'DAK_NODE', 'NODE_OPTIONS', 'NODE_PATH') {
        [void]$info.Environment.Remove($variable)
    }
    $app = [Diagnostics.Process]::Start($info)

    $startup = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($app.HasExited) { throw "The preview exited during startup ($($app.ExitCode))." }
        if (Test-Path -LiteralPath (Join-Path $markers 'protocol-error')) {
            throw 'The desktop sent an unexpected request to the offline fixture.'
        }
        $window = [DesktopSmokeWindow]::FindResponsive($app.Id)
        $handshakeReady = (Test-Path -LiteralPath (Join-Path $markers 'hello')) -and
            (Test-Path -LiteralPath (Join-Path $markers 'ready'))
        if ($window -ne [IntPtr]::Zero -and $handshakeReady) { break }
        Start-Sleep -Milliseconds 100
    } while ($startup.Elapsed.TotalSeconds -lt 30)
    if ($window -eq [IntPtr]::Zero) { throw 'The preview did not show a responsive window.' }
    if (!$handshakeReady) { throw 'The offline bridge did not complete hello and connect.' }
    $bridge = Get-FixtureProcess
    if (!$bridge -or $bridge.HasExited) { throw 'The bundled Node fixture is not running.' }

    # Target only the window owned by the exact process created above.
    if (![DesktopSmokeWindow]::Close($window, $app.Id) -or !$app.WaitForExit(15000) -or $app.ExitCode -ne 0) {
        throw 'The preview did not shut down cleanly after its window was closed.'
    }
    if (!$bridge.WaitForExit(5000) -or $bridge.ExitCode -ne 0 -or
        !(Test-Path -LiteralPath (Join-Path $markers 'shutdown') -PathType Leaf)) {
        throw 'The offline fixture did not acknowledge shutdown and exit cleanly.'
    }
    $checksPassed = $true
} finally {
    try {
        if ($app -and !$app.HasExited) {
            $app.Kill($true)
            if (!$app.WaitForExit(5000)) { throw 'Timed out stopping the launched preview.' }
        }
    } catch {
        $cleanupErrors.Add($_.Exception.Message)
    } finally {
        if ($app) { $app.Dispose() }
    }
    try {
        if (!$bridge) { $bridge = Get-FixtureProcess }
        if ($bridge -and !$bridge.HasExited) {
            $bridge.Kill()
            if (!$bridge.WaitForExit(5000)) { throw 'Timed out stopping the offline fixture.' }
        }
    } catch {
        $cleanupErrors.Add($_.Exception.Message)
    } finally {
        if ($bridge) { $bridge.Dispose() }
    }
    $credentialTarget = $null
    try {
        if (Test-Path -LiteralPath $archiveDir -PathType Container) {
            $credentialTarget = [DesktopSmokeCredential]::Target($profile, $archiveDir)
        }
    } catch {
        $cleanupErrors.Add($_.Exception.Message)
    }
    for ($attempt = 0; $attempt -lt 10 -and (Test-Path -LiteralPath $root); $attempt++) {
        Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $root) { Start-Sleep -Milliseconds 300 }
    }
    if (Test-Path -LiteralPath $root) {
        $cleanupErrors.Add("Could not remove $root.")
    } elseif ($credentialTarget) {
        try {
            [DesktopSmokeCredential]::Remove($credentialTarget)
        } catch {
            $cleanupErrors.Add($_.Exception.Message)
        }
    }
    if ($cleanupErrors.Count) {
        $message = 'Smoke cleanup: ' + ($cleanupErrors -join ' ')
        if ($checksPassed) { throw $message }
        Write-Warning $message
    }
}
Write-Output 'Desktop preview smoke passed: responsive window, offline hello/connect, and graceful shutdown.'
