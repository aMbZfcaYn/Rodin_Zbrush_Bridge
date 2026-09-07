$ErrorActionPreference = "Stop"

function Assert-True {
    param(
        [Parameter(Mandatory = $true)] [bool] $Condition,
        [Parameter(Mandatory = $true)] [string] $Message
    )

    if (-not $Condition) {
        throw $Message
    }
}

function Assert-ExactKeys {
    param(
        [Parameter(Mandatory = $true)] [hashtable] $Value,
        [Parameter(Mandatory = $true)] [string[]] $Keys,
        [Parameter(Mandatory = $true)] [string] $Context
    )

    $actual = @($Value.Keys | Sort-Object)
    $expected = @($Keys | Sort-Object)
    $difference = @(Compare-Object -ReferenceObject $expected -DifferenceObject $actual)
    Assert-True ($difference.Count -eq 0) "$Context keys differ: $($difference | Out-String)"
}

function Read-Fixture {
    param([Parameter(Mandatory = $true)] [string] $Path)

    return Get-Content -Raw -LiteralPath $Path | ConvertFrom-Json -AsHashtable
}

$fixtureRoot = Join-Path $PSScriptRoot "v1"
$jsonFiles = @(Get-ChildItem -LiteralPath $fixtureRoot -Recurse -File -Filter "*.json")
Assert-True ($jsonFiles.Count -eq 12) "Expected exactly twelve Phase 0-4 JSON fixtures"

foreach ($file in $jsonFiles) {
    $null = Read-Fixture $file.FullName
}

$contract = Read-Fixture (Join-Path $fixtureRoot "contract.json")
Assert-True ($contract.protocol -eq "rodin.zbrush.public/v1") "Unexpected protocol identifier"
Assert-True ($contract.gate_status -eq "passed_for_development_with_deferred_validations") "Unexpected Phase 0 development gate status"
Assert-True ($contract.gate_policy.source -eq "user_decision_2026-08-25") "Gate deferral provenance drifted"
Assert-True ($contract.gate_policy.development_progression -eq "allowed") "Deferred validations must remain non-blocking for development"
Assert-True ($contract.gate_policy.official_support_and_release -eq "blocked_until_deferred_validations_pass") "Deferred validations must still block formal support and release"
Assert-True ($contract.gate_policy.deferred_validations.Count -eq 2) "Expected exactly two deferred validations"
Assert-True ($contract.connection.bridge_bind -eq "127.0.0.1") "Bridge bind must remain loopback-only"
Assert-True ($contract.connection.allowed_origins.Count -eq 1) "Production Origin allowlist must be explicit"
Assert-True ($contract.connection.allowed_origins[0] -eq "https://hyper3d.ai") "Unexpected production Origin"
Assert-True ($contract.connection.development_port_assignment.source -eq "user_decision_2026-08-25") "Development port decision provenance drifted"
Assert-True ($contract.connection.development_port_assignment.temporary_product_lane -eq "blender") "Development must temporarily use the Blender product lane"
Assert-True ($contract.connection.development_port_assignment.base_port -eq 61863) "Unexpected development base port"
Assert-True ($contract.connection.development_port_assignment.first -eq 61863) "Unexpected development first port"
Assert-True ($contract.connection.development_port_assignment.last -eq 61872) "Unexpected development last port"
Assert-True ($contract.connection.development_port_assignment.attempts -eq 10) "Development discovery window must contain ten ports"
Assert-True ($contract.connection.development_port_assignment.status -eq "temporary_development_only") "Development port assignment must remain temporary"
Assert-True ($contract.connection.development_port_assignment.formal_zbrush_assignment -eq "deferred_to_post_development_official_test") "Formal ZBrush assignment must remain deferred"
Assert-True ($contract.connection.observed_browser_scan.attempts -eq 10) "Observed browser scan must preserve base + 0..9"
Assert-True ($contract.browser_compatibility.scope -eq "connection") "Browser compatibility must be connection-scoped"
Assert-True (-not ($contract.browser_snapshot.observed_addon_titles -contains "ZBrush")) "Browser snapshot must not claim an unobserved ZBrush entry"
$publicEvents = @($contract.events.Keys | Sort-Object)
$expectedPublicEvents = @("fetch_material_config", "fetch_sim_ready", "fetch_task", "ping_client", "send_model" | Sort-Object)
Assert-True (@(Compare-Object $expectedPublicEvents $publicEvents).Count -eq 0) "Public event set drifted"
foreach ($forbidden in $contract.publicly_forbidden_events) {
    Assert-True (-not $contract.events.ContainsKey($forbidden)) "Forbidden public event was exposed: $forbidden"
}

$direct = Read-Fixture (Join-Path $fixtureRoot "flows/01-connection-and-direct-publish.json")
$directMessages = @($direct.messages | ForEach-Object { $_.message })
$probeResponse = $directMessages | Where-Object { $_.type -eq "send_model_return" -and $_.data -eq "Fail" } | Select-Object -First 1
Assert-ExactKeys $probeResponse @("type", "sid", "data") "Probe response"
Assert-True ($null -eq $probeResponse.sid) "Probe response SID must be null"

$materialResponse = $directMessages | Where-Object { $_.type -eq "fetch_material_config_return" } | Select-Object -First 1
Assert-True ($materialResponse.config.model -eq "obj") "fetch_material_config must return model=obj"
Assert-True (-not $materialResponse.config.ContainsKey("simReadyOn")) "fetch_material_config must omit simReadyOn"
Assert-True (-not $materialResponse.config.ContainsKey("simAttributes")) "fetch_material_config must omit simAttributes"

$taskFlow = Read-Fixture (Join-Path $fixtureRoot "flows/02-task-roundtrip.json")
$taskMessages = @($taskFlow.messages | ForEach-Object { $_.message })
$noTask = $taskMessages | Where-Object { $_.type -eq "fetch_task_return" -and $null -eq $_.task } | Select-Object -First 1
Assert-ExactKeys $noTask @("type", "task") "No-task response"
$task = ($taskMessages | Where-Object { $_.type -eq "fetch_task_return" -and $null -ne $_.task } | Select-Object -First 1).task
Assert-True ($task.id -eq "phase0-task-001") "Task fixture ID drifted"
foreach ($required in $contract.task_payload.required) {
    Assert-True ($task.ContainsKey($required)) "Task fixture is missing required field: $required"
}
foreach ($required in $contract.task_config.bridge_normalized_required) {
    Assert-True ($task.config.ContainsKey($required)) "Task config is missing required field: $required"
}
$qualityRanges = $contract.task_config.quality_ranges
Assert-True ($qualityRanges.minimum -eq 1000) "Quality minimum drifted"
Assert-True ($qualityRanges.raw_semantics -eq "triangle_faces") "Raw topology semantics drifted"
Assert-True ($qualityRanges.by_generation["gen-1.5"].Raw -eq 200000) "Gen 1.5 Raw quality maximum drifted"
Assert-True ($qualityRanges.by_generation["gen-1.5"].Quad -eq 100000) "Gen 1.5 Quad quality maximum drifted"
Assert-True ($qualityRanges.by_generation["gen-2"].Raw -eq 1000000) "Gen 2 Raw quality maximum drifted"
Assert-True ($qualityRanges.by_generation["gen-2"].Quad -eq 1000000) "Gen 2 Quad quality maximum drifted"
Assert-True ($qualityRanges.by_generation["gen-2.5"].Raw -eq 1000000) "Gen 2.5 Raw quality maximum drifted"
Assert-True ($qualityRanges.by_generation["gen-2.5"].Quad -eq 200000) "Gen 2.5 Quad quality maximum drifted"
$extremeHighRaw = $qualityRanges.effort_overrides["gen-2.5-extreme-high"].Raw
Assert-True ($extremeHighRaw.adjustable_maximum -eq 2000000) "Gen 2.5 extreme-high Raw adjustable maximum drifted"
Assert-True ($extremeHighRaw.fixed_presets.Count -eq 1) "Gen 2.5 extreme-high Raw fixed preset count drifted"
Assert-True ($extremeHighRaw.fixed_presets[0] -eq 10000000) "Gen 2.5 extreme-high Raw 10M preset drifted"

$liveness = Read-Fixture (Join-Path $fixtureRoot "flows/03-liveness.json")
$livenessMessages = @($liveness.messages | ForEach-Object { $_.message })
$pong = $livenessMessages | Where-Object { $_.type -eq "ping_client_return" } | Select-Object -First 1
Assert-ExactKeys $pong @("type", "status") "Ping response"
Assert-True ($pong.status -ceq "ok") "Ping response status must strictly equal lowercase ok"

$simReady = Read-Fixture (Join-Path $fixtureRoot "flows/04-simready-default.json")
for ($index = 0; $index -lt $simReady.messages.Count; $index += 2) {
    $request = $simReady.messages[$index].message
    $response = $simReady.messages[$index + 1].message
    Assert-True ($response.type -eq "default") "fetch_sim_ready must fall through to default"
    Assert-True (($response.data | ConvertTo-Json -Compress) -ceq ($request | ConvertTo-Json -Compress)) "default must wrap the exact original request object"
}

$failures = Read-Fixture (Join-Path $fixtureRoot "cases/send-model-failures.json")
foreach ($case in $failures.cases) {
    Assert-ExactKeys $case.response @("type", "sid", "data") "Failure response $($case.name)"
    Assert-True ($case.response.data -eq "Fail") "Failure response must use data=Fail"
}

$nested = Read-Fixture (Join-Path $fixtureRoot "cases/nested-result-files.json")
foreach ($case in $nested.cases) {
    Assert-True ($case.request.data.files.ContainsKey("pbr")) "Nested files must include pbr"
    Assert-True ($case.request.data.files.ContainsKey("shaded")) "Nested files must include shaded"
}

$payloads = @()
$payloads += $direct.messages[4].message.data.files
$payloads += $taskFlow.messages[2].message.data.files
$payloads += $task.image
foreach ($case in $nested.cases) {
    $payloads += $case.request.data.files.pbr
    $payloads += $case.request.data.files.shaded
}

foreach ($payload in $payloads) {
    $bytes = [Text.Encoding]::UTF8.GetBytes([string] $payload.content)
    $actualMd5 = [Convert]::ToHexString([Security.Cryptography.MD5]::HashData($bytes)).ToLowerInvariant()
    Assert-True ($actualMd5 -ceq $payload.md5) "MD5 drift for $($payload.filename ?? $payload.format)"
}

$browserIsolation = Read-Fixture (Join-Path $fixtureRoot "cases/browser-isolation.json")
$firefox = $browserIsolation.connections | Where-Object { $_.id -eq "firefox-a" }
$chrome = $browserIsolation.connections | Where-Object { $_.id -eq "chrome-b" }
$safari = $browserIsolation.connections | Where-Object { $_.id -eq "safari-c" }
Assert-True ($firefox.returned_task_type -eq "OneClick") "Firefox fallback drifted"
Assert-True ($safari.returned_task_type -eq "OneClick") "Safari fallback drifted"
Assert-True ($chrome.returned_task_type -eq "Manual") "Chrome connection was contaminated"

$conditionCandidate = Read-Fixture (Join-Path $fixtureRoot "cases/condition-glb-candidate.json")
Assert-True ($conditionCandidate.status -eq "not_accepted_until_real_browser_obj_probe_is_resolved") "Condition candidate must remain blocked"
Assert-True ($contract.condition_policy.obj_status -eq "deferred_to_full_test_non_blocking_for_development") "OBJ condition validation must remain deferred without blocking development"
Assert-True ($contract.condition_policy.deferral_source -eq "user_decision_2026-08-25") "Condition deferral provenance drifted"
Assert-True ($contract.condition_policy.full_test_requirements.Count -eq 5) "Full condition test requirements drifted"

$phase4Task = (Read-Fixture (Join-Path $fixtureRoot "cases/task-business-fields.json")).task
Assert-ExactKeys $phase4Task @("type", "id", "prompt", "config", "image", "condition") "Phase 4 task"
foreach ($required in $contract.task_config.bridge_normalized_required) {
    Assert-True ($phase4Task.config.ContainsKey($required)) "Phase 4 task config is missing required field: $required"
}
Assert-True ($phase4Task.config.model -eq "obj") "Phase 4 task must remain importable by ZBrush"
Assert-True (-not $phase4Task.config.ContainsKey("simReadyOn")) "Phase 4 task must not claim SimReady"

$gen25XHighTask = (Read-Fixture (Join-Path $fixtureRoot "cases/task-gen25-xhigh-10m.json")).task
Assert-ExactKeys $gen25XHighTask @("type", "id", "prompt", "config", "image", "condition") "Gen 2.5 extreme-high 10M task"
foreach ($required in $contract.task_config.bridge_normalized_required) {
    Assert-True ($gen25XHighTask.config.ContainsKey($required)) "Gen 2.5 extreme-high 10M config is missing required field: $required"
}
Assert-True ($gen25XHighTask.config.polygons -ceq "Raw") "10M preset must use Raw triangle topology"
Assert-True ($gen25XHighTask.config.quality -eq 10000000) "10M preset quality drifted"
Assert-True ($gen25XHighTask.config.brilliant_mode -ceq "gen-2.5-extreme-high") "10M preset effort drifted"

$phase4TextTask = (Read-Fixture (Join-Path $fixtureRoot "cases/task-text-fields.json")).task
Assert-ExactKeys $phase4TextTask @("type", "id", "prompt", "config", "image", "condition") "Phase 4 text task"
Assert-True ($phase4TextTask.config.textTo -eq $true) "Phase 4 text task must set textTo=true"
Assert-True ($phase4TextTask.prompt.Length -gt 0) "Phase 4 text task prompt must not be empty"
Assert-True ($phase4TextTask.prompt -ceq $phase4TextTask.config.text) "Top-level and config text prompts must match"
Assert-True ($phase4TextTask.image.Count -eq 0) "Phase 4 text task must not reuse image inputs"

Write-Output "Validated $($jsonFiles.Count) Phase 0-4 JSON fixtures."
