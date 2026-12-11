$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$disks = @(Get-CimInstance Win32_DiskDrive)
if ($env:ARKE_DEVICE_PAGE -eq 'list') {
    $models = @(foreach ($disk in $disks) {
        $pnp = Get-PnpDevice -InstanceId $disk.PNPDeviceID -ErrorAction SilentlyContinue
        if ($disk.Model -eq $env:ARKE_DEVICE_MODEL -or $pnp.FriendlyName -eq $env:ARKE_DEVICE_MODEL) {
            @{ name = $disk.Model; id = $disk.PNPDeviceID; number = $disk.Index; serial = ([string]$disk.SerialNumber).Trim() }
        }
    })
    ConvertTo-Json -InputObject $models -Compress
    return
}
$disk = $disks | Where-Object PNPDeviceID -eq $env:ARKE_DEVICE_ID | Select-Object -First 1
if (!$disk) { throw [IO.IOException]::new([ComponentModel.Win32Exception]::new(1167).Message) }
function field($name, $value) {
    if ($null -ne $value -and [string]$value -ne '') { @{ label = $name; value = ($value -join "`n") } }
}
$rows = @(switch ($env:ARKE_DEVICE_PAGE) {
    'general' {
        field 'col.name' $disk.Model
        field 'props.vendor' $disk.Manufacturer
        field 'props.status' $disk.Status
        field 'device.serial' $disk.SerialNumber
        field 'props.capacity' $disk.Size
        field 'PnP ID' $disk.PNPDeviceID
    }
    'volumes' {
        $storage = Get-Disk -Number $disk.Index
        field 'device.partition_style' $storage.PartitionStyle
        field 'props.capacity' $storage.Size
        foreach ($part in Get-Partition -DiskNumber $disk.Index) {
            $volume = $part | Get-Volume -ErrorAction SilentlyContinue
            $label = ('#{0}  {1} {2}' -f $part.PartitionNumber, (($part.AccessPaths -notmatch '^\\\\\?') -join ', '), $volume.FileSystemLabel).Trim()
            field $label ([string]$part.Size + ' B  ' + $volume.FileSystem)
        }
    }
    'driver' {
        $driver = Get-CimInstance Win32_PnPSignedDriver -Filter "DeviceClass = 'DISKDRIVE'" |
            Where-Object DeviceID -eq $disk.PNPDeviceID | Select-Object -First 1
        field 'props.vendor' $driver.DriverProviderName
        field 'device.version' $driver.DriverVersion
        if ($driver.DriverDate) { field 'time.date' $driver.DriverDate.ToShortDateString() }
        field 'INF' $driver.InfName
        field 'device.signer' $driver.Signer
    }
    'details' {
        foreach ($prop in Get-PnpDeviceProperty -InstanceId $disk.PNPDeviceID | Sort-Object KeyName) {
            field $prop.KeyName $prop.Data
        }
    }
    'events' {
        Get-WinEvent -LogName 'Microsoft-Windows-Kernel-PnP/Configuration' |
            Where-Object { $_.Properties.Value -contains $disk.PNPDeviceID } |
            Select-Object -First 32 | ForEach-Object { field ($_.TimeCreated.ToString('g') + ' · ' + $_.Id) $_.Message }
    }
})
ConvertTo-Json -InputObject $rows -Compress
