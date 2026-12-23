<div align="center">

<img src="assets/wintask.svg" alt="" width="96">

# 📊 WinTask

**Gerenciador de tarefas minimalista, nativo e 100% dark mode para Windows 10 e 11 (x64).**

Escrito em Rust sobre Win32, GDI, DWM, PDH, DXGI e ntdll — um único executável standalone, sem `.NET`, sem Electron e sem dependências externas.

[![Rust](https://img.shields.io/badge/Rust-edi%C3%A7%C3%A3o_2024-orange?logo=rust)](https://www.rust-lang.org/pt-BR)
[![Plataforma](https://img.shields.io/badge/plataforma-Windows%2010%2F11%20x64-0078D6)](https://github.com/1155dosilicon/wintask)
[![UI](https://img.shields.io/badge/UI-Win32%20%2B%20GDI%20%2B%20DWM-1f6feb)](https://github.com/1155dosilicon/wintask)
[![Release](https://img.shields.io/github/v/release/1155dosilicon/wintask?label=vers%C3%A3o&color=22c55e)](https://github.com/1155dosilicon/wintask/releases/latest)

[**⬇️ Baixar**](https://github.com/1155dosilicon/wintask/releases/latest) · [**✨ Funcionalidades**](#-funcionalidades) · [**🚀 Instalação**](#-instala%C3%A7%C3%A3o-e-compila%C3%A7%C3%A3o) · [**🧭 CLI**](#-uso-pela-linha-de-comando-cli)

<img src="docs/img/desempenho.png" alt="WinTask — Aba Desempenho (CPU)" width="760">

</div>

---

## ✨ Funcionalidades

- **Tema escuro nativo completo:** barra de título escura via `DWM`, controles nativos com `DarkMode_Explorer` via `uxtheme`, barra de rolagem customizada, campo de busca e menu de contexto totalmente em tema escuro, além de ícone multi-resolução próprio (`16` a `256 px`).
- **HiDPI (`PerMonitorV2`) e renderização sem flicker:** double buffering nativo em GDI e gráficos anti-aliased desenhados em buffer BGRA 32-bit (`Canvas32`) sem depender de GDI+.
- **Aba Desempenho:**
  - Sidebar com mini-sparklines ao vivo e histórico de 60 segundos para **CPU**, **Memória**, **Disco**, **GPU** e **Rede**.
  - **CPU:** uso global alinhado ao Gerenciador de Tarefas do Windows (`% Processor Utility` via PDH com fallback para `GetSystemTimes`), clock dinâmico (`% Processor Performance`, `Processor Frequency` e fallback via `powrprof.dll`), barras por núcleo lógico com suporte a múltiplos *Processor Groups* (`> 64` threads via `NtQuerySystemInformationEx`), processos, threads, handles e tempo de atividade.
  - **Memória:** uso físico, memória disponível, confirmada (*commit*), cache (`Standby + Modified` via PDH com fallback contínuo via `K32GetPerformanceInfo`), pool paginado e não paginado.
  - **Disco:** `% Tempo ativo` calculado pelo maior uso entre discos físicos (`\PhysicalDisk(*)\% Idle Time`, sem diluição por `1/N`), taxas de leitura/escrita e barras de ocupação dos volumes fixos montados (`C:`, `D:`, `E:`, etc.).
  - **GPU:** detecção automática da GPU primária via `DXGI` (`LUID`, VRAM dedicada e compartilhada), uso por engine via PDH e telemetria opcional de hardware carregada dinamicamente (clocks de núcleo/memória e temperatura via **AMD ADL2** `atiadlxx.dll` e **NVIDIA NVML** `nvml.dll`).
  - **Rede:** monitoramento do adaptador físico ativo com filtragem de interfaces virtuais/VPN (`WAN Miniport`, `WireGuard`, `Wintun`, `Hyper-V`, `vEthernet`, `WSL`, etc.) e histerese para evitar dupla contagem e alternância em repouso.
- **Aba Processos:**
  - Tabela virtualizada com busca instantânea por nome, PID ou caminho (`Ctrl+F`, `Esc` para limpar).
  - Ordenação clicável por **Nome**, **PID**, **CPU**, **Memória**, **E/S** e **Threads**, com barras de calor sutis nas colunas de CPU e Memória.
  - Ações via barra de ferramentas, atalhos ou menu de contexto (botão direito):
    - **Encerrar tarefa** (`Del`) e **Encerrar árvore de processos** (`Shift+Del`)
    - **Abrir local do arquivo** (ou clique duplo na linha)
    - **Copiar caminho** e **Copiar PID**
    - **Alterar prioridade** (Tempo real com confirmação extra, Alta, Acima do normal, Normal, Abaixo do normal, Baixa)
- **Utilitários rápidos:**
  - Badges clicáveis no topo (`CPU`, `RAM`, `GPU`) para saltar direto ao gráfico correspondente.
  - **Pausar / Retomar** (`Espaço`) com reancoragem automática dos *baselines* de taxa ao despausar (evitando picos falsos na primeira amostra).
  - Botão **Admin** para reabrir elevado via UAC quando necessário e suporte à substituição do `taskmgr.exe` (via IFEO) com foco automático em instância já aberta.
  - **Modo CLI:** `wintask.exe --snapshot` (também suporta `--new-instance`, `--version` e `--help`).

<p align="center">
  <img src="docs/img/gpu.png" alt="WinTask — Desempenho da GPU" width="49%">
  <img src="docs/img/processos.png" alt="WinTask — Aba Processos" width="49%">
</p>

---

## ⚙️ Requisitos

- **Windows 10 ou Windows 11** (`x86_64`)
- Para compilar do código-fonte: [Rust](https://www.rust-lang.org/tools/install) (edição 2024) ou toolchain portátil [Anvil](https://github.com/1155dosilicon/anvil)

---

## 🚀 Instalação e Compilação

### Baixar pronto (sem precisar do Rust)

1. Baixe `wintask-<versão>-windows-x86_64.zip` na [página de Releases](https://github.com/1155dosilicon/wintask/releases/latest) e extraia para qualquer pasta.
2. Dê dois cliques em **`Instalar.cmd`** — instala em `%LOCALAPPDATA%\Programs\wintask`, adiciona ao `PATH` do usuário, cria atalho no Menu Iniciar e registra em **Configurações → Aplicativos** (sem precisar de administrador).

> **Só quer testar sem instalar?** Baixe apenas o **`wintask.exe`** portátil na mesma página de Releases e abra direto.
>
> Se o Windows SmartScreen mostrar "O Windows protegeu o computador", clique em **Mais informações → Executar assim mesmo** (ou clique direito no `.zip` → **Propriedades** → marque **Desbloquear** antes de extrair).

Para desinstalar, vá em **Configurações → Aplicativos → WinTask → Desinstalar**, ou dê dois cliques em **`Desinstalar.cmd`** (restaura o `taskmgr.exe` automaticamente caso esteja substituído).

### Compilar do código-fonte

```powershell
git clone https://github.com/1155dosilicon/wintask.git
cd wintask
cargo build --release
```

O executável standalone é gerado em `target\release\wintask.exe`. Para instalar a partir do repositório:

```powershell
# Compila em release e instala localmente
.\instalar.ps1

# Instala usando o target\release\wintask.exe já compilado
.\instalar.ps1 -SemCompilar
```

### Substituir o Gerenciador de Tarefas padrão do Windows (opcional)

Para que o clique direito na barra de tarefas → **"Gerenciador de Tarefas"**, `Ctrl+Shift+Esc` e `Ctrl+Alt+Del` abram o WinTask automaticamente (registra `Image File Execution Options\taskmgr.exe\Debugger` e solicita elevação UAC):

```powershell
.\instalar.ps1 -SubstituirTaskMgr
```

Para restaurar o Gerenciador de Tarefas padrão do Windows a qualquer momento:

```powershell
.\instalar.ps1 -RestaurarTaskMgr
```

Para desinstalar completamente (restaura o `taskmgr.exe` automaticamente caso esteja substituído):

```powershell
.\instalar.ps1 -Desinstalar
```

---

## 🧭 Uso pela linha de comando (CLI)

```powershell
# Abre a interface gráfica (foca janela existente se já estiver aberta)
wintask.exe

# Abre uma nova janela independente
wintask.exe --new-instance

# Imprime um snapshot instantâneo das métricas no terminal
wintask.exe --snapshot

# Versão e ajuda
wintask.exe --version
wintask.exe --help
```

Exemplo de saída de `wintask.exe --snapshot`:

```text
WinTask Snapshot
CPU:  1,7% @ 1,88 GHz (base 3,49 GHz | Intel(R) Xeon(R) CPU E3-1270 V2 @ 3.50GHz | 4C/8T)
RAM:  3,2 GB / 15,9 GB (20,0%)
Disk: 1,3% ativo (R: 0 KB/s | W: 58 KB/s)
GPU:  1,7% (Radeon RX550/550 Series | VRAM 190,1 MB / 1,9 GB | GPU 214 MHz · Mem 300 MHz · 40 C)
Net:  RX 1 Kbps | TX 0 Kbps (TP-Link Wireless USB Adapter)
Processos listados: 110
```

---

## ⌨️ Atalhos de teclado

| Atalho | Ação |
| :--- | :--- |
| `Ctrl+1` / `Ctrl+2` | Alternar entre **Desempenho** e **Processos** |
| `Ctrl+F` | Focar busca de processos |
| `Esc` | Fechar menu de contexto ou limpar busca |
| `Del` / `Shift+Del` | Encerrar tarefa / Encerrar árvore de processos (com confirmação) |
| `Espaço` | Pausar ou retomar atualização (reancora baselines ao retomar) |
| `F5` | Atualizar imediatamente |
| `↑` / `↓` / `PgUp` / `PgDn` / `Home` / `End` | Navegar na lista de processos, menu de contexto ou cards de desempenho |

---

## 🏗️ Estrutura do projeto

```text
wintask/
├── assets/
│   └── wintask.ico      # Ícone multi-resolução (16, 24, 32, 48, 64 e 256 px)
├── src/
│   ├── main.rs          # Entrada, detecção de redirecionamento IFEO, DPI awareness e CLI
│   ├── ui.rs            # Janela Win32 100% dark, tabela virtualizada, gráficos e interações
│   ├── metrics.rs       # Coleta nativa (PDH, DXGI, ntdll, IpHelper, GetSystemTimes, volumes)
│   ├── gpu_telemetry.rs # Carregamento dinâmico de AMD ADL2 (atiadlxx.dll) e NVIDIA NVML (nvml.dll)
│   ├── graph.rs         # Renderizador de gráficos anti-aliased em buffer BGRA 32-bit
│   ├── actions.rs       # Ações de processo (encerrar, árvore, prioridade, explorer, clipboard, UAC)
│   ├── theme.rs         # Paleta dark, fontes DPI-aware e integração DWM/UxTheme
│   └── format.rs        # Formatação PT-BR (unidades binárias/decimais, percentuais, clocks, UTF-16)
├── app.manifest         # Manifesto Win32 (PerMonitorV2, longPathAware, UTF-8, asInvoker)
├── build.rs             # Embute manifesto, metadados de versão e ícone via winresource
└── instalar.ps1         # Script de instalação, PATH, atalho e substituição opcional do taskmgr.exe
```

---

## 🧪 Testes e verificação

```powershell
# Testes unitários (formatação, métricas, telemetria GPU, enumeração NT, classificação CLI)
cargo test

# Lint rigoroso (incluindo unsafe_op_in_unsafe_fn e undocumented_unsafe_blocks)
cargo clippy --all-targets
```

---

## ⚖️ Licença

[GPL-3.0-or-later](LICENSE). Você pode usar, estudar, modificar e redistribuir; versões modificadas que forem distribuídas precisam continuar sob a GPL, com o código-fonte disponível.
