# Reads the paired sensor node from Windows, to check the firmware before the phone uses it.
# Pair first: hold the button on top for 3 seconds, add "Cloud node" in the Bluetooth settings and
# type the code from the USB log.
#
#   powershell -ExecutionPolicy Bypass -File read_node.ps1 [-Count 3]
param([int]$Count = 1)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Devices.Bluetooth.BluetoothLEDevice, Windows.Devices.Bluetooth, ContentType = WindowsRuntime]
$null = [Windows.Devices.Bluetooth.GenericAttributeProfile.GattDeviceService, Windows.Devices.Bluetooth, ContentType = WindowsRuntime]
$null = [Windows.Devices.Enumeration.DeviceInformation, Windows.Devices.Enumeration, ContentType = WindowsRuntime]
$null = [Windows.Storage.Streams.DataReader, Windows.Storage.Streams, ContentType = WindowsRuntime]

$asTask = [System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and
    $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
} | Select-Object -First 1

function Wait-Operation($Operation, [Type]$Type) {
    $task = $asTask.MakeGenericMethod($Type).Invoke($null, @($Operation))
    if (-not $task.Wait(20000)) { throw 'No answer from the node in 20 seconds.' }
    $task.Result
}

$service = [Guid]'7b0c0001-5e7a-4c5b-9d3e-53a1c1b0e7d1'
$reading = [Guid]'7b0c0002-5e7a-4c5b-9d3e-53a1c1b0e7d1'
$uncached = [Windows.Devices.Bluetooth.BluetoothCacheMode]::Uncached

$selector = [Windows.Devices.Bluetooth.BluetoothLEDevice]::GetDeviceSelectorFromPairingState($true)
$paired = Wait-Operation ([Windows.Devices.Enumeration.DeviceInformation]::FindAllAsync($selector)) ([Windows.Devices.Enumeration.DeviceInformationCollection])
$node = $paired | Where-Object { $_.Name -eq 'Cloud node' } | Select-Object -First 1
if (-not $node) { throw 'The node is not paired with this computer.' }

$device = Wait-Operation ([Windows.Devices.Bluetooth.BluetoothLEDevice]::FromIdAsync($node.Id)) ([Windows.Devices.Bluetooth.BluetoothLEDevice])
try {
    $services = Wait-Operation ($device.GetGattServicesForUuidAsync($service, $uncached)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattDeviceServicesResult])
    if ($services.Status -ne 'Success' -or $services.Services.Count -eq 0) { throw "Service not found ($($services.Status))." }
    $found = Wait-Operation ($services.Services[0].GetCharacteristicsForUuidAsync($reading, $uncached)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattCharacteristicsResult])
    if ($found.Status -ne 'Success' -or $found.Characteristics.Count -eq 0) { throw "Reading not found ($($found.Status))." }

    for ($i = 0; $i -lt $Count; $i++) {
        if ($i) { Start-Sleep -Seconds 10 }
        $answer = Wait-Operation ($found.Characteristics[0].ReadValueAsync($uncached)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattReadResult])
        if ($answer.Status -ne 'Success') { throw "The node refused ($($answer.Status), $($answer.ProtocolError))." }
        $b = New-Object byte[] $answer.Value.Length
        [Windows.Storage.Streams.DataReader]::FromBuffer($answer.Value).ReadBytes($b)
        if ($b.Length -ne 33 -or $b[0] -ne 1) { throw "Unknown reading: $($b.Length) bytes, version $($b[0])." }
        [pscustomobject]@{
            Number = [BitConverter]::ToUInt32($b, 2); Uptime = [BitConverter]::ToUInt32($b, 6); Flags = '0x{0:x2}' -f $b[1]
            Celsius = [BitConverter]::ToInt16($b, 10) / 100; Humidity = [BitConverter]::ToUInt16($b, 12) / 100
            hPa = [BitConverter]::ToUInt32($b, 14) / 100; GasOhm = [BitConverter]::ToUInt32($b, 18)
            Red = [BitConverter]::ToUInt16($b, 22); Green = [BitConverter]::ToUInt16($b, 24)
            Blue = [BitConverter]::ToUInt16($b, 26); Infrared = [BitConverter]::ToUInt16($b, 28)
            BatteryMv = [BitConverter]::ToUInt16($b, 30); BatteryPercent = $b[32]
        }
    }
} finally {
    $device.Dispose()
}
