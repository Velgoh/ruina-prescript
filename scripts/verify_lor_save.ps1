param(
    [Parameter(Mandatory = $true)][string]$SavePath,
    [Parameter(Mandatory = $true)][string]$ManagedDir
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $SavePath)) {
    Write-Error "Save file not found: $SavePath"
    exit 1
}
$asmPath = Join-Path $ManagedDir "Assembly-CSharp.dll"
if (-not (Test-Path -LiteralPath $asmPath)) {
    Write-Error "Assembly-CSharp.dll not found: $asmPath"
    exit 1
}

$script:inResolve = $false
[AppDomain]::CurrentDomain.add_AssemblyResolve({
    param($s, $a)
    if ($script:inResolve) { return $null }
    $script:inResolve = $true
    try {
        $name = ($a.Name -split ',')[0] + ".dll"
        if ($name -eq "mscorlib.dll" -or $name -like "System*") { return $null }
        $p = Join-Path $ManagedDir $name
        if (Test-Path -LiteralPath $p) {
            return [System.Reflection.Assembly]::LoadFrom($p)
        }
        return $null
    } finally {
        $script:inResolve = $false
    }
})

function Get-SdList($sd) {
    $res = New-Object System.Collections.ArrayList
    if ($null -eq $sd) { return $res }
    $e = $sd.GetEnumerator()
    while ($e.MoveNext()) {
        [void]$res.Add($e.Current)
    }
    return $res
}

$asm = [System.Reflection.Assembly]::LoadFrom($asmPath)
$bf = New-Object System.Runtime.Serialization.Formatters.Binary.BinaryFormatter

$fs = [System.IO.File]::OpenRead($SavePath)
try {
    $raw = $bf.Deserialize($fs)
} finally {
    $fs.Close()
}

$sdType = $asm.GetType("GameSave.SaveData", $true)
$sd = [Activator]::CreateInstance($sdType)
$sd.LoadFromSerializedData($raw)

if ($sd.GetDataType().ToString() -ne "Dictionary") {
    throw "Root SaveDataType is $($sd.GetDataType()), expected Dictionary"
}

$dic = $sd.GetDictionarySelf()
if ($null -eq $dic) {
    throw "GetDictionarySelf() returned null"
}

$requiredKeys = @(
    "_ver", "_iver", "inventory", "bookInventory", "floorList",
    "openedSephirah", "packageIdTable", "clearInfo", "usingBookInventory", "dropBox"
)
foreach ($k in $requiredKeys) {
    if (-not $dic.ContainsKey($k)) {
        throw "SaveData missing required key '$k'"
    }
}

$ver = $sd.GetString("_ver")
$iver = $sd.GetInt("_iver")
if ([string]::IsNullOrWhiteSpace($ver) -or $iver -le 0) {
    throw "Invalid _ver='$ver' or _iver=$iver"
}

$bookInv = $dic["bookInventory"].GetDictionarySelf()
$bookList = Get-SdList $bookInv["bookList"]
$bookIds = New-Object 'System.Collections.Generic.HashSet[int]'
$donorBookInsts = New-Object 'System.Collections.Generic.HashSet[int]'
$donorTargetByInst = @{}
$receiverDonorsByInst = @{}
$visitedBooks = 0
$attrPassives = 0

foreach ($bookSd in $bookList) {
    $visitedBooks++
    $bd = $bookSd.GetDictionarySelf()
    $inst = $bookSd.GetInt("instanceId")
    if ($inst -gt 0) {
        [void]$bookIds.Add($inst)
    }
    if ($bd -and $bd.ContainsKey("equipedpassivebookinstanceid")) {
        $donorTarget = $bookSd.GetInt("equipedpassivebookinstanceid")
        if ($inst -gt 0 -and $donorTarget -gt 0) {
            [void]$donorBookInsts.Add($inst)
            $donorTargetByInst[$inst] = $donorTarget
        }
    }
    $eqDonors = New-Object 'System.Collections.Generic.HashSet[int]'
    if ($bd -and $bd.ContainsKey("equipedbooklist")) {
        foreach ($dSd in (Get-SdList $bd["equipedbooklist"])) {
            $dInst = $dSd.GetIntSelf()
            if ($dInst -gt 0) {
                [void]$eqDonors.Add($dInst)
            }
        }
    }
    if ($eqDonors.Count -gt 0) {
        $receiverDonorsByInst[$inst] = $eqDonors
    }
    if ($bd -and $bd.ContainsKey("allpassiveList")) {
        $seenPassives = New-Object 'System.Collections.Generic.HashSet[string]'
        foreach ($ps in (Get-SdList $bd["allpassiveList"])) {
            $pd = $ps.GetDictionarySelf()
            if ($pd -and $pd.ContainsKey("passivecurrentid")) {
                $cidSd = $pd["passivecurrentid"]
                $passId = 0
                $pkgId = 2
                if ($cidSd.GetDataType().ToString() -eq "Dictionary") {
                    $passId = $cidSd.GetInt("_id")
                    $pkgId = $cidSd.GetInt("pid")
                } elseif ($cidSd.GetDataType().ToString() -eq "Int") {
                    $passId = $cidSd.GetIntSelf()
                }
                $prevId = 9999999
                if ($pd.ContainsKey("passiveprevid")) {
                    $prevSd = $pd["passiveprevid"]
                    if ($prevSd.GetDataType().ToString() -eq "Dictionary") {
                        $prevId = $prevSd.GetInt("_id")
                    } elseif ($prevSd.GetDataType().ToString() -eq "Int") {
                        $prevId = $prevSd.GetIntSelf()
                    }
                }
                if ($passId -gt 0 -and $passId -ne 9999999) {
                    $key = "${pkgId}:${passId}"
                    if (-not $seenPassives.Add($key)) {
                        throw "Duplicate active passive '$key' on book instanceId=$inst"
                    }
                    if ($prevId -eq 9999999) {
                        $recInst = $ps.GetInt("receivebookinstanceid")
                        $givInst = $ps.GetInt("givebookinstanceid")
                        if ($recInst -eq $inst -or -not $eqDonors.Contains($recInst)) {
                            throw "Book instanceId=$inst active passive $key has invalid receivebookinstanceid=$recInst (not in equipedbooklist)"
                        }
                        # LoR's SuccessionPassiveForReserved never overwrites givebookinstanceid on receiver slots
                        if ($givInst -le 0) {
                            throw "Book instanceId=$inst active passive $key has invalid givebookinstanceid=$givInst"
                        }
                        $attrPassives++
                    }
                }
            }
        }
    }
}

foreach ($entry in $receiverDonorsByInst.GetEnumerator()) {
    $recvInst = $entry.Key
    foreach ($dInst in $entry.Value) {
        if (-not $bookIds.Contains($dInst)) {
            throw "Book instanceId=$recvInst equipedbooklist references missing donor instanceId=$dInst"
        }
        if ($donorTargetByInst[$dInst] -ne $recvInst) {
            throw "Donor instanceId=$dInst equipedpassivebookinstanceid=$($donorTargetByInst[$dInst]) does not match receiver instanceId=$recvInst"
        }
    }
}

if ($visitedBooks -le 0) {
    throw "No books visited in bookInventory.bookList (enumerator failure)"
}

$floors = $dic["floorList"].GetDictionarySelf()
if (-not $floors.ContainsKey("kether")) {
    throw "floorList missing 'kether'"
}
$equippedBookInsts = New-Object 'System.Collections.Generic.HashSet[int]'
$visitedFloors = 0
$visitedEquippedUnits = 0
foreach ($floorEntry in $floors.GetEnumerator()) {
    $visitedFloors++
    $flDict = $floorEntry.Value.GetDictionarySelf()
    if (-not $flDict -or -not $flDict.ContainsKey("unitList")) { continue }
    foreach ($unitSd in (Get-SdList $flDict["unitList"])) {
        $eqInst = $unitSd.GetInt("bookInstanceId")
        if ($eqInst -gt 0) {
            $visitedEquippedUnits++
            if (-not $bookIds.Contains($eqInst)) {
                throw "Floor $($floorEntry.Key) unit references missing bookInstanceId=$eqInst"
            }
            if (-not $equippedBookInsts.Add($eqInst)) {
                throw "Duplicate equipped bookInstanceId=$eqInst across librarians/floors"
            }
            if ($donorBookInsts.Contains($eqInst)) {
                throw "Book instanceId=$eqInst is both equipped and attributed as passive donor"
            }
        }
    }
}

if ($visitedFloors -le 0) {
    throw "No floors visited in floorList"
}

$inv = $dic["inventory"].GetDictionarySelf()
$visitedInventoryCards = 0
foreach ($cardSd in (Get-SdList $inv["cardList"])) {
    $visitedInventoryCards++
    if ($cardSd.GetInt("num") -lt 0) {
        throw "Negative card count in inventory.cardList"
    }
}

if ($visitedInventoryCards -le 0) {
    throw "No cards visited in inventory.cardList (enumerator failure)"
}

Write-Output "DOTNET_LOR_VERIFY_OK: keys=$($dic.Count), ver=$ver, iver=$iver, books=$visitedBooks, floors=$visitedFloors, invCards=$visitedInventoryCards, eqUnits=$visitedEquippedUnits, attrPassives=$attrPassives"
