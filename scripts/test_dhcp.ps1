$ErrorActionPreference='Stop'
# Load only the pure parser. Never start a real capture in the test job.
$trace=Join-Path $PSScriptRoot 'trace_dhcp.ps1'
$errors=$null
$ast=[System.Management.Automation.Language.Parser]::ParseFile($trace,[ref]$null,[ref]$errors)
if ($errors) { throw $errors[0] }
$parser=$ast.Find({param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq 'Get-Handshake'},$false)
. ([scriptblock]::Create($parser.Extent.Text))
$file=[IO.Path]::GetTempFileName()
try {
    # Minimal enhanced packet blocks with DHCP options after a padding byte.
    $stream=[Collections.Generic.List[byte]]::new()
    foreach ($type in 1,2,3,5,3,6) {
        $block=[byte[]]::new(280)
        $block[0]=6
        [BitConverter]::GetBytes([int]280).CopyTo($block,4)
        [BitConverter]::GetBytes([int]245).CopyTo($block,20)
        [BitConverter]::GetBytes([int]245).CopyTo($block,24)
        $block[32]=[byte]($stream.Count -ge 1120)
        ([byte[]](2,3,4,5,6,7)).CopyTo($block,56)
        ([byte[]](99,130,83,99,0,53,1,$type,255)).CopyTo($block,264)
        [BitConverter]::GetBytes([int]280).CopyTo($block,276)
        $stream.AddRange($block)
    }
    [IO.File]::WriteAllBytes($file,$stream.ToArray())
    $all=@(Get-Handshake $file '02-03-04-05-06-07' 'Bridge')
    if (($all.Message -join ',') -ne 'Discover,Offer,Request,Ack,Request,Nak' -or
        $all[0].Transaction -eq $all[4].Transaction) { throw 'Incorrect DHCP transaction decoding' }
    if (@(Get-Handshake $file '02-03-04-05-06-08' 'Bridge').Count) { throw 'Wrong MAC included' }
} finally { Remove-Item -LiteralPath $file }
'DHCP handshake, direct request and MAC filtering passed.'
