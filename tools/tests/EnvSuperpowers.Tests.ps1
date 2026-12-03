#Requires -Version 7
# kit env: рядок [!] про увімкнений superpowers (#278). Джерело — enabledPlugins у settings.json (user/project/local);
# домашню теку підміняє USERPROFILE дочірнього процесу, корінь репозиторію — git init у тимчасовій теці.
BeforeAll {
    Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
    $script:KitExe = Join-Path $PSScriptRoot '../../bin/kit.exe' | Convert-Path
    $script:Runner = (Resolve-Path "$PSScriptRoot/fixtures/runner/v8-runner.cmd").Path

    function script:Invoke-EnvSp {
        param([string]$HomeSettings, [string]$ProjectSettings, [switch]$CacheOnly)
        $root = Join-Path $TestDrive ([guid]::NewGuid().ToString('N'))
        $home_ = Join-Path $root 'home'
        $repo = Join-Path $root 'repo'
        New-Item -ItemType Directory -Force -Path (Join-Path $home_ '.claude'), (Join-Path $repo '.claude') | Out-Null
        if ($CacheOnly) { New-Item -ItemType Directory -Force -Path (Join-Path $home_ '.claude/plugins/cache/m/superpowers/1.0') | Out-Null }
        if ($HomeSettings) { Set-Content -LiteralPath (Join-Path $home_ '.claude/settings.json') -Value $HomeSettings -Encoding UTF8 }
        if ($ProjectSettings) { Set-Content -LiteralPath (Join-Path $repo '.claude/settings.json') -Value $ProjectSettings -Encoding UTF8 }
        git -C $repo init -q 2>&1 | Out-Null
        $reg = New-KitFakeUnicaRegistry -Version '0.16.0'
        $prevHome = $env:USERPROFILE
        $prevEnc = [Console]::OutputEncoding
        Push-Location $repo
        try {
            $env:USERPROFILE = $home_
            [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
            $out = & $script:KitExe env -InstalledPluginsPath $reg -RunnerPath $script:Runner 2>&1 | Out-String
            $code = $LASTEXITCODE
        } finally {
            Pop-Location
            $env:USERPROFILE = $prevHome
            [Console]::OutputEncoding = $prevEnc
        }
        [pscustomobject]@{ ExitCode = $code; Output = $out }
    }
}

Describe 'kit env: superpowers' {
    It 'увімкнено в user: [!] з іменем і командою вимкнення; код виходу той самий, що без нього' {
        $base = Invoke-EnvSp
        $r = Invoke-EnvSp -HomeSettings '{"enabledPlugins":{"superpowers@claude-plugins-official":true}}'
        $r.Output | Should -BeLike '*[[]!] Плагін superpowers*user*claude plugin disable superpowers@claude-plugins-official*'
        $r.ExitCode | Should -Be $base.ExitCode -Because $r.Output
    }
    It 'false — рядка немає' {
        (Invoke-EnvSp -HomeSettings '{"enabledPlugins":{"superpowers@m":false}}').Output | Should -Not -BeLike '*superpowers*'
    }
    It 'лише кеш без enabledPlugins — рядка немає' {
        (Invoke-EnvSp -CacheOnly).Output | Should -Not -BeLike '*superpowers*'
    }
    It 'зламаний JSON — рядка немає, env не падає' {
        $r = Invoke-EnvSp -HomeSettings '{ "enabledPlugins": '
        $r.Output | Should -Not -BeLike '*superpowers*'
        $r.Output | Should -BeLike '*Середовище v8storagekit*'
    }
    It 'увімкнено в project .claude/settings.json — рядок зі scope project' {
        $r = Invoke-EnvSp -ProjectSettings '{"enabledPlugins":{"superpowers@m":true}}'
        $r.Output | Should -BeLike '*[[]!] Плагін superpowers*project*'
    }
}
