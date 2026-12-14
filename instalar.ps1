#Requires -Version 5.1
<#
.SYNOPSIS
    Instala ou desinstala o WinTask (executável standalone) no perfil do usuário atual,
    com opção de substituir o Gerenciador de Tarefas padrão do Windows (clique direito na
    barra de tarefas e Ctrl+Shift+Esc).
.PARAMETER SemCompilar
    Usa o binário já compilado em target\release\wintask.exe sem executar `cargo build --release`.
.PARAMETER SemPath
    Não adiciona a pasta de instalação ao PATH do usuário.
.PARAMETER SemAtalho
    Não cria atalho no Menu Iniciar do usuário.
.PARAMETER SubstituirTaskMgr
    Registra o WinTask como substituto do taskmgr.exe via Image File Execution Options (pede UAC).
.PARAMETER RestaurarTaskMgr
    Remove o redirecionamento do taskmgr.exe e restaura o Gerenciador de Tarefas padrão do Windows (pede UAC).
.PARAMETER Desinstalar
    Restaura o taskmgr.exe (se substituído pelo WinTask) e remove executável, atalho e entrada no PATH.
#>
[CmdletBinding()]
param(
    [switch]$SemCompilar,
    [switch]$SemPath,
    [switch]$SemAtalho,
    [switch]$SubstituirTaskMgr,
    [switch]$RestaurarTaskMgr,
    [switch]$Desinstalar
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($SubstituirTaskMgr -and $RestaurarTaskMgr) {
    throw 'Não use -SubstituirTaskMgr e -RestaurarTaskMgr ao mesmo tempo.'
}

$InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\wintask'
$InstalledExe = Join-Path $InstallDir 'wintask.exe'
$ShortcutPath = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\WinTask.lnk'
$IfeoPath = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe'

function Test-IsAdmin {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Get-TaskMgrDebugger {
    if (-not (Test-Path -LiteralPath $IfeoPath)) {
        return $null
    }
    $item = Get-ItemProperty -LiteralPath $IfeoPath -Name 'Debugger' -ErrorAction SilentlyContinue
    if ($null -eq $item) {
        return $null
    }
    return [string]$item.Debugger
}

function Invoke-ElevatedPowerShell {
    param([Parameter(Mandatory)][string]$ScriptText)

    if (Test-IsAdmin) {
        & ([scriptblock]::Create($ScriptText))
        return $true
    }

    $bytes = [Text.Encoding]::Unicode.GetBytes($ScriptText)
    $encoded = [Convert]::ToBase64String($bytes)
    try {
        $proc = Start-Process -FilePath 'powershell.exe' `
            -Verb RunAs `
            -Wait `
            -PassThru `
            -WindowStyle Hidden `
            -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', $encoded
        return ($proc.ExitCode -eq 0)
    } catch [System.ComponentModel.Win32Exception] {
        # Usuário cancelou o prompt UAC
        return $false
    }
}

function Set-TaskMgrReplacement {
    param([Parameter(Mandatory)][string]$ExePath)

    $escapedKey = $IfeoPath.Replace("'", "''")
    $desiredValue = "`"$ExePath`""
    $escapedDesired = $desiredValue.Replace("'", "''")
    $script = @"
`$ErrorActionPreference = 'Stop'
`$key = '$escapedKey'
if (-not (Test-Path -LiteralPath `$key)) {
    New-Item -Path `$key -Force | Out-Null
}
New-ItemProperty -LiteralPath `$key -Name 'Debugger' -Value '$escapedDesired' -PropertyType String -Force | Out-Null
"@

    $ok = Invoke-ElevatedPowerShell -ScriptText $script
    $actual = Get-TaskMgrDebugger
    if ($ok -and $actual -eq $desiredValue) {
        Write-Host 'Gerenciador de Tarefas substituído pelo WinTask!' -ForegroundColor Green
        Write-Host '  Clique direito na barra de tarefas -> "Gerenciador de Tarefas" e Ctrl+Shift+Esc agora abrem o WinTask.'
        Write-Host '  Para voltar ao padrão do Windows: .\instalar.ps1 -RestaurarTaskMgr'
    } else {
        Write-Warning 'Não foi possível registrar o WinTask como substituto do taskmgr.exe (elevação UAC cancelada ou bloqueada).'
    }
}

function Restore-TaskMgr {
    $current = Get-TaskMgrDebugger
    if ([string]::IsNullOrWhiteSpace($current)) {
        Write-Host 'O Gerenciador de Tarefas padrão do Windows já está ativo.' -ForegroundColor Yellow
        return
    }

    $escapedKey = $IfeoPath.Replace("'", "''")
    $script = @"
`$ErrorActionPreference = 'Stop'
`$key = '$escapedKey'
if (Test-Path -LiteralPath `$key) {
    Remove-ItemProperty -LiteralPath `$key -Name 'Debugger' -ErrorAction SilentlyContinue
}
"@

    $ok = Invoke-ElevatedPowerShell -ScriptText $script
    $after = Get-TaskMgrDebugger
    if ($ok -and [string]::IsNullOrWhiteSpace($after)) {
        Write-Host 'Gerenciador de Tarefas padrão do Windows restaurado com sucesso!' -ForegroundColor Green
    } else {
        Write-Warning 'Não foi possível restaurar o taskmgr.exe (elevação UAC cancelada ou bloqueada).'
    }
}

function Add-UserPathEntry {
    param([Parameter(Mandatory)][string]$Directory)

    $current = [Environment]::GetEnvironmentVariable('Path', 'User')
    $entries = @()
    if (-not [string]::IsNullOrWhiteSpace($current)) {
        $entries = $current -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
    }

    $normalizedTarget = $Directory.TrimEnd('\').ToLowerInvariant()
    foreach ($entry in $entries) {
        if ($entry.TrimEnd('\').ToLowerInvariant() -eq $normalizedTarget) {
            return $false
        }
    }

    $newEntries = @($entries) + $Directory
    [Environment]::SetEnvironmentVariable('Path', ($newEntries -join ';'), 'User')
    if (-not (($env:Path -split ';') | Where-Object { $_.TrimEnd('\').ToLowerInvariant() -eq $normalizedTarget })) {
        $env:Path = "$env:Path;$Directory"
    }
    return $true
}

function Remove-UserPathEntry {
    param([Parameter(Mandatory)][string]$Directory)

    $current = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ([string]::IsNullOrWhiteSpace($current)) {
        return $false
    }

    $normalizedTarget = $Directory.TrimEnd('\').ToLowerInvariant()
    $entries = $current -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
    $filtered = @($entries | Where-Object { $_.TrimEnd('\').ToLowerInvariant() -ne $normalizedTarget })
    if ($filtered.Count -eq $entries.Count) {
        return $false
    }

    [Environment]::SetEnvironmentVariable('Path', ($filtered -join ';'), 'User')
    return $true
}

function Stop-RunningWinTask {
    $running = Get-Process -Name 'wintask' -ErrorAction SilentlyContinue
    if ($running) {
        $running | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 250
    }
}

if ($RestaurarTaskMgr -and -not $Desinstalar) {
    Restore-TaskMgr
    exit 0
}

if ($Desinstalar) {
    Write-Host 'Desinstalando WinTask...' -ForegroundColor Cyan
    Stop-RunningWinTask

    $currentDebugger = Get-TaskMgrDebugger
    if (-not [string]::IsNullOrWhiteSpace($currentDebugger) -and $currentDebugger -match 'wintask\.exe') {
        Write-Host 'Restaurando Gerenciador de Tarefas padrão do Windows...' -ForegroundColor Cyan
        Restore-TaskMgr
    }

    if (Test-Path -LiteralPath $ShortcutPath) {
        Remove-Item -LiteralPath $ShortcutPath -Force
        Write-Host "Atalho removido: $ShortcutPath"
    }

    if (Remove-UserPathEntry -Directory $InstallDir) {
        Write-Host "Removido do PATH do usuário: $InstallDir"
    }

    if (Test-Path -LiteralPath $InstallDir) {
        Remove-Item -LiteralPath $InstallDir -Recurse -Force
        Write-Host "Pasta removida: $InstallDir"
    }

    Write-Host 'Desinstalação concluída.' -ForegroundColor Green
    exit 0
}

$RepoRoot = $PSScriptRoot
if (-not $SemCompilar) {
    Write-Host 'Compilando WinTask em modo release...' -ForegroundColor Cyan
    Push-Location $RepoRoot
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release falhou com código $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$SourceExe = Join-Path $RepoRoot 'target\release\wintask.exe'
if (-not (Test-Path -LiteralPath $SourceExe)) {
    throw "Binário release não encontrado em '$SourceExe'. Execute sem -SemCompilar."
}

Stop-RunningWinTask

New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
Copy-Item -LiteralPath $SourceExe -Destination $InstalledExe -Force
Write-Host "Executável standalone instalado em: $InstalledExe" -ForegroundColor Green

if (-not $SemPath) {
    if (Add-UserPathEntry -Directory $InstallDir) {
        Write-Host "Adicionado ao PATH do usuário: $InstallDir"
    } else {
        Write-Host "PATH do usuário já contém: $InstallDir"
    }
}

if (-not $SemAtalho) {
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($ShortcutPath)
    $shortcut.TargetPath = $InstalledExe
    $shortcut.WorkingDirectory = $InstallDir
    $shortcut.IconLocation = "$InstalledExe,0"
    $shortcut.Description = 'WinTask - Gerenciador de Tarefas Dark'
    $shortcut.Save()
    Write-Host "Atalho criado no Menu Iniciar: $ShortcutPath"
}

try {
    $sig = '[DllImport("shell32.dll")] public static extern void SHChangeNotify(int wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);'
    $sh = Add-Type -MemberDefinition $sig -Name 'WinTaskShellNotify' -Namespace 'WinTaskInstall' -PassThru -ErrorAction SilentlyContinue
    if ($sh) {
        $sh::SHChangeNotify(0x08000000, 0, [IntPtr]::Zero, [IntPtr]::Zero)
    }
} catch {
    # Ignora se a notificação ao Explorer falhar
}

if ($SubstituirTaskMgr) {
    Write-Host ''
    Set-TaskMgrReplacement -ExePath $InstalledExe
}

Write-Host ''
Write-Host 'Instalação concluída com sucesso!' -ForegroundColor Green
Write-Host "  Binário : $InstalledExe"
Write-Host '  CLI     : wintask --snapshot | --help | --version'
