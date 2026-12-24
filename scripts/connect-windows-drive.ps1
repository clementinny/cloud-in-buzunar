<#
Connects this PC to the network drive of CloudInBuzunar.

  powershell -ExecutionPolicy Bypass -File scripts\connect-windows-drive.ps1 -Address https://HOST:8443/dav -User NAME

The key is asked for here, without showing it, and kept by Windows Credential Manager. Make one on
the dashboard: My files > Network drive.

  -AllowLargeFiles   Windows stops WebDAV downloads at 50 MB. This raises the limit to 4 GB, the
                     most Windows allows, and starts the WebDAV client with the PC. It asks for
                     administrator rights and changes nothing else.
  -Disconnect        Removes the drive and the saved key.
#>
param(
    [string]$Address,
    [string]$User,
    [ValidatePattern('^[D-Zd-z]$')][string]$Letter = 'Z',
    [string]$Label = 'CloudInBuzunar',
    [switch]$AllowLargeFiles,
    [switch]$Disconnect
)
$ErrorActionPreference = 'Stop'
$drive = "$($Letter.ToUpper()):"

if ($AllowLargeFiles) {
    $change = @'
$path = 'HKLM:\SYSTEM\CurrentControlSet\Services\WebClient\Parameters'
Set-ItemProperty $path FileSizeLimitInBytes 0xffffffff -Type DWord
Set-ItemProperty $path FileAttributesLimitInBytes 20000000 -Type DWord
Set-Service WebClient -StartupType Automatic
Restart-Service WebClient -Force
'@
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($change))
    $run = Start-Process powershell -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList '-NoProfile', '-EncodedCommand', $encoded
    if ($run.ExitCode -ne 0) { throw 'The limits could not be changed.' }
    Write-Host 'Files of up to 4 GB can now be opened from the drive.'
    if (-not $Address -and -not $Disconnect) { return }
}

if ($Disconnect) {
    $current = Get-CimInstance Win32_NetworkConnection | Where-Object LocalName -eq $drive
    if (-not $current -or $current.RemoteName -notmatch '(?i)@SSL.*\\dav|https?://.*/dav') { throw "$drive is not a CloudInBuzunar drive." }
    net.exe use $drive /delete /yes | Out-Null
    $server = ([regex]::Match($current.RemoteName, '^(?:\\\\|https?://)([^\\/@:]+)')).Groups[1].Value
    cmdkey.exe "/delete:$server" | Out-Null
    Write-Host "$drive was disconnected."
    return
}

if ($Address -notmatch '^https://[^/\s]+/dav/?$') { throw 'The address looks like https://HOST:8443/dav (see the dashboard).' }
if (-not $User) { throw 'Give the account name with -User.' }
if (Test-Path "$drive\") { throw "$drive is already used. Choose another letter with -Letter." }

Write-Host 'Paste the drive key made on the dashboard (right-click pastes; it stays hidden), then press Enter.'
$typed = Read-Host 'Key' -AsSecureString
$secret = if ($typed.Length) { New-Object pscredential $User, $typed }
if (-not $secret) { return }
# Through the Windows interfaces, so the key never appears in a command line.
Add-Type -Namespace Cloud -Name Drive -MemberDefinition @'
[StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
public class Resource { public int Scope, Type = 1, Display, Usage; public string Local, Remote, Comment, Provider; }
[DllImport("mpr.dll", CharSet = CharSet.Unicode)]
static extern int WNetAddConnection2(Resource resource, string password, string user, int flags);
public static int Connect(string drive, string address, string user, string key) {
    // 1: reconnect at sign-in.
    return WNetAddConnection2(new Resource { Local = drive, Remote = address }, key, user, 1);
}
[StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
struct Credential {
    public int Flags, Type; public string Target, Comment; public long Written; public int Size; public IntPtr Blob;
    public int Persist, Count; public IntPtr Attributes; public string Alias, User;
}
[DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
static extern bool CredWrite(ref Credential credential, int flags);
public static bool Remember(string server, string user, string key) {
    // 2: a password for a server, kept on this computer.
    var saved = new Credential { Type = 2, Target = server, User = user, Persist = 2, Size = key.Length * 2 };
    saved.Blob = Marshal.StringToCoTaskMemUni(key);
    try { return CredWrite(ref saved, 0); } finally { Marshal.ZeroFreeCoTaskMemUnicode(saved.Blob); }
}
'@

# Windows starts its WebDAV client on demand; this is the signal File Explorer sends.
$provider = New-Object Diagnostics.Eventing.EventProvider ([guid]'22B6D684-FA63-4578-87C9-EFFCBE6643C7')
$signal = New-Object Diagnostics.Eventing.EventDescriptor 1, 0, 0, 4, 0, 0, 0
[void]$provider.WriteEvent([ref]$signal, [object[]]@())
$provider.Dispose()
for ($i = 0; $i -lt 40 -and (Get-Service WebClient).Status -ne 'Running'; $i++) { Start-Sleep -Milliseconds 250 }

$key = $secret.GetNetworkCredential().Password.Trim()
$result = [Cloud.Drive]::Connect($drive, $Address.TrimEnd('/'), $User, $key)
if ($result -ne 0) {
    throw "Windows could not connect ($result): $((New-Object ComponentModel.Win32Exception $result).Message)"
}
if (-not [Cloud.Drive]::Remember(([uri]$Address).Host, $User, $key)) {
    Write-Warning 'The key was not saved: Windows will ask for it after a restart.'
}
try { (New-Object -ComObject Shell.Application).NameSpace("$drive\").Self.Name = $Label } catch { }
Write-Host "$drive is ready: $Label"
