#Requires -Version 7
<#
.SYNOPSIS
    Перевіряє середовище, потрібне для роботи конвеєра й для розробки самого kit.
.DESCRIPTION
    Тонка обгортка над `bin/kit.exe env` (Rust, #254): друкує його звіт і повертає його код виходу. Перевірки, категорії
    («Конвеєр», «Процес», «Розробка kit»), тексти й коди виходу — у `rust/src/env_check.rs`; тут їх немає, тож скрипт
    лишається сталою точкою входу для документів, скілів і дозволів (`.claude/settings.json`).

    Читання й нічого більше: платформу не запускає, git-команд, що змінюють стан, не виконує, нічого не встановлює.
    Код виходу 1 — тільки коли провалилась перевірка категорії «Конвеєр».
.PARAMETER InstalledPluginsPath
    Реєстр плагінів, де шукається Уніка (і раннер). Параметр існує для тестів.
.PARAMETER RunnerPath
    Шлях до раннера; порожній — із встановлення Уніки за реєстром вище. Параметр існує для тестів.
.EXAMPLE
    pwsh -NoProfile -File tools/check-environment.ps1
#>
[CmdletBinding()]
param(
    [string]$InstalledPluginsPath,
    [string]$RunnerPath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$kitExe = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../bin/kit.exe'))
if (-not (Test-Path -LiteralPath $kitExe -PathType Leaf)) {
    [Console]::Error.WriteLine("check-environment: ERROR bin/kit.exe не знайдено: $kitExe")
    exit 1
}

# Кирилиця зі стандартного виводу kit.exe доходить до консолі лише при UTF-8.
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$kitArgs = [System.Collections.Generic.List[string]]::new()
$kitArgs.Add('env')
if ($InstalledPluginsPath) { $kitArgs.Add('-InstalledPluginsPath'); $kitArgs.Add($InstalledPluginsPath) }
if ($RunnerPath) { $kitArgs.Add('-RunnerPath'); $kitArgs.Add($RunnerPath) }

& $kitExe @kitArgs
exit $LASTEXITCODE
