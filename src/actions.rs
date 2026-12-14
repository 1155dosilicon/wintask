//! Ações sobre processos e sistema: encerrar, árvore, prioridade, clipboard, admin.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, FILETIME, GetLastError, GlobalFree, HANDLE, HWND, LUID, S_FALSE,
    S_OK,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY,
    TokenElevation,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess,
    GetCurrentProcessId, GetProcessTimes, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS,
    NORMAL_PRIORITY_CLASS, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, PROCESS_TERMINATE, REALTIME_PRIORITY_CLASS, SetPriorityClass,
    TerminateProcess,
};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{
    ILFree, SHELLEXECUTEINFOW, SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::format::to_wide;

const CF_UNICODETEXT: u32 = 13;

/// Níveis de prioridade configuráveis no menu de contexto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriorityLevel {
    High,
    AboveNormal,
    Normal,
    BelowNormal,
    Idle,
}

impl PriorityLevel {
    pub fn as_win32(self) -> u32 {
        match self {
            Self::High => HIGH_PRIORITY_CLASS,
            Self::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
            Self::Normal => NORMAL_PRIORITY_CLASS,
            Self::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
            Self::Idle => IDLE_PRIORITY_CLASS,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::High => "Alta",
            Self::AboveNormal => "Acima do normal",
            Self::Normal => "Normal",
            Self::BelowNormal => "Abaixo do normal",
            Self::Idle => "Baixa",
        }
    }

    pub fn from_win32(class: u32) -> Option<Self> {
        match class {
            HIGH_PRIORITY_CLASS => Some(Self::High),
            ABOVE_NORMAL_PRIORITY_CLASS => Some(Self::AboveNormal),
            NORMAL_PRIORITY_CLASS => Some(Self::Normal),
            BELOW_NORMAL_PRIORITY_CLASS => Some(Self::BelowNormal),
            IDLE_PRIORITY_CLASS => Some(Self::Idle),
            _ => None,
        }
    }
}

/// Indica se a classe de prioridade Win32 é `REALTIME_PRIORITY_CLASS`.
#[inline]
pub fn is_realtime_priority(class: u32) -> bool {
    class == REALTIME_PRIORITY_CLASS
}

/// Resultado detalhado do encerramento de árvore de processos.
#[derive(Debug)]
pub struct TreeKillReport {
    pub killed: usize,
    pub failed: usize,
    pub root_killed: bool,
    pub skipped_self: bool,
    pub skipped_critical: usize,
    pub last_error: Option<String>,
}

/// Resultado da tentativa de relançar elevado via UAC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElevationResult {
    Launched,
    Cancelled,
    Failed(String),
}

/// Verifica se o WinTask está rodando com privilégios elevados (Administrador).
pub fn is_elevated() -> bool {
    let mut token: HANDLE = null_mut();
    // SAFETY: GetCurrentProcess() retorna pseudo-handle sempre válido; `token` é fechado após leitura.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elevation).cast::<c_void>(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &raw mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

/// Tenta habilitar `SeDebugPrivilege` quando elevado, permitindo inspecionar caminhos/prioridades
/// de processos de serviços e de outros usuários. Falha silenciosamente se não for Admin.
pub fn enable_debug_privilege() {
    let mut token: HANDLE = null_mut();
    let priv_name = to_wide("SeDebugPrivilege");
    // SAFETY: APIs padrão de ajuste de privilégio no token do processo atual.
    unsafe {
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &raw mut token,
        ) == 0
        {
            return;
        }
        let mut luid = LUID {
            LowPart: 0,
            HighPart: 0,
        };
        if LookupPrivilegeValueW(null(), priv_name.as_ptr(), &raw mut luid) != 0 {
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            let _ = AdjustTokenPrivileges(token, 0, &raw const tp, 0, null_mut(), null_mut());
        }
        CloseHandle(token);
    }
}

/// Reabre o próprio executável com elevação UAC (`runas`).
pub fn relaunch_as_admin(hwnd: HWND) -> ElevationResult {
    let Ok(exe) = std::env::current_exe() else {
        return ElevationResult::Failed("Não foi possível localizar o executável atual.".to_string());
    };
    let verb = to_wide("runas");
    let file: Vec<u16> = exe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let params = to_wide("--new-instance");

    let mut sei: SHELLEXECUTEINFOW = unsafe {
        // SAFETY: SHELLEXECUTEINFOW é POD.
        std::mem::zeroed()
    };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.hwnd = hwnd;
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.lpParameters = params.as_ptr();
    sei.nShow = SW_SHOWNORMAL;

    // SAFETY: ponteiros UTF-16 terminados em NUL permanecem válidos durante ShellExecuteExW.
    let ok = unsafe { ShellExecuteExW(&raw mut sei) } != 0;
    if ok {
        ElevationResult::Launched
    } else {
        // SAFETY: lê código de erro da thread após falha de ShellExecuteExW.
        let err = unsafe { GetLastError() };
        if err == ERROR_CANCELLED {
            ElevationResult::Cancelled
        } else {
            ElevationResult::Failed(format!("Falha ao solicitar elevação (erro Win32 {err})."))
        }
    }
}

/// Verifica via `IsProcessCritical` se encerrar o processo causaria BSOD do Windows.
fn is_process_critical(handle: HANDLE) -> bool {
    let k32 = to_wide("kernel32.dll");
    // SAFETY: kernel32.dll está sempre carregada; IsProcessCritical existe desde Windows 8.1.
    unsafe {
        let module = GetModuleHandleW(k32.as_ptr());
        if module.is_null() {
            return false;
        }
        let Some(proc) = GetProcAddress(module, c"IsProcessCritical".as_ptr().cast::<u8>()) else {
            return false;
        };
        let func: unsafe extern "system" fn(HANDLE, *mut i32) -> i32 = std::mem::transmute(proc);
        let mut critical: i32 = 0;
        func(handle, &raw mut critical) != 0 && critical != 0
    }
}

fn check_creation_time(handle: HANDLE, expected: Option<u64>) -> bool {
    let Some(exp) = expected.filter(|&ct| ct > 0) else {
        return true;
    };
    let mut create_ft = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit_ft = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut kernel_ft = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut user_ft = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    // SAFETY: `handle` válido aberto com PROCESS_QUERY_LIMITED_INFORMATION.
    if unsafe {
        GetProcessTimes(
            handle,
            &raw mut create_ft,
            &raw mut exit_ft,
            &raw mut kernel_ft,
            &raw mut user_ft,
        )
    } == 0
    {
        return true;
    }
    let actual = ((create_ft.dwHighDateTime as u64) << 32) | (create_ft.dwLowDateTime as u64);
    actual == exp
}

/// Encerra um processo pelo PID, protegendo processos críticos do sistema, o próprio WinTask
/// e prevenindo TOCTOU por reuso de PID via `expected_creation_time`.
pub fn terminate_process(pid: u32, expected_creation_time: Option<u64>) -> Result<(), String> {
    // SAFETY: GetCurrentProcessId não tem pré-condições.
    let self_pid = unsafe { GetCurrentProcessId() };
    if pid == 0 || pid == 4 {
        return Err("Processo protegido do sistema.".to_string());
    }
    if pid == self_pid {
        return Err("Não é possível encerrar o próprio WinTask por aqui.".to_string());
    }

    // SAFETY: OpenProcess / TerminateProcess operam sobre handle válido fechado antes de retornar.
    unsafe {
        let mut can_query = true;
        let mut handle = OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if handle.is_null() {
            can_query = false;
            handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        }
        if handle.is_null() {
            return Err(format_access_error(GetLastError()));
        }

        if can_query {
            if !check_creation_time(handle, expected_creation_time) {
                CloseHandle(handle);
                return Err("Processo já foi encerrado (PID reutilizado).".to_string());
            }
            if is_process_critical(handle) {
                CloseHandle(handle);
                return Err(
                    "Processo crítico do sistema (bloqueado para evitar tela azul).".to_string(),
                );
            }
        }

        let ok = TerminateProcess(handle, 1);
        let err = if ok == 0 { GetLastError() } else { 0 };
        CloseHandle(handle);
        if ok != 0 {
            Ok(())
        } else {
            Err(format_access_error(err))
        }
    }
}

/// Encerra o processo e todos os seus descendentes reais (snapshot fresco + checagem de
/// `creation_time` para evitar órfãos com `ppid` reutilizado, excluindo o próprio WinTask).
pub fn terminate_process_tree(
    root_pid: u32,
    expected_creation_time: Option<u64>,
) -> Result<TreeKillReport, String> {
    // SAFETY: GetCurrentProcessId é sempre seguro.
    let self_pid = unsafe { GetCurrentProcessId() };
    if root_pid == 0 || root_pid == 4 {
        return Err("Processo protegido do sistema.".to_string());
    }
    if root_pid == self_pid {
        return Err("Não é possível encerrar o próprio WinTask por aqui.".to_string());
    }

    let entries = crate::metrics::snapshot_process_tree_entries();
    let ct_map: HashMap<u32, u64> = entries.iter().map(|&(pid, _, ct)| (pid, ct)).collect();

    if let Some(exp_ct) = expected_creation_time.filter(|&c| c > 0) {
        match ct_map.get(&root_pid).copied() {
            Some(actual_ct) if actual_ct > 0 && actual_ct != exp_ct => {
                return Err("Processo já foi encerrado (PID reutilizado).".to_string());
            }
            None => return Err("Processo já foi encerrado.".to_string()),
            _ => {}
        }
    }

    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(pid, ppid, child_ct) in &entries {
        if pid == ppid || ppid == 0 {
            continue;
        }
        // Só vincula filho ao pai se o filho tiver sido criado após (ou junto com) o pai atual
        let parent_ct = ct_map.get(&ppid).copied().unwrap_or(0);
        if parent_ct > 0 && child_ct > 0 && child_ct < parent_ct {
            continue;
        }
        children_map.entry(ppid).or_default().push(pid);
    }

    let mut to_kill = Vec::new();
    let mut visited = HashSet::new();
    let mut stack = vec![root_pid];
    let mut skipped_self = false;

    while let Some(pid) = stack.pop() {
        if !visited.insert(pid) {
            continue;
        }
        if pid == self_pid {
            skipped_self = true;
            continue;
        }
        to_kill.push(pid);
        if let Some(kids) = children_map.get(&pid) {
            for &kid in kids {
                stack.push(kid);
            }
        }
    }

    // Encerra filhos antes do pai
    to_kill.reverse();
    let mut killed = 0usize;
    let mut failed = 0usize;
    let mut root_killed = false;
    let mut skipped_critical = 0usize;
    let mut last_error = None;

    for pid in to_kill {
        let ct = ct_map.get(&pid).copied();
        match terminate_process(pid, ct) {
            Ok(()) => {
                killed += 1;
                if pid == root_pid {
                    root_killed = true;
                }
            }
            Err(e) => {
                if e.contains("crítico do sistema") {
                    skipped_critical += 1;
                }
                failed += 1;
                last_error = Some(e);
            }
        }
    }

    if killed > 0 || root_killed {
        Ok(TreeKillReport {
            killed,
            failed,
            root_killed,
            skipped_self,
            skipped_critical,
            last_error,
        })
    } else {
        Err(last_error.unwrap_or_else(|| "Não foi possível encerrar o processo.".to_string()))
    }
}

/// Altera a classe de prioridade de um processo.
pub fn set_process_priority(
    pid: u32,
    expected_creation_time: Option<u64>,
    level: PriorityLevel,
) -> Result<(), String> {
    if pid == 0 || pid == 4 {
        return Err("Processo protegido do sistema.".to_string());
    }
    // SAFETY: OpenProcess / SetPriorityClass fecham o handle antes de retornar.
    unsafe {
        let mut can_query = true;
        let mut handle = OpenProcess(
            PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if handle.is_null() {
            can_query = false;
            handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
        }
        if handle.is_null() {
            return Err(format_access_error(GetLastError()));
        }
        if can_query && !check_creation_time(handle, expected_creation_time) {
            CloseHandle(handle);
            return Err("Processo já foi encerrado (PID reutilizado).".to_string());
        }
        let ok = SetPriorityClass(handle, level.as_win32());
        let err = if ok == 0 { GetLastError() } else { 0 };
        CloseHandle(handle);
        if ok != 0 {
            Ok(())
        } else {
            Err(format_access_error(err))
        }
    }
}

/// Abre o Explorer selecionando o executável via `SHOpenFolderAndSelectItems`
/// (funciona inclusive com vírgulas, espaços, acentos e caminhos longos).
pub fn open_file_location(_hwnd: HWND, path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err(if is_elevated() {
            "Caminho indisponível para este processo.".to_string()
        } else {
            "Caminho indisponível (tente executar como Admin).".to_string()
        });
    }

    let clean = path.strip_prefix(r"\\?\").unwrap_or(path);
    if !Path::new(clean).exists() {
        return Err("Arquivo executável não encontrado no disco.".to_string());
    }

    let wide = to_wide(clean);
    // SAFETY: inicializa COM na thread se necessário, resolve PIDL, abre o Explorer e libera recursos.
    unsafe {
        let co_hr = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let should_uninit = co_hr == S_OK || co_hr == S_FALSE;

        let mut pidl: *mut ITEMIDLIST = null_mut();
        let parse_hr = SHParseDisplayName(wide.as_ptr(), null_mut(), &raw mut pidl, 0, null_mut());
        let result = if parse_hr >= 0 && !pidl.is_null() {
            let open_hr = SHOpenFolderAndSelectItems(pidl, 0, null(), 0);
            ILFree(pidl);
            if open_hr >= 0 {
                Ok(())
            } else {
                Err("Falha ao abrir o Explorador de Arquivos.".to_string())
            }
        } else {
            Err("Não foi possível resolver o caminho no Explorador de Arquivos.".to_string())
        };

        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

/// Copia texto UTF-16 para a área de transferência do Windows sem vazamentos de `HGLOBAL`.
pub fn copy_text_to_clipboard(hwnd: HWND, text: &str) -> Result<(), String> {
    let wide = to_wide(text);
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    // SAFETY: fluxo OpenClipboard -> EmptyClipboard -> GlobalAlloc -> GlobalLock -> SetClipboardData -> CloseClipboard.
    // Em qualquer falha antes de SetClipboardData ter sucesso, o chamador libera `hmem` com GlobalFree.
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return Err("Não foi possível acessar a área de transferência.".to_string());
        }
        if EmptyClipboard() == 0 {
            CloseClipboard();
            return Err("Não foi possível limpar a área de transferência.".to_string());
        }
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return Err("Falha ao alocar memória para a área de transferência.".to_string());
        }
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err("Falha ao travar buffer da área de transferência.".to_string());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
        GlobalUnlock(hmem);
        if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err("Falha ao gravar na área de transferência.".to_string());
        }
        CloseClipboard();
    }
    Ok(())
}

fn format_access_error(code: u32) -> String {
    match code {
        5 => {
            if is_elevated() {
                "Acesso negado (processo protegido do sistema).".to_string()
            } else {
                "Acesso negado (execute como Admin para este processo).".to_string()
            }
        }
        87 => "Processo já foi encerrado.".to_string(),
        _ => format!("Erro Win32 {code}."),
    }
}
