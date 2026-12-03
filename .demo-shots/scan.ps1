param(
    [string]$Path,
    [string]$Axis = "v",
    [int]$Fixed = 400,
    [int]$From = 0,
    [int]$To = 900
)
Add-Type -AssemblyName System.Drawing
$b = [System.Drawing.Bitmap]::FromFile((Resolve-Path $Path))
$prev = ""
if ($Axis -eq "v") {
    for ($y = $From; $y -lt $To; $y++) {
        $c = $b.GetPixel($Fixed, $y)
        $k = "$($c.R),$($c.G),$($c.B)"
        if ($k -ne $prev) { Write-Host "$y $k"; $prev = $k }
    }
} else {
    for ($x = $From; $x -lt $To; $x++) {
        $c = $b.GetPixel($x, $Fixed)
        $k = "$($c.R),$($c.G),$($c.B)"
        if ($k -ne $prev) { Write-Host "$x $k"; $prev = $k }
    }
}
$b.Dispose()
