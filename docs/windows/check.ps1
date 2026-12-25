# Reports how the VM looks from inside Windows on COM1.
$p = New-Object System.IO.Ports.SerialPort 'COM1',115200
$p.Open()
function Say($t) { ($t | Out-String -Width 160).TrimEnd() -split "`r?`n" | ForEach-Object { $p.Write("$_`r`n") } }
Say '=== SHARPNESSVM CHECK START ==='
Say (Get-CimInstance Win32_OperatingSystem | Select-Object Caption,Version,BuildNumber,OSLanguage,TotalVisibleMemorySize | Format-List)
Say "CPUs: $env:NUMBER_OF_PROCESSORS  Date: $(Get-Date -Format s)"
Say (Get-Disk | Format-Table Number,FriendlyName,BusType,PartitionStyle,Size)
Say (Get-PnpDevice -PresentOnly | Where-Object Status -ne 'OK' | Format-Table Status,Class,FriendlyName,InstanceId)
Say (Get-NetAdapter | Format-Table Name,InterfaceDescription,Status,LinkSpeed)
Say (Get-NetIPAddress -AddressFamily IPv4 | Format-Table IPAddress,InterfaceAlias)
try { $r = Invoke-WebRequest -UseBasicParsing 'http://www.msftconnecttest.com/connecttest.txt' -TimeoutSec 30; Say "Internet: $($r.StatusCode) $($r.Content)" } catch { Say "Internet: FAILED $_" }
Say '=== SHARPNESSVM CHECK END ==='
$p.Close()
