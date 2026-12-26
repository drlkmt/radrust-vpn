param([Parameter(Mandatory=$true)][string]$Exe)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$exe = (Resolve-Path -LiteralPath $Exe).Path
$workspace = (Get-Location).Path
$root = Join-Path $workspace ('.e2e\psi-' + [DateTimeOffset]::Now.ToUnixTimeMilliseconds())
$serverDir = Join-Path $root 'server'
$aliceDir = Join-Path $root 'alice'
$bobDir = Join-Path $root 'bob'
New-Item -ItemType Directory -Force -Path $root | Out-Null
$hubPort = 42851; $alicePort = 42861; $bobPort = 42862
$procs = [System.Collections.Generic.List[object]]::new()

function Start-Node([string]$name, [string[]]$arguments) {
  $out = Join-Path $root "$name.out.log"
  $err = Join-Path $root "$name.err.log"
  $p = Start-Process -FilePath $exe -ArgumentList $arguments -PassThru -WindowStyle Hidden -RedirectStandardOutput $out -RedirectStandardError $err
  $procs.Add([pscustomobject]@{ Name=$name; Process=$p; Out=$out; Err=$err })
  return $p
}
function Show-Logs {
  foreach ($n in $procs) {
    Write-Host "--- $($n.Name) stdout ---"
    if (Test-Path -LiteralPath $n.Out) { Get-Content -Raw -LiteralPath $n.Out -Encoding UTF8 }
    Write-Host "--- $($n.Name) stderr ---"
    if (Test-Path -LiteralPath $n.Err) { Get-Content -Raw -LiteralPath $n.Err -Encoding UTF8 }
  }
}
function Assert([bool]$cond, [string]$message) { if (-not $cond) { throw "ASSERT: $message" } }
function Runtime([string]$dir) { Get-Content -Raw -LiteralPath (Join-Path $dir 'runtime.json') -Encoding UTF8 | ConvertFrom-Json }
function Api([string]$dir, [string]$route, $token, $method='GET', $body=$null) {
  $rt = Runtime $dir
  if ([string]::IsNullOrEmpty($token)) { $token = $rt.ui_token }
  $headers = @{}
  if ($token -ne 'omit') { $headers['X-RadRust-Token'] = $token }
  $params = @{ UseBasicParsing=$true; Uri="http://127.0.0.1:$($rt.ui_port)$route"; Headers=$headers; Method=$method; TimeoutSec=5 }
  if (-not [string]::IsNullOrEmpty($body)) { $params['ContentType']='application/json; charset=utf-8'; $params['Body']=[System.Text.Encoding]::UTF8.GetBytes($body) }
  return Invoke-WebRequest @params
}
function Status([string]$dir) { ((Api $dir '/api/status' '').Content | ConvertFrom-Json) }
function Wait-For([string]$label, [scriptblock]$probe, [int]$seconds=15) {
  $deadline = [DateTime]::UtcNow.AddSeconds($seconds)
  $last = $null
  while ([DateTime]::UtcNow -lt $deadline) {
    try { $r = & $probe; if ($r) { return $r } } catch { $last = $_.Exception.Message }
    Start-Sleep -Milliseconds 150
  }
  throw "timeout waiting for $label ($last)"
}

try {
  $init = & $exe server init --name 'Домашний офис' --listen "127.0.0.1:$hubPort" --state $serverDir
  Assert ($LASTEXITCODE -eq 0) 'server init exit code'
  $initText = ($init -join "`n")
  $tokenMatch = [regex]::Match($initText, 'rrv1\.\S+')
  Assert $tokenMatch.Success 'invite printed'
  $invite = $tokenMatch.Value
  Write-Host "invite length: $($invite.Length)"

  $null = Start-Node 'hub' @('server','run','--state',$serverDir)
  Start-Sleep -Milliseconds 450
  $null = Start-Node 'alice' @('up','--invite',$invite,'--name','Алиса','--state',$aliceDir,'--ui-port',[string]$alicePort,'--no-tun')
  $null = Start-Node 'bob' @('up','--invite',$invite,'--name','Боб','--state',$bobDir,'--ui-port',[string]$bobPort,'--no-tun')

  $a = Wait-For 'Alice connected' { if (Test-Path (Join-Path $aliceDir 'runtime.json')) { $s=Status $aliceDir; if ($s.state -eq 'connected') { return $s } } }
  $b = Wait-For 'Bob connected' { if (Test-Path (Join-Path $bobDir 'runtime.json')) { $s=Status $bobDir; if ($s.state -eq 'connected') { return $s } } }
  Write-Host "connected: $($a.displayName) $($a.assignedIp) | $($b.displayName) $($b.assignedIp)"
  Assert ($a.networkName -eq 'Домашний офис') 'UTF-8 network name preserved'
  Assert ($a.assignedIp -eq '10.66.0.1') 'Alice got first address'
  Assert ($b.assignedIp -eq '10.66.0.2') 'Bob got second address'
  Assert ($a.tun.requested -eq $false -and $a.tun.ready -eq $false) 'control-only mode reported'

  $a = Wait-For 'Alice sees Bob' { $s=Status $aliceDir; if ($s.peers.Count -eq 1 -and $s.peers[0].name -eq 'Боб') { return $s } }
  $b = Wait-For 'Bob sees Alice' { $s=Status $bobDir; if ($s.peers.Count -eq 1 -and $s.peers[0].name -eq 'Алиса') { return $s } }
  Assert ($a.peers[0].ip -eq '10.66.0.2') 'Alice sees Bob virtual IP'
  Assert ($b.peers[0].ip -eq '10.66.0.1') 'Bob sees Alice virtual IP'
  Write-Host 'roster updates received in both dashboards'

  $got401 = $false
  try { $null = Api $aliceDir '/api/status' 'omit' } catch { if ([int]$_.Exception.Response.StatusCode -eq 401) { $got401 = $true } }
  Assert $got401 'missing token is rejected with 401'
  $got401 = $false
  try { $null = Api $aliceDir '/api/status' 'deadbeef' } catch { if ([int]$_.Exception.Response.StatusCode -eq 401) { $got401 = $true } }
  Assert $got401 'wrong token is rejected with 401'
  $inviteAgain = (Api $aliceDir '/api/invite' '').Content | ConvertFrom-Json
  Assert ($inviteAgain.invite -eq $invite) 'invite share round trip'
  $index = Api $aliceDir '/' ''
  Assert ($index.Content -match 'RadRust' -and $index.Content -notmatch '\{\{TOKEN\}\}') 'dashboard HTML rendered with token'
  Assert ($index.Content -match 'Content-Security-Policy' -or $index.Headers['Content-Security-Policy']) 'CSP header present'
  Assert ((Api $aliceDir '/app.js' '').StatusCode -eq 200) 'app.js served'
  Assert ((Api $aliceDir '/style.css' '').StatusCode -eq 200) 'style.css served'
  Assert ((Api $aliceDir '/logo.svg' '').StatusCode -eq 200) 'logo.svg served'
  Write-Host 'dashboard HTTP, token protection and assets ok'

  Write-Host '--- CLI status ---'
  $statusText = (& $exe status --state $aliceDir) -join "`n"
  Assert ($LASTEXITCODE -eq 0) 'status CLI exit'
  Write-Host $statusText
  Assert ($statusText -match 'подключено' -and $statusText -match 'Боб') 'status CLI shows live state and peer'
  $jsonStatus = (& $exe status --state $aliceDir --json) -join "`n"
  Assert ($LASTEXITCODE -eq 0) 'status --json exit'
  $j = $jsonStatus | ConvertFrom-Json
  Assert ($j.displayName -eq 'Алиса' -and $j.peers.Count -eq 1) 'status --json is parseable'

  $bye = Api $aliceDir '/api/disconnect' '' 'POST' '{}'
  Assert ($bye.StatusCode -eq 202) 'disconnect accepted'
  Wait-For 'Alice runtime cleaned up' { -not (Test-Path (Join-Path $aliceDir 'runtime.json')) } 8 | Out-Null
  $b = Wait-For 'Bob sees Alice leave' { $s=Status $bobDir; if ($s.peers.Count -eq 0) { return $s } }
  Assert ($b.state -eq 'connected') 'Bob remains connected after Alice leaves'
  Write-Host 'Alice disconnected; Bob is still connected and roster is empty'
  $null = Api $bobDir '/api/disconnect' '' 'POST' '{}'
  Wait-For 'Bob runtime cleaned up' { -not (Test-Path (Join-Path $bobDir 'runtime.json')) } 8 | Out-Null
  Write-Host 'BOB DISCONNECT CLEAN'
  Write-Host "root=$root"
  Write-Host 'OK: PowerShell end-to-end passed'
} catch {
  Write-Host "E2E FAILED: $($_.Exception.Message)"
  Show-Logs
  exit 1
} finally {
  foreach ($n in $procs) { if (-not $n.Process.HasExited) { try { $n.Process.Kill() } catch {} } }
}
