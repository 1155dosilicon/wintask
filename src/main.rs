#![windows_subsystem = "windows"]
//! WinTask — Gerenciador de Tarefas minimalista com tema escuro nativo para Windows 10/11.

mod actions;
mod format;
mod gpu_telemetry;
mod graph;
mod metrics;
mod theme;
mod ui;

use std::io::{self, Write};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, FreeConsole, GetStdHandle, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

use crate::format::{
    fmt_bytes, fmt_bytes_per_sec, fmt_gpu_clock, fmt_mhz, fmt_net_bps, fmt_percent, to_wide,
};

fn main() {
    // Evita popups modais do Windows ao inspecionar drives ópticos/removíveis vazios.
    // SAFETY: SetErrorMode não possui pré-condições.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let allow_existing_focus = match classify_launch(&args) {
        LaunchMode::Gui { allow_existing_focus } => allow_existing_focus,
        LaunchMode::Cli => {
            let exit_code = handle_cli(&args);
            if exit_code != 0 {
                std::process::exit(exit_code);
            }
            return;
        }
    };

    enable_per_monitor_dpi();
    theme::enable_dark_mode_app();
    actions::enable_debug_privilege();

    if let Err(err) = ui::run(allow_existing_focus) {
        show_error(&err);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchMode {
    Gui { allow_existing_focus: bool },
    Cli,
}

/// Decide se os argumentos correspondem à abertura da GUI (incluindo redirecionamento via
/// `Image File Execution Options\taskmgr.exe\Debugger`) ou a um comando CLI.
fn classify_launch(args: &[String]) -> LaunchMode {
    if args.is_empty() {
        return LaunchMode::Gui {
            allow_existing_focus: true,
        };
    }
    if matches!(args, [flag] if flag == "--new-instance") {
        return LaunchMode::Gui {
            allow_existing_focus: false,
        };
    }
    if is_taskmgr_redirect(&args[0]) {
        return LaunchMode::Gui {
            allow_existing_focus: true,
        };
    }
    LaunchMode::Cli
}

fn is_taskmgr_redirect(arg: &str) -> bool {
    let trimmed = arg.trim().trim_matches('"');
    let file_name = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed);
    file_name.eq_ignore_ascii_case("taskmgr.exe") || file_name.eq_ignore_ascii_case("taskmgr")
}

struct CliConsole {
    attached: bool,
}

impl CliConsole {
    fn attach_if_needed() -> Self {
        // SAFETY: verifica se stdout já está redirecionado (pipe/arquivo); só anexa ao console pai se não estiver.
        let attached = unsafe {
            let stdout_h = GetStdHandle(STD_OUTPUT_HANDLE);
            let redirected = !stdout_h.is_null()
                && stdout_h != INVALID_HANDLE_VALUE
                && GetFileType(stdout_h) != FILE_TYPE_UNKNOWN;
            if redirected {
                false
            } else {
                AttachConsole(ATTACH_PARENT_PROCESS) != 0
            }
        };
        Self { attached }
    }
}

impl Drop for CliConsole {
    fn drop(&mut self) {
        let _ = io::stdout().flush();
        let _ = io::stderr().flush();
        if self.attached {
            // SAFETY: só libera o console que este processo anexou acima.
            unsafe {
                let _ = FreeConsole();
            }
        }
    }
}

fn write_line_safe(out: &mut impl Write, line: &str) -> bool {
    match writeln!(out, "{line}") {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => false,
        Err(_) => false,
    }
}

fn handle_cli(args: &[String]) -> i32 {
    let _console = CliConsole::attach_if_needed();
    let mut out = io::stdout().lock();

    match args {
        [flag] if flag == "--snapshot" => {
            run_snapshot_cli(&mut out);
            0
        }
        [flag] if flag == "--help" || flag == "-h" => {
            let _ = write_line_safe(
                &mut out,
                "WinTask - Gerenciador de tarefas dark nativo para Windows 10/11",
            );
            let _ = write_line_safe(
                &mut out,
                "Uso: wintask.exe [--snapshot | --new-instance | --help | --version]",
            );
            let _ = write_line_safe(
                &mut out,
                "  --snapshot      Imprime resumo instantaneo de CPU, RAM, Disco, GPU, Rede e processos",
            );
            let _ = write_line_safe(
                &mut out,
                "  --new-instance  Abre uma nova janela mesmo se o WinTask ja estiver aberto",
            );
            let _ = write_line_safe(&mut out, "  --version       Exibe a versao do WinTask");
            let _ = write_line_safe(&mut out, "  --help          Exibe esta ajuda");
            0
        }
        [flag] if flag == "--version" || flag == "-V" => {
            let _ = write_line_safe(&mut out, &format!("WinTask {}", env!("CARGO_PKG_VERSION")));
            0
        }
        _ => {
            let mut err = io::stderr().lock();
            let _ = write_line_safe(
                &mut err,
                &format!(
                    "Argumento desconhecido: {}. Use --help para ver as opcoes.",
                    args.join(" ")
                ),
            );
            2
        }
    }
}

fn enable_per_monitor_dpi() {
    let user32 = to_wide("user32.dll");
    // SAFETY: tenta habilitar PerMonitorV2 dinamicamente caso o manifesto não tenha sido aplicado.
    unsafe {
        let module = GetModuleHandleW(user32.as_ptr());
        if module.is_null() {
            return;
        }
        let name = b"SetProcessDpiAwarenessContext\0";
        if let Some(proc) = GetProcAddress(module, name.as_ptr()) {
            let func: unsafe extern "system" fn(DPI_AWARENESS_CONTEXT) -> i32 =
                std::mem::transmute(proc);
            let _ = func(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    }
}

fn show_error(msg: &str) {
    let title = to_wide("WinTask");
    let body = to_wide(msg);
    // SAFETY: buffers UTF-16 terminados em NUL permanecem válidos durante MessageBoxW.
    unsafe {
        MessageBoxW(null_mut(), body.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

fn run_snapshot_cli(out: &mut impl Write) {
    use std::thread::sleep;
    use std::time::Duration;

    actions::enable_debug_privilege();
    let mut collector = metrics::MetricsCollector::new();
    sleep(Duration::from_millis(600));
    collector.refresh();
    let s = collector.snapshot();

    let gpu_extra = {
        let mut parts = Vec::new();
        if s.gpu_core_mhz > 0 {
            parts.push(format!("GPU {}", fmt_gpu_clock(s.gpu_core_mhz)));
        }
        if s.gpu_mem_mhz > 0 {
            parts.push(format!("Mem {}", fmt_gpu_clock(s.gpu_mem_mhz)));
        }
        if let Some(t) = s.gpu_temp_c {
            parts.push(format!("{t} C"));
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!(" | {}", parts.join(" · "))
        }
    };

    let gpu_line = if s.gpu_available {
        if s.gpu_vram_total > 0 {
            format!(
                "GPU:  {} ({} | VRAM {} / {}{})",
                fmt_percent(s.gpu_percent),
                s.gpu_name,
                fmt_bytes(s.gpu_vram_used),
                fmt_bytes(s.gpu_vram_total),
                gpu_extra
            )
        } else if s.gpu_shared_total > 0 {
            format!(
                "GPU:  {} ({} | Mem compartilhada {} / {}{})",
                fmt_percent(s.gpu_percent),
                s.gpu_name,
                fmt_bytes(s.gpu_shared_used),
                fmt_bytes(s.gpu_shared_total),
                gpu_extra
            )
        } else {
            format!("GPU:  {} ({}{})", fmt_percent(s.gpu_percent), s.gpu_name, gpu_extra)
        }
    } else {
        format!("GPU:  N/A ({})", s.gpu_name)
    };

    let lines = [
        "WinTask Snapshot".to_string(),
        format!(
            "CPU:  {} @ {} (base {} | {} | {}C/{}T)",
            fmt_percent(s.cpu_percent),
            fmt_mhz(s.cpu_current_mhz),
            fmt_mhz(s.cpu_base_mhz),
            s.cpu_name,
            s.physical_cores,
            s.logical_cores
        ),
        format!(
            "RAM:  {} / {} ({})",
            fmt_bytes(s.mem_used),
            fmt_bytes(s.mem_total),
            fmt_percent(s.mem_percent)
        ),
        format!(
            "Disk: {} ativo (R: {} | W: {})",
            fmt_percent(s.disk_active_percent),
            fmt_bytes_per_sec(s.disk_read_bps),
            fmt_bytes_per_sec(s.disk_write_bps)
        ),
        gpu_line,
        format!(
            "Net:  RX {} | TX {} ({})",
            fmt_net_bps(s.net_rx_bps),
            fmt_net_bps(s.net_tx_bps),
            s.net_adapter_name
        ),
        format!("Processos listados: {}", s.processes.len()),
    ];

    for line in &lines {
        if !write_line_safe(out, line) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_mode_handles_taskmgr_ifeo_redirect() {
        assert_eq!(
            classify_launch(&[]),
            LaunchMode::Gui {
                allow_existing_focus: true
            }
        );
        assert_eq!(
            classify_launch(&["--new-instance".to_string()]),
            LaunchMode::Gui {
                allow_existing_focus: false
            }
        );
        assert_eq!(
            classify_launch(&[r"C:\WINDOWS\system32\taskmgr.exe".to_string()]),
            LaunchMode::Gui {
                allow_existing_focus: true
            }
        );
        assert_eq!(
            classify_launch(&[
                r"C:\Windows\System32\Taskmgr.exe".to_string(),
                "/4".to_string()
            ]),
            LaunchMode::Gui {
                allow_existing_focus: true
            }
        );
        assert_eq!(classify_launch(&["--snapshot".to_string()]), LaunchMode::Cli);
        assert_eq!(classify_launch(&["--help".to_string()]), LaunchMode::Cli);
    }
}
