//! Motor de coleta de métricas do sistema e processos via APIs nativas do Windows.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, FILETIME, FreeLibrary, GetLastError,
    HANDLE, INVALID_HANDLE_VALUE, LUID,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, MIB_IF_ROW2, MIB_IF_TABLE2,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
    TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_FMT_LARGE,
    PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
    PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetPerformanceInfo, K32GetProcessMemoryInfo, PERFORMANCE_INFORMATION,
    PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey,
    RegGetValueW, RegOpenKeyExW,
};
use windows_sys::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, GetSystemInfo, GetTickCount64, GlobalMemoryStatusEx,
    MEMORYSTATUSEX, RelationProcessorCore, SYSTEM_INFO, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetPriorityClass, GetProcessIoCounters, GetProcessTimes, GetSystemTimes,
    IO_COUNTERS, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::core::GUID;

use crate::format::{from_wide_nul, to_wide};
use crate::gpu_telemetry::GpuTelemetry;

/// Quantidade de amostras mantidas nos gráficos (60 segundos a 1 amostra/s).
pub const HISTORY_LEN: usize = 60;

const DRIVE_FIXED: u32 = 3;
const PDH_CSTATUS_VALID_DATA: u32 = 0;
const PDH_CSTATUS_NEW_DATA: u32 = 1;
const STATUS_INFO_LENGTH_MISMATCH: i32 = -1073741820; // 0xC000_0004
const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS: u32 = 8;
const NET_SWITCH_MIN_BYTES: u64 = 64 * 1024;

/// Histórico circular de tamanho fixo para séries de gráfico.
#[derive(Debug, Clone)]
pub struct History {
    data: VecDeque<f32>,
}

impl History {
    pub fn new() -> Self {
        let mut data = VecDeque::with_capacity(HISTORY_LEN);
        for _ in 0..HISTORY_LEN {
            data.push_back(0.0);
        }
        Self { data }
    }

    pub fn push(&mut self, value: f32) {
        if self.data.len() >= HISTORY_LEN {
            self.data.pop_front();
        }
        self.data
            .push_back(if value.is_finite() { value.max(0.0) } else { 0.0 });
    }

    pub fn as_vec(&self) -> Vec<f32> {
        self.data.iter().copied().collect()
    }

    pub fn max_value(&self, min_floor: f32) -> f32 {
        self.data.iter().copied().fold(min_floor, f32::max)
    }
}

/// Informações de um processo na lista.
#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub pid: u32,
    pub creation_time: u64,
    pub name: String,
    pub path: String,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub disk_bytes_per_sec: f64,
    pub threads: u32,
    pub priority_class: u32,
}

/// Informações de um volume de disco local montado (`C:`, `E:`, etc.).
#[derive(Debug, Clone)]
pub struct VolumeInfo {
    pub label: String,
    pub used_bytes: u64,
    pub total_bytes: u64,
}

/// Snapshot completo das métricas de sistema para renderização.
#[derive(Debug, Clone)]
pub struct SystemSnapshot {
    // Hardware estático
    pub cpu_name: String,
    pub cpu_base_mhz: u32,
    pub physical_cores: u32,
    pub logical_cores: u32,
    pub gpu_name: String,
    pub gpu_vram_total: u64,
    pub gpu_shared_total: u64,

    // CPU
    pub cpu_percent: f32,
    pub cpu_current_mhz: u32,
    pub per_core_percent: Vec<f32>,
    pub cpu_history: History,
    pub process_count: u32,
    pub thread_count: u32,
    pub handle_count: u32,
    pub uptime_secs: u64,

    // Memória
    pub mem_total: u64,
    pub mem_used: u64,
    pub mem_avail: u64,
    pub mem_percent: f32,
    pub mem_commit_used: u64,
    pub mem_commit_limit: u64,
    pub mem_cached: u64,
    pub mem_paged_pool: u64,
    pub mem_nonpaged_pool: u64,
    pub mem_history: History,

    // Disco
    pub disk_active_percent: f32,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
    pub disk_active_history: History,
    pub disk_read_history: History,
    pub disk_write_history: History,
    pub volumes: Vec<VolumeInfo>,

    // GPU
    pub gpu_available: bool,
    pub gpu_percent: f32,
    pub gpu_vram_used: u64,
    pub gpu_shared_used: u64,
    pub gpu_core_mhz: u32,
    pub gpu_mem_mhz: u32,
    pub gpu_temp_c: Option<i32>,
    pub gpu_history: History,

    // Rede
    pub net_adapter_name: String,
    pub net_link_speed: u64,
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
    pub net_rx_history: History,
    pub net_tx_history: History,

    // Processos
    pub processes: Vec<ProcessInfo>,
    pub self_pid: u32,
}

#[derive(Debug, Clone, Copy)]
struct ProcPrevSample {
    creation_time: u64,
    cpu_time_100ns: u64,
    io_bytes: Option<u64>,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct SystemProcessorPerformanceInfo {
    idle_time: i64,
    kernel_time: i64,
    user_time: i64,
    dpc_time: i64,
    interrupt_time: i64,
    interrupt_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    #[cfg(target_pointer_width = "64")]
    _pad: u32,
    buffer: *const u16,
}

/// Layout binário exato de `SYSTEM_PROCESS_INFORMATION` no Windows Vista/10/11 (x64 = 256 bytes).
#[repr(C)]
struct SystemProcessInfo {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_wm: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_pid: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool: usize,
    quota_paged_pool: usize,
    quota_peak_nonpaged_pool: usize,
    quota_nonpaged_pool: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    read_operation_count: i64,
    write_operation_count: i64,
    other_operation_count: i64,
    read_transfer_count: i64,
    write_transfer_count: i64,
    other_transfer_count: i64,
}

type NtQuerySystemInfoFn = unsafe extern "system" fn(
    system_information_class: u32,
    system_information: *mut c_void,
    system_information_length: u32,
    return_length: *mut u32,
) -> i32;

type NtQuerySystemInfoExFn = unsafe extern "system" fn(
    system_information_class: u32,
    input_buffer: *const c_void,
    input_buffer_length: u32,
    system_information: *mut c_void,
    system_information_length: u32,
    return_length: *mut u32,
) -> i32;

struct PdhSample {
    cpu_util_percent: Option<f64>,
    cpu_perf_percent: Option<f64>,
    cpu_freq_fallback_mhz: Option<f64>,
    disk_active: f32,
    disk_read: f64,
    disk_write: f64,
    gpu_util: Option<f32>,
    gpu_vram_used: Option<u64>,
    gpu_shared_used: Option<u64>,
    mem_cached_bytes: Option<u64>,
}

/// Gerencia a query PDH para CPU (utilidade e clock dinâmico), Disco, GPU e Cache de Memória (com fallback seguro).
struct PdhCollector {
    query: *mut c_void,
    cpu_util: *mut c_void,
    cpu_perf: *mut c_void,
    cpu_freq: *mut c_void,
    disk_idle_all: *mut c_void,
    disk_idle_total: *mut c_void,
    disk_time_fallback: *mut c_void,
    disk_read: *mut c_void,
    disk_write: *mut c_void,
    gpu_engine: *mut c_void,
    gpu_mem_dedicated: *mut c_void,
    gpu_mem_shared: *mut c_void,
    mem_standby_core: *mut c_void,
    mem_standby_normal: *mut c_void,
    mem_standby_reserve: *mut c_void,
    mem_modified: *mut c_void,
    preferred_luid_tag: Option<String>,
    primed: bool,
}

impl PdhCollector {
    fn new(preferred_luid: Option<LUID>) -> Self {
        let mut query: *mut c_void = null_mut();
        // SAFETY: PdhOpenQueryW inicializa `query` ou retorna erro.
        let status = unsafe { PdhOpenQueryW(null(), 0, &raw mut query) };
        if status != 0 {
            return Self {
                query: null_mut(),
                cpu_util: null_mut(),
                cpu_perf: null_mut(),
                cpu_freq: null_mut(),
                disk_idle_all: null_mut(),
                disk_idle_total: null_mut(),
                disk_time_fallback: null_mut(),
                disk_read: null_mut(),
                disk_write: null_mut(),
                gpu_engine: null_mut(),
                gpu_mem_dedicated: null_mut(),
                gpu_mem_shared: null_mut(),
                mem_standby_core: null_mut(),
                mem_standby_normal: null_mut(),
                mem_standby_reserve: null_mut(),
                mem_modified: null_mut(),
                preferred_luid_tag: None,
                primed: false,
            };
        }

        let cpu_util = add_counter(query, r"\Processor Information(_Total)\% Processor Utility");
        let cpu_perf = add_counter(query, r"\Processor Information(_Total)\% Processor Performance");
        let cpu_freq = add_counter(query, r"\Processor Information(_Total)\Processor Frequency");
        let disk_idle_all = add_counter(query, r"\PhysicalDisk(*)\% Idle Time");
        let disk_idle_total = add_counter(query, r"\PhysicalDisk(_Total)\% Idle Time");
        let disk_time_fallback = add_counter(query, r"\PhysicalDisk(_Total)\% Disk Time");
        let disk_read = add_counter(query, r"\PhysicalDisk(_Total)\Disk Read Bytes/sec");
        let disk_write = add_counter(query, r"\PhysicalDisk(_Total)\Disk Write Bytes/sec");
        let gpu_engine = add_counter(query, r"\GPU Engine(*)\Utilization Percentage");
        let gpu_mem_dedicated = add_counter(query, r"\GPU Adapter Memory(*)\Dedicated Usage");
        let gpu_mem_shared = add_counter(query, r"\GPU Adapter Memory(*)\Shared Usage");

        let mem_standby_core = add_counter(query, r"\Memory\Standby Cache Core Bytes");
        let mem_standby_normal =
            add_counter(query, r"\Memory\Standby Cache Normal Priority Bytes");
        let mem_standby_reserve = add_counter(query, r"\Memory\Standby Cache Reserve Bytes");
        let mem_modified = add_counter(query, r"\Memory\Modified Page List Bytes");

        let preferred_luid_tag = preferred_luid.map(|l| {
            format!("luid_0x{:08x}_0x{:08x}", l.HighPart as u32, l.LowPart)
        });

        // Primeira coleta para preparar contadores baseados em taxa/delta
        // SAFETY: `query` é um handle PDH válido.
        let prime_status = unsafe { PdhCollectQueryData(query) };

        Self {
            query,
            cpu_util,
            cpu_perf,
            cpu_freq,
            disk_idle_all,
            disk_idle_total,
            disk_time_fallback,
            disk_read,
            disk_write,
            gpu_engine,
            gpu_mem_dedicated,
            gpu_mem_shared,
            mem_standby_core,
            mem_standby_normal,
            mem_standby_reserve,
            mem_modified,
            preferred_luid_tag,
            primed: prime_status == 0,
        }
    }

    fn reprime(&mut self) {
        if self.query.is_null() {
            return;
        }
        // SAFETY: `query` é válido durante a vida do PdhCollector.
        let status = unsafe { PdhCollectQueryData(self.query) };
        self.primed = status == 0;
    }

    fn sample(&mut self) -> Option<PdhSample> {
        if self.query.is_null() {
            return None;
        }
        // SAFETY: `query` é válido durante a vida do PdhCollector.
        let status = unsafe { PdhCollectQueryData(self.query) };
        if status != 0 {
            return None;
        }
        if !self.primed {
            self.primed = true;
            return None;
        }

        let cpu_util_percent = get_counter_double(self.cpu_util);
        let cpu_perf_percent = get_counter_double(self.cpu_perf);
        let cpu_freq_fallback_mhz = get_counter_double(self.cpu_freq);

        let disk_active = get_counter_array_double(self.disk_idle_all)
            .and_then(|items| compute_disk_active_from_idle_items(&items))
            .or_else(|| {
                get_counter_double(self.disk_idle_total)
                    .map(|idle| ((100.0 - idle) as f32).clamp(0.0, 100.0))
            })
            .or_else(|| {
                get_counter_double(self.disk_time_fallback)
                    .map(|busy| (busy as f32).clamp(0.0, 100.0))
            })
            .unwrap_or(0.0);

        let disk_read = get_counter_double(self.disk_read).unwrap_or(0.0).max(0.0);
        let disk_write = get_counter_double(self.disk_write).unwrap_or(0.0).max(0.0);

        let gpu_util = self.sample_gpu_util();
        let gpu_vram_used = self.sample_gpu_mem(self.gpu_mem_dedicated);
        let gpu_shared_used = self.sample_gpu_mem(self.gpu_mem_shared);

        let mem_cached_bytes = match (
            get_counter_double(self.mem_standby_core),
            get_counter_double(self.mem_standby_normal),
            get_counter_double(self.mem_standby_reserve),
            get_counter_double(self.mem_modified),
        ) {
            (Some(a), Some(b), Some(c), Some(d)) => {
                let sum = a.max(0.0) + b.max(0.0) + c.max(0.0) + d.max(0.0);
                if sum.is_finite() {
                    Some(sum as u64)
                } else {
                    None
                }
            }
            _ => None,
        };

        Some(PdhSample {
            cpu_util_percent,
            cpu_perf_percent,
            cpu_freq_fallback_mhz,
            disk_active,
            disk_read,
            disk_write,
            gpu_util,
            gpu_vram_used,
            gpu_shared_used,
            mem_cached_bytes,
        })
    }

    fn sample_gpu_util(&self) -> Option<f32> {
        if self.gpu_engine.is_null() {
            return None;
        }
        let items = get_counter_array_double(self.gpu_engine)?;
        if items.is_empty() {
            return Some(0.0);
        }

        // Agrupa por engine físico (ex: luid_..._phys_0_eng_0_engtype_3D) e pega o maior uso.
        let mut by_engine: HashMap<String, f64> = HashMap::new();

        if let Some(ref tag) = self.preferred_luid_tag {
            for (name, val) in &items {
                if !val.is_finite() {
                    continue;
                }
                let lower = name.to_ascii_lowercase();
                if lower.contains(tag) {
                    let key = engine_group_key(&lower);
                    *by_engine.entry(key).or_insert(0.0) += (*val).max(0.0);
                }
            }
            // Se a GPU principal está ociosa/suspensa sem instâncias ativas, retorna 0% em vez de
            // misturar métricas de outra GPU (ex: iGPU em notebook híbrido).
            let max_pct = by_engine.values().copied().fold(0.0f64, f64::max);
            return Some((max_pct as f32).clamp(0.0, 100.0));
        }

        for (name, val) in &items {
            if !val.is_finite() {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            let key = engine_group_key(&lower);
            *by_engine.entry(key).or_insert(0.0) += (*val).max(0.0);
        }

        let max_pct = by_engine.values().copied().fold(0.0f64, f64::max);
        Some((max_pct as f32).clamp(0.0, 100.0))
    }

    fn sample_gpu_mem(&self, counter: *mut c_void) -> Option<u64> {
        if counter.is_null() {
            return None;
        }
        let items = get_counter_array_large(counter)?;
        if let Some(ref tag) = self.preferred_luid_tag {
            let mut sum = 0u64;
            for (name, val) in &items {
                if name.to_ascii_lowercase().contains(tag) {
                    sum = sum.saturating_add((*val).max(0) as u64);
                }
            }
            return Some(sum);
        }
        Some(
            items
                .iter()
                .map(|(_, v)| (*v).max(0) as u64)
                .max()
                .unwrap_or(0),
        )
    }
}

impl Drop for PdhCollector {
    fn drop(&mut self) {
        if !self.query.is_null() {
            // SAFETY: `query` foi aberto por PdhOpenQueryW e nunca foi fechado.
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
        }
    }
}

/// Coletor persistente com estado entre ticks para calcular deltas de CPU, I/O e rede.
pub struct MetricsCollector {
    snapshot: SystemSnapshot,
    pdh: PdhCollector,
    gpu_telemetry: GpuTelemetry,
    nt_query_sys_info: Option<NtQuerySystemInfoFn>,
    nt_query_sys_info_ex: Option<NtQuerySystemInfoExFn>,
    has_hw_gpu: bool,
    mem_cached_from_pdh: bool,

    last_sample_at: Option<Instant>,
    last_net_at: Option<Instant>,
    last_proc_at: Option<Instant>,
    prev_sys_idle: u64,
    prev_sys_kernel: u64,
    prev_sys_user: u64,
    prev_cores: Vec<SystemProcessorPerformanceInfo>,
    prev_net_by_luid: HashMap<u64, (u64, u64)>,
    primary_net_luid: Option<u64>,
    has_net_prev: bool,

    prev_procs: HashMap<u32, ProcPrevSample>,
    path_cache: HashMap<(u32, u64), String>,
    volume_tick: u32,
}

impl MetricsCollector {
    pub fn new() -> Self {
        let (cpu_name, cpu_base_mhz) = query_cpu_registry_info();
        let logical_cores = query_logical_cores().max(1);
        let physical_cores = query_physical_cores().unwrap_or(logical_cores);
        let (gpu_name, gpu_vram_total, gpu_shared_total, gpu_luid, gpu_vendor_id) =
            query_primary_gpu();
        let has_hw_gpu = !gpu_name.is_empty();

        let nt_query_sys_info = load_nt_query_system_information();
        let nt_query_sys_info_ex = load_nt_query_system_information_ex();
        let pdh = PdhCollector::new(gpu_luid);
        let gpu_telemetry = if has_hw_gpu {
            GpuTelemetry::new(gpu_vendor_id, &gpu_name)
        } else {
            GpuTelemetry::new(0, "")
        };

        // SAFETY: GetCurrentProcessId é sempre seguro.
        let self_pid = unsafe { GetCurrentProcessId() };

        let snapshot = SystemSnapshot {
            cpu_name,
            cpu_base_mhz,
            physical_cores,
            logical_cores,
            gpu_name: if has_hw_gpu {
                gpu_name
            } else {
                "GPU não detectada".to_string()
            },
            gpu_vram_total,
            gpu_shared_total,

            cpu_percent: 0.0,
            cpu_current_mhz: cpu_base_mhz,
            per_core_percent: vec![0.0; logical_cores as usize],
            cpu_history: History::new(),
            process_count: 0,
            thread_count: 0,
            handle_count: 0,
            uptime_secs: 0,

            mem_total: 0,
            mem_used: 0,
            mem_avail: 0,
            mem_percent: 0.0,
            mem_commit_used: 0,
            mem_commit_limit: 0,
            mem_cached: 0,
            mem_paged_pool: 0,
            mem_nonpaged_pool: 0,
            mem_history: History::new(),

            disk_active_percent: 0.0,
            disk_read_bps: 0.0,
            disk_write_bps: 0.0,
            disk_active_history: History::new(),
            disk_read_history: History::new(),
            disk_write_history: History::new(),
            volumes: query_volumes(),

            gpu_available: has_hw_gpu,
            gpu_percent: 0.0,
            gpu_vram_used: 0,
            gpu_shared_used: 0,
            gpu_core_mhz: 0,
            gpu_mem_mhz: 0,
            gpu_temp_c: None,
            gpu_history: History::new(),

            net_adapter_name: "Sem conexão ativa".to_string(),
            net_link_speed: 0,
            net_rx_bps: 0.0,
            net_tx_bps: 0.0,
            net_rx_history: History::new(),
            net_tx_history: History::new(),

            processes: Vec::new(),
            self_pid,
        };

        let mut collector = Self {
            snapshot,
            pdh,
            gpu_telemetry,
            nt_query_sys_info,
            nt_query_sys_info_ex,
            has_hw_gpu,
            mem_cached_from_pdh: false,
            last_sample_at: None,
            last_net_at: None,
            last_proc_at: None,
            prev_sys_idle: 0,
            prev_sys_kernel: 0,
            prev_sys_user: 0,
            prev_cores: Vec::new(),
            prev_net_by_luid: HashMap::new(),
            primary_net_luid: None,
            has_net_prev: false,
            prev_procs: HashMap::new(),
            path_cache: HashMap::new(),
            volume_tick: 0,
        };

        // Coleta base inicial (sem dupla coleta PDH em dt=0) para preencher lista e memória na abertura
        collector.refresh_initial();
        collector
    }

    pub fn snapshot(&self) -> &SystemSnapshot {
        &self.snapshot
    }

    fn refresh_initial(&mut self) {
        let now = Instant::now();
        self.last_sample_at = Some(now);
        let _ = self.update_cpu(false);
        let _ = self.update_memory_and_perf(true);
        self.update_gpu_telemetry();
        self.update_network(false);
        self.update_processes(false);
    }

    /// Atualiza todas as métricas e a lista de processos.
    pub fn refresh(&mut self) {
        let now = Instant::now();
        let dt_secs = self
            .last_sample_at
            .map(|prev| now.duration_since(prev).as_secs_f64())
            .unwrap_or(0.0);

        // Se chamado muito rápido (< 150ms, ex: spam de F5 ou pós-término), atualiza lista e memória
        // sem distorcer taxas/históricos baseados em delta de tempo.
        if self.last_sample_at.is_some() && dt_secs < 0.15 {
            let _ = self.update_memory_and_perf(false);
            self.update_processes(false);
            return;
        }

        self.last_sample_at = Some(now);

        let fallback_cpu_pct = self.update_cpu(true);
        let fallback_mem_cached = self.update_memory_and_perf(true);
        self.update_pdh(fallback_cpu_pct, fallback_mem_cached);
        self.update_gpu_telemetry();
        self.update_network(true);
        self.update_processes(true);

        // Atualiza espaço livre dos volumes locais a cada ~10 segundos
        self.volume_tick = self.volume_tick.wrapping_add(1);
        if self.volume_tick.is_multiple_of(10) {
            self.snapshot.volumes = query_volumes();
        }
    }

    /// Atualiza apenas a lista de processos (e contadores de memória/threads) sem avançar os
    /// gráficos de desempenho — usado após ações (encerrar/prioridade) com a UI pausada.
    pub fn refresh_processes_only(&mut self) {
        let _ = self.update_memory_and_perf(false);
        self.update_processes(false);
    }

    /// Recaptura os baselines temporais de CPU, PDH, rede e processos sem empurrar pontos falsos
    /// nos históricos — usado ao despausar a UI para evitar picos/médias distorcidas no 1º tick.
    pub fn reset_rate_baselines(&mut self) {
        let now = Instant::now();
        self.last_sample_at = Some(now);

        // Reancora GetSystemTimes e contadores por núcleo lógico sem alterar o histórico de CPU.
        let _ = self.update_cpu(false);

        // Descarta o delta acumulado no PDH durante o intervalo pausado.
        self.pdh.reprime();

        // Reancora contadores de rede por LUID sem alterar o snapshot exibido nem os históricos.
        if let Some(active_nics) = query_active_physical_nics() {
            let mut next_by_luid = HashMap::with_capacity(active_nics.len());
            for nic in active_nics {
                next_by_luid.insert(nic.luid, (nic.rx_total, nic.tx_total));
            }
            self.prev_net_by_luid = next_by_luid;
            self.last_net_at = Some(now);
            self.has_net_prev = true;
        } else {
            self.prev_net_by_luid.clear();
            self.last_net_at = None;
            self.has_net_prev = false;
        }

        // Reancora tempos acumulados de CPU/E/S dos processos sem substituir `snapshot.processes`.
        self.reset_process_baselines(now);
    }

    fn reset_process_baselines(&mut self, now: Instant) {
        let raw_procs = if let Some(nt_fn) = self.nt_query_sys_info {
            query_processes_nt(nt_fn).unwrap_or_else(query_processes_toolhelp)
        } else {
            query_processes_toolhelp()
        };
        if raw_procs.is_empty() {
            self.prev_procs.clear();
            self.last_proc_at = None;
            return;
        }

        let mut next_prev = HashMap::with_capacity(raw_procs.len());
        let mut seen_pids = HashSet::with_capacity(raw_procs.len());
        for rp in raw_procs {
            if rp.pid == 0 || !seen_pids.insert(rp.pid) {
                continue;
            }
            let mut creation_time = rp.creation_time;
            let mut cpu_100ns = rp.cpu_time_100ns;
            let mut io_bytes = rp.io_bytes;

            if rp.from_toolhelp {
                // SAFETY: handle retornado por OpenProcess é fechado dentro deste bloco.
                let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, rp.pid) };
                if !handle.is_null() {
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
                    // SAFETY: ponteiros válidos e handle aberto com PROCESS_QUERY_LIMITED_INFORMATION.
                    if unsafe {
                        GetProcessTimes(
                            handle,
                            &raw mut create_ft,
                            &raw mut exit_ft,
                            &raw mut kernel_ft,
                            &raw mut user_ft,
                        )
                    } != 0
                    {
                        creation_time = filetime_to_u64(create_ft);
                        cpu_100ns =
                            filetime_to_u64(kernel_ft).saturating_add(filetime_to_u64(user_ft));
                    }

                    let mut io: IO_COUNTERS = unsafe {
                        // SAFETY: struct POD.
                        std::mem::zeroed()
                    };
                    // SAFETY: `handle` válido.
                    if unsafe { GetProcessIoCounters(handle, &raw mut io) } != 0 {
                        io_bytes = Some(io.ReadTransferCount.saturating_add(io.WriteTransferCount));
                    }

                    // SAFETY: fecha o handle aberto acima.
                    unsafe {
                        CloseHandle(handle);
                    }
                }
            }

            next_prev.insert(
                rp.pid,
                ProcPrevSample {
                    creation_time,
                    cpu_time_100ns: cpu_100ns,
                    io_bytes,
                },
            );
        }

        self.prev_procs = next_prev;
        self.last_proc_at = Some(now);
    }

    fn update_cpu(&mut self, compute_deltas: bool) -> Option<f32> {
        let mut fallback_cpu_pct = None;
        let mut idle_ft = FILETIME {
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

        // SAFETY: ponteiros válidos passados para GetSystemTimes.
        let ok = unsafe {
            GetSystemTimes(&raw mut idle_ft, &raw mut kernel_ft, &raw mut user_ft)
        };
        if ok != 0 {
            let idle = filetime_to_u64(idle_ft);
            let kernel = filetime_to_u64(kernel_ft);
            let user = filetime_to_u64(user_ft);

            if compute_deltas && (self.prev_sys_kernel > 0 || self.prev_sys_user > 0) {
                let d_idle = idle.saturating_sub(self.prev_sys_idle);
                let d_kernel = kernel.saturating_sub(self.prev_sys_kernel);
                let d_user = user.saturating_sub(self.prev_sys_user);
                // Em Windows, kernel já inclui idle.
                let total = d_kernel.saturating_add(d_user);
                let busy = total.saturating_sub(d_idle);
                let pct = if total > 0 {
                    (busy as f64 / total as f64 * 100.0) as f32
                } else {
                    0.0
                };
                fallback_cpu_pct = Some(if pct.is_finite() {
                    pct.clamp(0.0, 100.0)
                } else {
                    0.0
                });
            }

            self.prev_sys_idle = idle;
            self.prev_sys_kernel = kernel;
            self.prev_sys_user = user;
        }

        // Uso por núcleo lógico em todos os Processor Groups (> 64 threads via NtQuerySystemInformationEx)
        if let Some(cores) = query_per_core_performance(
            self.nt_query_sys_info_ex,
            self.nt_query_sys_info,
            self.snapshot.logical_cores,
        ) {
            let valid = cores.len();
            if compute_deltas && self.prev_cores.len() == valid {
                self.snapshot.per_core_percent.resize(valid, 0.0);
                for i in 0..valid {
                    let d_idle = cores[i]
                        .idle_time
                        .saturating_sub(self.prev_cores[i].idle_time)
                        .max(0) as u64;
                    let d_kernel = cores[i]
                        .kernel_time
                        .saturating_sub(self.prev_cores[i].kernel_time)
                        .max(0) as u64;
                    let d_user = cores[i]
                        .user_time
                        .saturating_sub(self.prev_cores[i].user_time)
                        .max(0) as u64;
                    let total = d_kernel.saturating_add(d_user);
                    let busy = total.saturating_sub(d_idle);
                    let pct = if total > 0 {
                        (busy as f64 / total as f64 * 100.0) as f32
                    } else {
                        0.0
                    };
                    self.snapshot.per_core_percent[i] = if pct.is_finite() {
                        pct.clamp(0.0, 100.0)
                    } else {
                        0.0
                    };
                }
            }
            self.prev_cores = cores;
        }

        // SAFETY: GetTickCount64 não tem pré-condições.
        self.snapshot.uptime_secs = unsafe { GetTickCount64() } / 1000;
        fallback_cpu_pct
    }

    fn update_memory_and_perf(&mut self, push_history: bool) -> Option<u64> {
        let mut mem: MEMORYSTATUSEX = unsafe {
            // SAFETY: MEMORYSTATUSEX é POD (apenas inteiros).
            std::mem::zeroed()
        };
        mem.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: `mem.dwLength` foi preenchido com o tamanho exato da struct.
        if unsafe { GlobalMemoryStatusEx(&raw mut mem) } != 0 {
            self.snapshot.mem_total = mem.ullTotalPhys;
            self.snapshot.mem_avail = mem.ullAvailPhys;
            self.snapshot.mem_used = mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys);
            let pct = if mem.ullTotalPhys > 0 {
                (self.snapshot.mem_used as f64 / mem.ullTotalPhys as f64 * 100.0) as f32
            } else {
                0.0
            };
            self.snapshot.mem_percent = if pct.is_finite() {
                pct.clamp(0.0, 100.0)
            } else {
                0.0
            };
            if push_history {
                self.snapshot.mem_history.push(self.snapshot.mem_percent);
            }
        }

        let mut system_cache_fallback = None;
        let mut perf: PERFORMANCE_INFORMATION = unsafe {
            // SAFETY: PERFORMANCE_INFORMATION é POD.
            std::mem::zeroed()
        };
        perf.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
        // SAFETY: `perf.cb` foi preenchido corretamente.
        if unsafe { K32GetPerformanceInfo(&raw mut perf, perf.cb) } != 0 {
            let page = perf.PageSize as u64;
            self.snapshot.mem_commit_used = (perf.CommitTotal as u64).saturating_mul(page);
            self.snapshot.mem_commit_limit = (perf.CommitLimit as u64).saturating_mul(page);
            let sys_cache = (perf.SystemCache as u64)
                .saturating_mul(page)
                .min(self.snapshot.mem_total);
            apply_mem_cached_fallback(
                &mut self.snapshot.mem_cached,
                self.mem_cached_from_pdh,
                sys_cache,
            );
            system_cache_fallback = Some(sys_cache);
            self.snapshot.mem_paged_pool = (perf.KernelPaged as u64).saturating_mul(page);
            self.snapshot.mem_nonpaged_pool = (perf.KernelNonpaged as u64).saturating_mul(page);
            if self.snapshot.processes.is_empty() {
                self.snapshot.process_count = perf.ProcessCount;
            }
            self.snapshot.thread_count = perf.ThreadCount;
            self.snapshot.handle_count = perf.HandleCount;
        }
        system_cache_fallback
    }

    fn update_pdh(&mut self, fallback_cpu_pct: Option<f32>, fallback_mem_cached: Option<u64>) {
        let sample = self.pdh.sample();

        // Ponto único de atualização de `cpu_percent` e `cpu_history` por tick de `refresh()`:
        // prioriza `\Processor Information(_Total)\% Processor Utility` (igual ao Gerenciador de
        // Tarefas do Windows 10/11) com fallback automático para `GetSystemTimes()`.
        if let Some(pct) = select_cpu_percent(
            sample.as_ref().and_then(|s| s.cpu_util_percent),
            fallback_cpu_pct,
        ) {
            self.snapshot.cpu_percent = pct;
        }
        self.snapshot.cpu_history.push(self.snapshot.cpu_percent);

        // Atualiza o clock atual mesmo quando o PDH falhar neste tick (fallback via powrprof.dll).
        let pdh_mhz = sample.as_ref().and_then(|s| {
            compute_cpu_current_mhz(
                s.cpu_perf_percent,
                self.snapshot.cpu_base_mhz,
                s.cpu_freq_fallback_mhz,
            )
        });
        if let Some(mhz) = pdh_mhz.or_else(|| query_cpu_power_current_mhz(self.snapshot.logical_cores)) {
            self.snapshot.cpu_current_mhz = mhz;
        }

        // Atualiza cache de memória via PDH (Standby + Modified) ou sinaliza fallback contínuo.
        apply_pdh_mem_cached(
            &mut self.snapshot.mem_cached,
            &mut self.mem_cached_from_pdh,
            sample.as_ref().and_then(|s| s.mem_cached_bytes),
            fallback_mem_cached,
            self.snapshot.mem_total,
        );

        if let Some(sample) = sample {
            self.snapshot.disk_active_percent = sample.disk_active;
            self.snapshot.disk_read_bps = sample.disk_read;
            self.snapshot.disk_write_bps = sample.disk_write;
            self.snapshot.disk_active_history.push(sample.disk_active);
            self.snapshot
                .disk_read_history
                .push((sample.disk_read / (1024.0 * 1024.0)) as f32);
            self.snapshot
                .disk_write_history
                .push((sample.disk_write / (1024.0 * 1024.0)) as f32);

            if self.has_hw_gpu {
                let pct = sample.gpu_util.unwrap_or(0.0);
                self.snapshot.gpu_available = true;
                self.snapshot.gpu_percent = pct;
                self.snapshot.gpu_history.push(pct);
                if let Some(vram) = sample.gpu_vram_used {
                    self.snapshot.gpu_vram_used = vram;
                }
                if let Some(shared) = sample.gpu_shared_used {
                    self.snapshot.gpu_shared_used = shared;
                }
            } else {
                self.snapshot.gpu_available = false;
                self.snapshot.gpu_percent = 0.0;
                self.snapshot.gpu_vram_used = 0;
                self.snapshot.gpu_shared_used = 0;
                self.snapshot.gpu_history.push(0.0);
            }
        } else {
            // Mantém coerência temporal das séries de disco e GPU mesmo se PDH falhar/não estiver pronto.
            self.snapshot
                .disk_active_history
                .push(self.snapshot.disk_active_percent);
            self.snapshot
                .disk_read_history
                .push((self.snapshot.disk_read_bps / (1024.0 * 1024.0)) as f32);
            self.snapshot
                .disk_write_history
                .push((self.snapshot.disk_write_bps / (1024.0 * 1024.0)) as f32);
            if self.has_hw_gpu {
                self.snapshot.gpu_available = true;
                self.snapshot.gpu_history.push(self.snapshot.gpu_percent);
            } else {
                self.snapshot.gpu_available = false;
                self.snapshot.gpu_percent = 0.0;
                self.snapshot.gpu_vram_used = 0;
                self.snapshot.gpu_shared_used = 0;
                self.snapshot.gpu_history.push(0.0);
            }
        }
    }

    fn update_gpu_telemetry(&mut self) {
        if !self.has_hw_gpu {
            self.snapshot.gpu_core_mhz = 0;
            self.snapshot.gpu_mem_mhz = 0;
            self.snapshot.gpu_temp_c = None;
            return;
        }
        let sample = self.gpu_telemetry.sample();
        self.snapshot.gpu_core_mhz = sample.core_mhz.unwrap_or(0);
        self.snapshot.gpu_mem_mhz = sample.mem_mhz.unwrap_or(0);
        self.snapshot.gpu_temp_c = sample.temp_c;
    }

    fn update_network(&mut self, push_history: bool) {
        let now = Instant::now();
        let dt_secs = self
            .last_net_at
            .map(|prev| now.duration_since(prev).as_secs_f64())
            .unwrap_or(0.0);

        let Some(active_nics) = query_active_physical_nics() else {
            return;
        };

        self.last_net_at = Some(now);

        let mut next_by_luid = HashMap::with_capacity(active_nics.len());
        let mut nic_samples = Vec::with_capacity(active_nics.len());

        for nic in active_nics {
            next_by_luid.insert(nic.luid, (nic.rx_total, nic.tx_total));
            let (delta_rx, delta_tx) =
                if let Some(&(prev_rx, prev_tx)) = self.prev_net_by_luid.get(&nic.luid) {
                    (
                        nic.rx_total.saturating_sub(prev_rx),
                        nic.tx_total.saturating_sub(prev_tx),
                    )
                } else {
                    // Primeira amostra desta NIC: não soma histórico acumulado desde o boot!
                    (0, 0)
                };
            nic_samples.push(ActiveNicSample {
                luid: nic.luid,
                name: nic.name,
                link_speed: nic.link_speed,
                rx_total: nic.rx_total,
                tx_total: nic.tx_total,
                delta_rx,
                delta_tx,
            });
        }

        if let Some(chosen_idx) = select_primary_nic(&nic_samples, self.primary_net_luid) {
            let chosen = &nic_samples[chosen_idx];
            self.primary_net_luid = Some(chosen.luid);
            self.snapshot.net_adapter_name = chosen.name.clone();
            self.snapshot.net_link_speed = chosen.link_speed;
            if push_history && self.has_net_prev && dt_secs >= 0.05 {
                let rx_bps = chosen.delta_rx as f64 / dt_secs;
                let tx_bps = chosen.delta_tx as f64 / dt_secs;
                self.snapshot.net_rx_bps = rx_bps;
                self.snapshot.net_tx_bps = tx_bps;
                self.snapshot
                    .net_rx_history
                    .push((rx_bps * 8.0 / 1_000_000.0) as f32);
                self.snapshot
                    .net_tx_history
                    .push((tx_bps * 8.0 / 1_000_000.0) as f32);
            } else if push_history {
                self.snapshot.net_rx_bps = 0.0;
                self.snapshot.net_tx_bps = 0.0;
                self.snapshot.net_rx_history.push(0.0);
                self.snapshot.net_tx_history.push(0.0);
            }
        } else {
            self.primary_net_luid = None;
            self.snapshot.net_adapter_name = "Sem conexão ativa".to_string();
            self.snapshot.net_link_speed = 0;
            self.snapshot.net_rx_bps = 0.0;
            self.snapshot.net_tx_bps = 0.0;
            if push_history {
                self.snapshot.net_rx_history.push(0.0);
                self.snapshot.net_tx_history.push(0.0);
            }
        }

        self.prev_net_by_luid = next_by_luid;
        self.has_net_prev = true;
    }

    fn update_processes(&mut self, update_rates: bool) {
        let now = Instant::now();
        let dt_secs = self
            .last_proc_at
            .map(|prev| now.duration_since(prev).as_secs_f64())
            .unwrap_or(0.0);
        let calc_rates = update_rates && self.last_proc_at.is_some() && dt_secs >= 0.05;

        let raw_procs = if let Some(nt_fn) = self.nt_query_sys_info {
            query_processes_nt(nt_fn).unwrap_or_else(query_processes_toolhelp)
        } else {
            query_processes_toolhelp()
        };

        if raw_procs.is_empty() {
            return;
        }

        let prev_rates: HashMap<(u32, u64), (f32, f64)> = if !calc_rates {
            self.snapshot
                .processes
                .iter()
                .map(|p| ((p.pid, p.creation_time), (p.cpu_percent, p.disk_bytes_per_sec)))
                .collect()
        } else {
            HashMap::new()
        };

        let mut next_prev = HashMap::with_capacity(raw_procs.len());
        let mut procs = Vec::with_capacity(raw_procs.len());
        let cores = self.snapshot.logical_cores as f64;
        let denom_100ns = if calc_rates {
            dt_secs * 10_000_000.0 * cores
        } else {
            0.0
        };

        let mut total_threads: u32 = 0;
        let mut total_handles: u32 = 0;
        let mut seen_pids = HashSet::with_capacity(raw_procs.len());

        for rp in raw_procs {
            if rp.pid == 0 || !seen_pids.insert(rp.pid) {
                continue;
            }
            total_threads = total_threads.saturating_add(rp.threads);
            total_handles = total_handles.saturating_add(rp.handles);

            let mut creation_time = rp.creation_time;
            let mut cpu_100ns = rp.cpu_time_100ns;
            let mut memory_bytes = rp.memory_bytes;
            let mut io_bytes = rp.io_bytes;
            let mut priority_class = 0u32;
            let mut path = String::new();

            // Se já temos o caminho em cache, só abrimos o processo para prioridade ou campos faltantes.
            let cached_path = if creation_time > 0 {
                self.path_cache.get(&(rp.pid, creation_time)).cloned()
            } else {
                None
            };
            if let Some(ref p) = cached_path {
                path = p.clone();
            }

            // SAFETY: handle retornado por OpenProcess é fechado dentro deste bloco.
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, rp.pid) };
            if !handle.is_null() {
                // Fallback de tempos/memória/IO se veio do ToolHelp em vez de NtQuerySystemInformation
                if rp.from_toolhelp {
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
                    // SAFETY: ponteiros válidos e handle aberto com PROCESS_QUERY_LIMITED_INFORMATION.
                    if unsafe {
                        GetProcessTimes(
                            handle,
                            &raw mut create_ft,
                            &raw mut exit_ft,
                            &raw mut kernel_ft,
                            &raw mut user_ft,
                        )
                    } != 0
                    {
                        creation_time = filetime_to_u64(create_ft);
                        cpu_100ns =
                            filetime_to_u64(kernel_ft).saturating_add(filetime_to_u64(user_ft));
                    }

                    let mut pmc: PROCESS_MEMORY_COUNTERS_EX = unsafe {
                        // SAFETY: struct POD.
                        std::mem::zeroed()
                    };
                    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
                    // SAFETY: `pmc.cb` correto.
                    if unsafe { K32GetProcessMemoryInfo(handle, (&raw mut pmc).cast(), pmc.cb) }
                        != 0
                    {
                        memory_bytes = pmc.PrivateUsage.min(pmc.WorkingSetSize) as u64;
                    }

                    let mut io: IO_COUNTERS = unsafe {
                        // SAFETY: struct POD.
                        std::mem::zeroed()
                    };
                    // SAFETY: `handle` válido.
                    if unsafe { GetProcessIoCounters(handle, &raw mut io) } != 0 {
                        io_bytes = Some(io.ReadTransferCount.saturating_add(io.WriteTransferCount));
                    }
                }

                // SAFETY: `handle` válido.
                priority_class = unsafe { GetPriorityClass(handle) };

                if path.is_empty() {
                    if creation_time > 0
                        && let Some(cached) = self.path_cache.get(&(rp.pid, creation_time))
                    {
                        path = cached.clone();
                    } else {
                        let queried = query_process_path(handle);
                        if !queried.is_empty() {
                            if creation_time > 0 {
                                self.path_cache
                                    .insert((rp.pid, creation_time), queried.clone());
                            }
                            path = queried;
                        }
                    }
                }

                // SAFETY: fecha o handle aberto acima.
                unsafe {
                    CloseHandle(handle);
                }
            }

            let (cpu_percent, disk_bps) = if calc_rates {
                let mut cpu_p = 0.0f32;
                let mut io_bps = 0.0f64;
                if let Some(prev) = self.prev_procs.get(&rp.pid)
                    && prev.creation_time == creation_time
                    && denom_100ns > 0.0
                {
                    let d_cpu = cpu_100ns.saturating_sub(prev.cpu_time_100ns);
                    let pct = (d_cpu as f64 / denom_100ns) * 100.0;
                    if pct.is_finite() {
                        cpu_p = pct.clamp(0.0, 100.0) as f32;
                    }
                    if let (Some(cur_io), Some(prev_io)) = (io_bytes, prev.io_bytes) {
                        let d_io = cur_io.saturating_sub(prev_io);
                        let rate = d_io as f64 / dt_secs;
                        if rate.is_finite() {
                            io_bps = rate.max(0.0);
                        }
                    }
                }
                (cpu_p, io_bps)
            } else {
                prev_rates
                    .get(&(rp.pid, creation_time))
                    .copied()
                    .unwrap_or((0.0, 0.0))
            };

            if calc_rates || !self.prev_procs.contains_key(&rp.pid) {
                next_prev.insert(
                    rp.pid,
                    ProcPrevSample {
                        creation_time,
                        cpu_time_100ns: cpu_100ns,
                        io_bytes,
                    },
                );
            } else if let Some(&existing) = self.prev_procs.get(&rp.pid) {
                next_prev.insert(rp.pid, existing);
            }

            procs.push(ProcessInfo {
                pid: rp.pid,
                creation_time,
                name: rp.name,
                path,
                cpu_percent,
                memory_bytes,
                disk_bytes_per_sec: disk_bps,
                threads: rp.threads,
                priority_class,
            });
        }

        if calc_rates || self.last_proc_at.is_none() {
            self.last_proc_at = Some(now);
            self.prev_procs = next_prev;
        }

        // Remove entradas obsoletas do cache de caminhos
        if self.path_cache.len() > procs.len() * 2 + 64 {
            let alive: HashSet<(u32, u64)> =
                procs.iter().map(|p| (p.pid, p.creation_time)).collect();
            self.path_cache.retain(|k, _| alive.contains(k));
        }

        self.snapshot.process_count = procs.len() as u32;
        if total_threads > 0 && self.snapshot.thread_count == 0 {
            self.snapshot.thread_count = total_threads;
        }
        if total_handles > 0 && self.snapshot.handle_count == 0 {
            self.snapshot.handle_count = total_handles;
        }
        self.snapshot.processes = procs;
    }
}

struct RawProcEntry {
    pid: u32,
    ppid: u32,
    creation_time: u64,
    name: String,
    threads: u32,
    handles: u32,
    cpu_time_100ns: u64,
    memory_bytes: u64,
    io_bytes: Option<u64>,
    from_toolhelp: bool,
}

/// Snapshot rápido e fresco de `(pid, ppid, creation_time)` para ações de árvore de processos
/// (evita uso de snapshot velho quando a UI está pausada ou entre ticks).
pub fn snapshot_process_tree_entries() -> Vec<(u32, u32, u64)> {
    let raw = if let Some(nt_fn) = load_nt_query_system_information() {
        query_processes_nt(nt_fn).unwrap_or_else(query_processes_toolhelp)
    } else {
        query_processes_toolhelp()
    };
    raw.into_iter()
        .filter(|p| p.pid != 0)
        .map(|p| (p.pid, p.ppid, p.creation_time))
        .collect()
}

fn query_processes_nt(nt_fn: NtQuerySystemInfoFn) -> Option<Vec<RawProcEntry>> {
    let mut cap_bytes: usize = 256 * 1024;
    let mut aligned: Vec<u64>;
    let mut ret_len: u32 = 0;

    loop {
        aligned = vec![0u64; cap_bytes.div_ceil(8)];
        let byte_len = (aligned.len() * 8) as u32;
        // SAFETY: `aligned` tem alinhamento 8 bytes e tamanho exato `byte_len`.
        let status = unsafe {
            nt_fn(
                SYSTEM_PROCESS_INFORMATION_CLASS,
                aligned.as_mut_ptr().cast::<c_void>(),
                byte_len,
                &raw mut ret_len,
            )
        };
        if status >= 0 {
            break;
        }
        if status == STATUS_INFO_LENGTH_MISMATCH {
            let needed = (ret_len as usize).saturating_add(64 * 1024);
            cap_bytes = needed.max(cap_bytes.saturating_mul(2));
            if cap_bytes > 64 * 1024 * 1024 {
                return None;
            }
            continue;
        }
        return None;
    }

    let buf_bytes = aligned.len() * 8;
    let valid_bytes = if ret_len > 0 {
        (ret_len as usize).min(buf_bytes)
    } else {
        buf_bytes
    };
    let base_ptr = aligned.as_ptr().cast::<u8>();
    let base_addr = base_ptr as usize;
    let end_addr = base_addr.saturating_add(valid_bytes);
    let min_entry_sz = std::mem::size_of::<SystemProcessInfo>();

    let mut out = Vec::with_capacity(256);
    let mut offset: usize = 0;

    while offset.saturating_add(min_entry_sz) <= valid_bytes {
        // SAFETY: `offset + size_of::<SystemProcessInfo>() <= valid_bytes`, e `SystemProcessInfo`
        // é lido com `read_unaligned` caso algum offset não seja múltiplo de 8.
        let info = unsafe {
            std::ptr::read_unaligned(base_ptr.add(offset).cast::<SystemProcessInfo>())
        };

        let pid = info.unique_process_id as u32;
        let ppid = info.inherited_from_pid as u32;

        let name = if !info.image_name.buffer.is_null() && info.image_name.length >= 2 {
            let byte_count = info.image_name.length as usize;
            let char_count = byte_count / 2;
            let str_addr = info.image_name.buffer as usize;
            if str_addr >= base_addr
                && str_addr.saturating_add(char_count * 2) <= end_addr
                && str_addr.is_multiple_of(2)
            {
                // SAFETY: slice UTF-16 integralmente dentro do buffer `aligned` e alinhado a 2 bytes.
                let slice = unsafe { std::slice::from_raw_parts(info.image_name.buffer, char_count) };
                from_wide_nul(slice)
            } else {
                String::new()
            }
        } else if pid == 4 {
            "System".to_string()
        } else if pid == 0 {
            "System Idle Process".to_string()
        } else {
            format!("PID {pid}")
        };

        let creation_time = info.create_time.max(0) as u64;
        let cpu_time_100ns =
            (info.kernel_time.max(0) as u64).saturating_add(info.user_time.max(0) as u64);
        let memory_bytes = if info.working_set_private_size > 0 {
            info.working_set_private_size as u64
        } else {
            info.working_set_size as u64
        };
        let io_total = (info.read_transfer_count.max(0) as u64)
            .saturating_add(info.write_transfer_count.max(0) as u64);

        out.push(RawProcEntry {
            pid,
            ppid,
            creation_time,
            name,
            threads: info.number_of_threads,
            handles: info.handle_count,
            cpu_time_100ns,
            memory_bytes,
            io_bytes: Some(io_total),
            from_toolhelp: false,
        });

        if info.next_entry_offset == 0 {
            break;
        }
        let step = info.next_entry_offset as usize;
        if step < min_entry_sz {
            break;
        }
        match offset.checked_add(step) {
            Some(next) if next < valid_bytes => offset = next,
            _ => break,
        }
    }

    Some(out)
}

fn query_processes_toolhelp() -> Vec<RawProcEntry> {
    // SAFETY: CreateToolhelp32Snapshot é seguro; o handle é fechado ao final.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        return Vec::new();
    }

    let mut entry: PROCESSENTRY32W = unsafe {
        // SAFETY: PROCESSENTRY32W é POD.
        std::mem::zeroed()
    };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    let mut out = Vec::with_capacity(128);
    // SAFETY: `snap` é válido e `entry.dwSize` foi inicializado.
    let mut has_entry = unsafe { Process32FirstW(snap, &raw mut entry) } != 0;
    while has_entry {
        out.push(RawProcEntry {
            pid: entry.th32ProcessID,
            ppid: entry.th32ParentProcessID,
            creation_time: 0,
            name: from_wide_nul(&entry.szExeFile),
            threads: entry.cntThreads,
            handles: 0,
            cpu_time_100ns: 0,
            memory_bytes: 0,
            io_bytes: None,
            from_toolhelp: true,
        });
        // SAFETY: continua enumeração enquanto `snap` está aberto.
        has_entry = unsafe { Process32NextW(snap, &raw mut entry) } != 0;
    }

    // SAFETY: fecha snapshot ToolHelp32.
    unsafe {
        CloseHandle(snap);
    }
    out
}

#[inline]
fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

struct RawActiveNic {
    luid: u64,
    rx_total: u64,
    tx_total: u64,
    name: String,
    link_speed: u64,
}

#[derive(Debug, Clone)]
struct ActiveNicSample {
    luid: u64,
    name: String,
    link_speed: u64,
    rx_total: u64,
    tx_total: u64,
    delta_rx: u64,
    delta_tx: u64,
}

fn best_link_speed(tx: u64, rx: u64) -> u64 {
    let valid = |v: u64| if v == 0 || v == u64::MAX { 0 } else { v };
    valid(tx).max(valid(rx))
}

fn is_excluded_adapter_desc(desc: &str) -> bool {
    const EXCLUDED_TERMS: &[&str] = &[
        "filter",
        "wfp",
        "qos",
        "npcap",
        "lightweight",
        "virtual",
        "wan miniport",
        "teredo",
        "isatap",
        "6to4",
        "loopback",
        "hyper-v",
        "vethernet",
        "wsl",
        "vmware",
        "virtualbox",
        "vbox",
        "wi-fi direct",
        "bluetooth",
        "tap-windows",
        "wintun",
        "wireguard",
        "nordlynx",
        "tailscale",
        "zerotier",
    ];
    let lower = desc.to_ascii_lowercase();
    EXCLUDED_TERMS.iter().any(|term| lower.contains(term))
}

fn is_physical_active_nic(row: &MIB_IF_ROW2, require_hw_flag: bool) -> bool {
    if row.OperStatus != IfOperStatusUp {
        return false;
    }
    // 6 = Ethernet, 71 = Wi-Fi, 23 = PPP, 243/244 = WWAN 4G/5G
    if !matches!(row.Type, 6 | 71 | 23 | 243 | 244) {
        return false;
    }
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    // Rejeita sempre FilterInterface (bit 1 = 0x02) e NotMediaConnected (bit 4 = 0x10)
    if (flags & 0x02) != 0 || (flags & 0x10) != 0 {
        return false;
    }
    // Para Ethernet/Wi-Fi exige endereço MAC; PPP/WWAN podem ter MAC vazio
    if matches!(row.Type, 6 | 71) && row.PhysicalAddressLength == 0 {
        return false;
    }
    if require_hw_flag {
        // Bit 0 = HardwareInterface (0x01), Bit 2 = ConnectorPresent (0x04)
        if (flags & 0x01) == 0 || (flags & 0x04) == 0 {
            return false;
        }
    }
    let desc = from_wide_nul(&row.Description);
    !is_excluded_adapter_desc(&desc)
}

fn query_active_physical_nics() -> Option<Vec<RawActiveNic>> {
    let mut table_ptr: *mut MIB_IF_TABLE2 = null_mut();
    // SAFETY: `table_ptr` é preenchido por GetIfTable2 e liberado com FreeMibTable.
    let status = unsafe { GetIfTable2(&raw mut table_ptr) };
    if status != ERROR_SUCCESS || table_ptr.is_null() {
        return None;
    }

    let mut active_nics: Vec<RawActiveNic> = Vec::new();

    // SAFETY: `table_ptr` é válido e `Table` tem `NumEntries` elementos contíguos.
    // Projetamos o ponteiro diretamente via `&raw const` (sem criar `&[MIB_IF_ROW2; 1]`).
    unsafe {
        let count = (*table_ptr).NumEntries as usize;
        let first = (&raw const (*table_ptr).Table).cast::<MIB_IF_ROW2>();
        let rows = if count > 0 {
            std::slice::from_raw_parts(first, count)
        } else {
            &[]
        };

        for require_hw in [true, false] {
            for row in rows {
                if is_physical_active_nic(row, require_hw) {
                    let luid = row.InterfaceLuid.Value;
                    let name = from_wide_nul(&row.Description).trim().to_string();
                    let link_speed = best_link_speed(row.TransmitLinkSpeed, row.ReceiveLinkSpeed);
                    active_nics.push(RawActiveNic {
                        luid,
                        rx_total: row.InOctets,
                        tx_total: row.OutOctets,
                        name,
                        link_speed,
                    });
                }
            }
            if !active_nics.is_empty() {
                break;
            }
        }

        FreeMibTable(table_ptr.cast::<c_void>());
    }

    Some(active_nics)
}

/// Seleciona a NIC física principal com histerese para evitar dupla contagem e alternância em idle.
fn select_primary_nic(nics: &[ActiveNicSample], current_luid: Option<u64>) -> Option<usize> {
    if nics.is_empty() {
        return None;
    }

    let mut best_idx = 0usize;
    for (idx, nic) in nics.iter().enumerate().skip(1) {
        let best = &nics[best_idx];
        let nic_key = (
            nic.delta_rx.saturating_add(nic.delta_tx),
            nic.rx_total.saturating_add(nic.tx_total),
            nic.link_speed,
        );
        let best_key = (
            best.delta_rx.saturating_add(best.delta_tx),
            best.rx_total.saturating_add(best.tx_total),
            best.link_speed,
        );
        if nic_key > best_key || (nic_key == best_key && nic.luid < best.luid) {
            best_idx = idx;
        }
    }

    if let Some(cur_luid) = current_luid
        && let Some(cur_idx) = nics.iter().position(|n| n.luid == cur_luid)
    {
        if best_idx == cur_idx {
            return Some(cur_idx);
        }
        let cur_delta = nics[cur_idx]
            .delta_rx
            .saturating_add(nics[cur_idx].delta_tx);
        let best_delta = nics[best_idx]
            .delta_rx
            .saturating_add(nics[best_idx].delta_tx);
        let significantly_higher = best_delta >= cur_delta.saturating_mul(2)
            && best_delta.saturating_sub(cur_delta) >= NET_SWITCH_MIN_BYTES;
        if significantly_higher {
            return Some(best_idx);
        }
        return Some(cur_idx);
    }

    Some(best_idx)
}

fn query_process_path(handle: HANDLE) -> String {
    let mut cap = 1024usize;
    while cap <= 32_768 {
        let mut buf = vec![0u16; cap];
        let mut size = buf.len() as u32;
        // SAFETY: `buf` tem tamanho `size` e `handle` é válido.
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &raw mut size) };
        if ok != 0 {
            let n = (size as usize).min(buf.len());
            if n > 0 {
                return String::from_utf16_lossy(&buf[..n]);
            }
            return String::new();
        }
        // SAFETY: lê último código de erro da thread.
        if unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER {
            cap = cap.saturating_mul(2);
        } else {
            break;
        }
    }
    String::new()
}

fn query_active_processor_group_count() -> u16 {
    let k32 = to_wide("kernel32.dll");
    // SAFETY: kernel32.dll está sempre carregada no processo.
    unsafe {
        let module = GetModuleHandleW(k32.as_ptr());
        if !module.is_null()
            && let Some(proc) = GetProcAddress(
                module,
                c"GetActiveProcessorGroupCount".as_ptr().cast::<u8>(),
            )
        {
            let func: unsafe extern "system" fn() -> u16 = std::mem::transmute(proc);
            let groups = func();
            if groups > 0 {
                return groups;
            }
        }
    }
    1
}

fn query_active_processor_count(group_number: u16) -> Option<u32> {
    let k32 = to_wide("kernel32.dll");
    // SAFETY: kernel32.dll está sempre carregada no processo.
    unsafe {
        let module = GetModuleHandleW(k32.as_ptr());
        if !module.is_null()
            && let Some(proc) =
                GetProcAddress(module, c"GetActiveProcessorCount".as_ptr().cast::<u8>())
        {
            let func: unsafe extern "system" fn(u16) -> u32 = std::mem::transmute(proc);
            let n = func(group_number);
            if n > 0 {
                return Some(n);
            }
        }
    }
    None
}

fn query_logical_cores() -> u32 {
    // Usa GetActiveProcessorCount(ALL_PROCESSOR_GROUPS = 0xFFFF) para suportar >64 threads.
    if let Some(n) = query_active_processor_count(0xFFFF) {
        return n;
    }

    let mut info: SYSTEM_INFO = unsafe {
        // SAFETY: SYSTEM_INFO é POD.
        std::mem::zeroed()
    };
    // SAFETY: ponteiro válido.
    unsafe {
        GetSystemInfo(&raw mut info);
    }
    info.dwNumberOfProcessors.max(1)
}

fn query_physical_cores() -> Option<u32> {
    let mut len = 0u32;
    // SAFETY: consulta tamanho necessário com ponteiro nulo.
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, null_mut(), &raw mut len);
        if GetLastError() != ERROR_INSUFFICIENT_BUFFER || len == 0 {
            return None;
        }
    }
    // Buffer alinhado a 8 bytes (`u64`) conforme requisito de SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX.
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let mut actual_len = (buf.len() * 8) as u32;
    // SAFETY: `buf` tem alinhamento 8 bytes e `actual_len` bytes disponíveis.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            buf.as_mut_ptr()
                .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>(),
            &raw mut actual_len,
        )
    };
    if ok == 0 {
        return None;
    }
    let bytes_ptr = buf.as_ptr().cast::<u8>();
    let valid_len = (actual_len as usize).min(buf.len() * 8);
    let mut offset = 0usize;
    let mut cores = 0u32;
    while offset + 8 <= valid_len {
        // SAFETY: `offset + 8 <= valid_len`, ler o campo `Size` (u32 no offset 4) é seguro.
        let rec_size = unsafe {
            let p = bytes_ptr.add(offset + 4).cast::<u32>();
            std::ptr::read_unaligned(p) as usize
        };
        if rec_size < 8 || offset + rec_size > valid_len {
            break;
        }
        cores += 1;
        offset += rec_size;
    }
    (cores > 0).then_some(cores)
}

fn query_cpu_registry_info() -> (String, u32) {
    let subkey = to_wide(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
    let mut hkey: HKEY = null_mut();
    // SAFETY: abre chave somente-leitura no HKLM e fecha logo abaixo.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            0,
            KEY_READ,
            &raw mut hkey,
        )
    };
    if status != ERROR_SUCCESS {
        return ("Processador".to_string(), 0);
    }

    let name_val = to_wide("ProcessorNameString");
    let mut name_buf = [0u16; 256];
    let mut name_bytes = (name_buf.len() * 2) as u32;
    // SAFETY: lê string UTF-16 da chave aberta.
    let name_ok = unsafe {
        RegGetValueW(
            hkey,
            null(),
            name_val.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            name_buf.as_mut_ptr().cast::<c_void>(),
            &raw mut name_bytes,
        )
    };
    let name = if name_ok == ERROR_SUCCESS {
        let trimmed = from_wide_nul(&name_buf).trim().to_string();
        if trimmed.is_empty() {
            "Processador".to_string()
        } else {
            trimmed
        }
    } else {
        "Processador".to_string()
    };

    let mhz_val = to_wide("~MHz");
    let mut mhz = 0u32;
    let mut mhz_bytes = std::mem::size_of::<u32>() as u32;
    // SAFETY: lê DWORD da chave aberta.
    let _ = unsafe {
        RegGetValueW(
            hkey,
            null(),
            mhz_val.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut mhz).cast::<c_void>(),
            &raw mut mhz_bytes,
        )
    };

    // SAFETY: fecha a chave aberta acima.
    unsafe {
        RegCloseKey(hkey);
    }

    (name, mhz)
}

fn query_volumes() -> Vec<VolumeInfo> {
    let mut buf = [0u16; 512];
    // SAFETY: `buf` tem tamanho explícito passado para GetLogicalDriveStringsW.
    let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
    if len == 0 || len >= buf.len() {
        return Vec::new();
    }

    let mut volumes = Vec::new();
    for slice in buf[..len].split(|&c| c == 0) {
        if slice.is_empty() {
            continue;
        }
        let mut root = slice.to_vec();
        root.push(0);

        // Ignora unidades de rede (evita travamentos de 20-60s), CD-ROM e removíveis vazios.
        // SAFETY: `root` é terminado em NUL.
        let drive_type = unsafe { GetDriveTypeW(root.as_ptr()) };
        if drive_type != DRIVE_FIXED {
            continue;
        }

        let mut _avail = 0u64;
        let mut total = 0u64;
        let mut free = 0u64;
        // SAFETY: `root` é terminado em NUL.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                root.as_ptr(),
                &raw mut _avail,
                &raw mut total,
                &raw mut free,
            )
        };
        if ok != 0 && total > 0 {
            let label = String::from_utf16_lossy(slice)
                .trim_end_matches('\\')
                .to_string();
            volumes.push(VolumeInfo {
                label,
                used_bytes: total.saturating_sub(free),
                total_bytes: total,
            });
        }
    }
    volumes
}

#[repr(C)]
struct DxgiAdapterDesc1 {
    description: [u16; 128],
    vendor_id: u32,
    device_id: u32,
    sub_sys_id: u32,
    revision: u32,
    dedicated_video_memory: usize,
    dedicated_system_memory: usize,
    shared_system_memory: usize,
    adapter_luid: LUID,
    flags: u32,
}

const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

/// Consulta nome, VRAM dedicada, memória compartilhada, LUID e VendorID da GPU principal via DXGI.
fn query_primary_gpu() -> (String, u64, u64, Option<LUID>, u32) {
    let dll_name = to_wide("dxgi.dll");
    // SAFETY: carrega `dxgi.dll` dinamicamente e descarrega ao final.
    let module = unsafe { LoadLibraryW(dll_name.as_ptr()) };
    if module.is_null() {
        return (String::new(), 0, 0, None, 0);
    }

    let proc_name = c"CreateDXGIFactory1";
    // SAFETY: `module` é um HMODULE válido.
    let proc = unsafe { GetProcAddress(module, proc_name.as_ptr().cast::<u8>()) };
    let Some(proc) = proc else {
        // SAFETY: libera o módulo carregado acima.
        unsafe {
            FreeLibrary(module);
        }
        return (String::new(), 0, 0, None, 0);
    };

    type CreateDxgiFactory1Fn =
        unsafe extern "system" fn(riid: *const GUID, pp_factory: *mut *mut c_void) -> i32;
    // SAFETY: assinatura oficial de CreateDXGIFactory1.
    let create_factory: CreateDxgiFactory1Fn = unsafe { std::mem::transmute(proc) };

    // IID_IDXGIFactory1 = {770aae78-f26f-4dba-a829-253c83d1b387}
    let iid_factory1 = GUID {
        data1: 0x770a_ae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };

    let mut factory: *mut c_void = null_mut();
    // SAFETY: chama CreateDXGIFactory1 com ponteiros válidos.
    let hr = unsafe { create_factory(&raw const iid_factory1, &raw mut factory) };
    if hr < 0 || factory.is_null() {
        // SAFETY: libera dxgi.dll.
        unsafe {
            FreeLibrary(module);
        }
        return (String::new(), 0, 0, None, 0);
    }

    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
    type EnumAdapters1Fn =
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    type GetDesc1Fn = unsafe extern "system" fn(*mut c_void, *mut DxgiAdapterDesc1) -> i32;

    let mut best_name = String::new();
    let mut best_vram = 0u64;
    let mut best_shared = 0u64;
    let mut best_luid = None;
    let mut best_vendor = 0u32;

    // SAFETY: índices padrão da vtable COM:
    // IUnknown::Release = 2, IDXGIFactory1::EnumAdapters1 = 12, IDXGIAdapter1::GetDesc1 = 10.
    unsafe {
        let factory_vtbl = *(factory.cast::<*const *const c_void>());
        let enum_adapters1: EnumAdapters1Fn = std::mem::transmute(*factory_vtbl.add(12));
        let factory_release: ReleaseFn = std::mem::transmute(*factory_vtbl.add(2));

        let mut idx = 0u32;
        loop {
            let mut adapter: *mut c_void = null_mut();
            let hr_enum = enum_adapters1(factory, idx, &raw mut adapter);
            if hr_enum < 0 || adapter.is_null() {
                break;
            }
            let adapter_vtbl = *(adapter.cast::<*const *const c_void>());
            let get_desc1: GetDesc1Fn = std::mem::transmute(*adapter_vtbl.add(10));
            let adapter_release: ReleaseFn = std::mem::transmute(*adapter_vtbl.add(2));

            let mut desc: DxgiAdapterDesc1 = std::mem::zeroed();
            if get_desc1(adapter, &raw mut desc) >= 0 {
                let is_software = (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;
                if !is_software {
                    let vram = desc.dedicated_video_memory as u64;
                    let shared = desc.shared_system_memory as u64;
                    let desc_name = from_wide_nul(&desc.description).trim().to_string();
                    if !desc_name.is_empty() && (best_name.is_empty() || vram > best_vram) {
                        best_name = desc_name;
                        best_vram = vram;
                        best_shared = shared;
                        best_luid = Some(desc.adapter_luid);
                        best_vendor = desc.vendor_id;
                    }
                }
            }

            adapter_release(adapter);
            idx += 1;
        }

        factory_release(factory);
        FreeLibrary(module);
    }

    (best_name, best_vram, best_shared, best_luid, best_vendor)
}

fn load_nt_query_system_information() -> Option<NtQuerySystemInfoFn> {
    let dll = to_wide("ntdll.dll");
    // SAFETY: ntdll.dll está permanentemente carregada em todo processo Windows.
    let module = unsafe { GetModuleHandleW(dll.as_ptr()) };
    if module.is_null() {
        return None;
    }
    let name = c"NtQuerySystemInformation";
    // SAFETY: `module` é um handle válido de ntdll.dll.
    let proc = unsafe { GetProcAddress(module, name.as_ptr().cast::<u8>()) };
    proc.map(|p| {
        // SAFETY: assinatura padrão de NtQuerySystemInformation.
        unsafe { std::mem::transmute::<_, NtQuerySystemInfoFn>(p) }
    })
}

fn load_nt_query_system_information_ex() -> Option<NtQuerySystemInfoExFn> {
    let dll = to_wide("ntdll.dll");
    // SAFETY: ntdll.dll está permanentemente carregada em todo processo Windows.
    let module = unsafe { GetModuleHandleW(dll.as_ptr()) };
    if module.is_null() {
        return None;
    }
    let name = c"NtQuerySystemInformationEx";
    // SAFETY: `module` é um handle válido de ntdll.dll.
    let proc = unsafe { GetProcAddress(module, name.as_ptr().cast::<u8>()) };
    proc.map(|p| {
        // SAFETY: assinatura padrão de NtQuerySystemInformationEx.
        unsafe { std::mem::transmute::<_, NtQuerySystemInfoExFn>(p) }
    })
}

/// Consulta os contadores de desempenho por núcleo lógico em todos os Processor Groups (> 64 threads),
/// usando `NtQuerySystemInformationEx` (classe 8 + `u16` do grupo) com fallback para `NtQuerySystemInformation`.
fn query_per_core_performance(
    nt_ex: Option<NtQuerySystemInfoExFn>,
    nt_fallback: Option<NtQuerySystemInfoFn>,
    logical_cores: u32,
) -> Option<Vec<SystemProcessorPerformanceInfo>> {
    let item_sz = std::mem::size_of::<SystemProcessorPerformanceInfo>();

    if let Some(nt_ex_fn) = nt_ex {
        let group_count = query_active_processor_group_count();
        let mut all_cores = Vec::with_capacity(logical_cores as usize);
        let mut ex_ok = true;

        for group in 0..group_count {
            let mut count = query_active_processor_count(group)
                .unwrap_or(64)
                .clamp(1, 64) as usize;
            let mut buf = vec![SystemProcessorPerformanceInfo::default(); count];
            let mut ret_len = 0u32;
            // SAFETY: `group` é `u16` válido (2 bytes) e `buf` tem capacidade exata `count * item_sz`.
            let mut status = unsafe {
                nt_ex_fn(
                    SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS,
                    (&raw const group).cast::<c_void>(),
                    std::mem::size_of::<u16>() as u32,
                    buf.as_mut_ptr().cast::<c_void>(),
                    (count * item_sz) as u32,
                    &raw mut ret_len,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH && ret_len as usize >= item_sz {
                count = (ret_len as usize).div_ceil(item_sz);
                buf.resize(count, SystemProcessorPerformanceInfo::default());
                // SAFETY: `buf` redimensionado para o tamanho informado pelo kernel.
                status = unsafe {
                    nt_ex_fn(
                        SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS,
                        (&raw const group).cast::<c_void>(),
                        std::mem::size_of::<u16>() as u32,
                        buf.as_mut_ptr().cast::<c_void>(),
                        (count * item_sz) as u32,
                        &raw mut ret_len,
                    )
                };
            }
            if status < 0 {
                ex_ok = false;
                break;
            }
            let valid = (ret_len as usize / item_sz).min(buf.len());
            all_cores.extend_from_slice(&buf[..valid]);
        }

        if ex_ok && !all_cores.is_empty() {
            return Some(all_cores);
        }
    }

    let nt_fn = nt_fallback?;
    let mut count = (logical_cores as usize).clamp(1, 64);
    let mut buf = vec![SystemProcessorPerformanceInfo::default(); count];
    let mut ret_len = 0u32;
    // SAFETY: `buf` tem capacidade exata `count * item_sz`.
    let mut status = unsafe {
        nt_fn(
            SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS,
            buf.as_mut_ptr().cast::<c_void>(),
            (count * item_sz) as u32,
            &raw mut ret_len,
        )
    };
    if status == STATUS_INFO_LENGTH_MISMATCH && ret_len as usize >= item_sz {
        count = (ret_len as usize).div_ceil(item_sz);
        buf.resize(count, SystemProcessorPerformanceInfo::default());
        // SAFETY: `buf` redimensionado para o tamanho informado pelo kernel.
        status = unsafe {
            nt_fn(
                SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS,
                buf.as_mut_ptr().cast::<c_void>(),
                (count * item_sz) as u32,
                &raw mut ret_len,
            )
        };
    }
    if status < 0 {
        return None;
    }
    let valid = (ret_len as usize / item_sz).min(buf.len());
    buf.truncate(valid);
    (!buf.is_empty()).then_some(buf)
}

fn add_counter(query: *mut c_void, path: &str) -> *mut c_void {
    let wide = to_wide(path);
    let mut counter: *mut c_void = null_mut();
    // SAFETY: `query` válido e `wide` terminado em NUL.
    let status = unsafe { PdhAddEnglishCounterW(query, wide.as_ptr(), 0, &raw mut counter) };
    if status == 0 { counter } else { null_mut() }
}

#[inline]
fn is_pdh_cstatus_valid(cstatus: u32) -> bool {
    matches!(cstatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)
}

fn get_counter_double(counter: *mut c_void) -> Option<f64> {
    if counter.is_null() {
        return None;
    }
    let mut val: PDH_FMT_COUNTERVALUE = unsafe {
        // SAFETY: struct POD.
        std::mem::zeroed()
    };
    // SAFETY: `counter` foi adicionado à query PDH.
    let status = unsafe {
        PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, null_mut(), &raw mut val)
    };
    if status == 0 && is_pdh_cstatus_valid(val.CStatus) {
        // SAFETY: solicitado formato `PDH_FMT_DOUBLE`.
        let v = unsafe { val.Anonymous.doubleValue };
        v.is_finite().then_some(v)
    } else {
        None
    }
}

fn get_counter_array_double(counter: *mut c_void) -> Option<Vec<(String, f64)>> {
    if counter.is_null() {
        return None;
    }
    let mut buf_size = 0u32;
    let mut item_count = 0u32;
    // SAFETY: consulta tamanho necessário do array PDH.
    let st = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &raw mut buf_size,
            &raw mut item_count,
            null_mut(),
        )
    };
    if st != PDH_MORE_DATA || buf_size == 0 {
        return None;
    }

    let words = (buf_size as usize).div_ceil(8);
    let mut aligned = vec![0u64; words];
    let total_bytes = aligned.len() * 8;
    let ptr = aligned.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    // SAFETY: `aligned` tem tamanho >= `buf_size` e alinhamento de 8 bytes.
    let st2 = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &raw mut buf_size,
            &raw mut item_count,
            ptr,
        )
    };
    if st2 != 0 {
        return None;
    }

    let item_sz = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    let max_items = total_bytes / item_sz;
    let safe_count = (item_count as usize).min(max_items);
    let buf_start = aligned.as_ptr() as usize;
    let buf_end = buf_start.saturating_add(total_bytes);

    let mut out = Vec::with_capacity(safe_count);
    // SAFETY: `safe_count * item_sz <= total_bytes`.
    let slice = unsafe { std::slice::from_raw_parts(ptr, safe_count) };
    for item in slice {
        if is_pdh_cstatus_valid(item.FmtValue.CStatus) && !item.szName.is_null() {
            let name = wide_ptr_to_string_bounded(item.szName, buf_start, buf_end);
            // SAFETY: solicitado `PDH_FMT_DOUBLE`.
            let v = unsafe { item.FmtValue.Anonymous.doubleValue };
            if v.is_finite() {
                out.push((name, v));
            }
        }
    }
    Some(out)
}

fn get_counter_array_large(counter: *mut c_void) -> Option<Vec<(String, i64)>> {
    if counter.is_null() {
        return None;
    }
    let mut buf_size = 0u32;
    let mut item_count = 0u32;
    // SAFETY: consulta tamanho necessário.
    let st = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_LARGE,
            &raw mut buf_size,
            &raw mut item_count,
            null_mut(),
        )
    };
    if st != PDH_MORE_DATA || buf_size == 0 {
        return None;
    }

    let words = (buf_size as usize).div_ceil(8);
    let mut aligned = vec![0u64; words];
    let total_bytes = aligned.len() * 8;
    let ptr = aligned.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    // SAFETY: buffer com alinhamento 8 bytes e tamanho >= `buf_size`.
    let st2 = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_LARGE,
            &raw mut buf_size,
            &raw mut item_count,
            ptr,
        )
    };
    if st2 != 0 {
        return None;
    }

    let item_sz = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    let max_items = total_bytes / item_sz;
    let safe_count = (item_count as usize).min(max_items);
    let buf_start = aligned.as_ptr() as usize;
    let buf_end = buf_start.saturating_add(total_bytes);

    let mut out = Vec::with_capacity(safe_count);
    // SAFETY: `safe_count * item_sz <= total_bytes`.
    let slice = unsafe { std::slice::from_raw_parts(ptr, safe_count) };
    for item in slice {
        if is_pdh_cstatus_valid(item.FmtValue.CStatus) && !item.szName.is_null() {
            let name = wide_ptr_to_string_bounded(item.szName, buf_start, buf_end);
            // SAFETY: solicitado `PDH_FMT_LARGE`.
            let v = unsafe { item.FmtValue.Anonymous.largeValue };
            out.push((name, v));
        }
    }
    Some(out)
}

fn wide_ptr_to_string_bounded(ptr: *const u16, buf_start: usize, buf_end: usize) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let addr = ptr as usize;
    let max_chars = if addr >= buf_start && addr < buf_end {
        ((buf_end - addr) / 2).min(1024)
    } else {
        1024
    };
    let mut len = 0usize;
    // SAFETY: checa `len < max_chars` ANTES de desreferenciar `*ptr.add(len)` (sem off-by-one).
    unsafe {
        while len < max_chars && *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

/// Calcula o maior `% Tempo ativo` entre os discos físicos a partir de `\PhysicalDisk(*)\% Idle Time`,
/// ignorando `_Total` (que é a média aritmética e dilui a saturação de um disco por `1/N`).
fn compute_disk_active_from_idle_items(items: &[(String, f64)]) -> Option<f32> {
    let mut max_active: Option<f32> = None;
    for (name, idle) in items {
        if name.trim().eq_ignore_ascii_case("_total") || !idle.is_finite() {
            continue;
        }
        let active = ((100.0 - *idle) as f32).clamp(0.0, 100.0);
        max_active = Some(match max_active {
            Some(cur) => cur.max(active),
            None => active,
        });
    }
    max_active
}

/// Seleciona a porcentagem de CPU priorizando `% Processor Utility` via PDH (padrão do Gerenciador
/// de Tarefas do Windows 10/11) com fallback para `% Processor Time` via `GetSystemTimes()`.
fn select_cpu_percent(pdh_utility: Option<f64>, fallback_sys_times: Option<f32>) -> Option<f32> {
    if let Some(util) = pdh_utility
        && util.is_finite()
        && util >= 0.0
    {
        let clamped = (util as f32).clamp(0.0, 100.0);
        return Some(if clamped == 0.0 { 0.0 } else { clamped });
    }
    fallback_sys_times.map(|pct| {
        if pct.is_finite() {
            let clamped = pct.clamp(0.0, 100.0);
            if clamped == 0.0 { 0.0 } else { clamped }
        } else {
            0.0
        }
    })
}

fn apply_mem_cached_fallback(mem_cached: &mut u64, mem_cached_from_pdh: bool, sys_cache: u64) {
    if !mem_cached_from_pdh {
        *mem_cached = sys_cache;
    }
}

fn apply_pdh_mem_cached(
    mem_cached: &mut u64,
    mem_cached_from_pdh: &mut bool,
    pdh_cached: Option<u64>,
    fallback_sys_cache: Option<u64>,
    mem_total: u64,
) {
    if let Some(cached) = pdh_cached {
        *mem_cached_from_pdh = true;
        *mem_cached = cached.min(mem_total);
    } else {
        *mem_cached_from_pdh = false;
        if let Some(fallback) = fallback_sys_cache {
            *mem_cached = fallback.min(mem_total);
        }
    }
}

/// Calcula o clock efetivo atual (MHz) como no Gerenciador de Tarefas do Windows:
/// `cpu_base_mhz * (% Processor Performance / 100.0)`.
///
/// Nota: `\Processor Information(_Total)\Processor Frequency` já retorna a frequência do P-state
/// atual (não a nominal/base), por isso é usado apenas como fallback caso `% Processor Performance`
/// ou `cpu_base_mhz` estejam indisponíveis — nunca como base para multiplicação.
fn compute_cpu_current_mhz(
    perf_percent: Option<f64>,
    base_mhz: u32,
    pdh_pstate_mhz: Option<f64>,
) -> Option<u32> {
    if let Some(perf) = perf_percent
        && perf.is_finite()
        && perf > 0.0
        && base_mhz > 0
    {
        let mhz = (base_mhz as f64) * (perf / 100.0);
        if mhz.is_finite() && mhz > 0.0 {
            return Some(mhz.round().clamp(100.0, 20_000.0) as u32);
        }
    }
    if let Some(pstate) = pdh_pstate_mhz
        && pstate.is_finite()
        && pstate >= 100.0
    {
        return Some(pstate.round().clamp(100.0, 20_000.0) as u32);
    }
    None
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorPowerInfo {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

/// Fallback via `powrprof.dll!CallNtPowerInformation(ProcessorInformation)` caso PDH esteja indisponível.
fn query_cpu_power_current_mhz(logical_cores: u32) -> Option<u32> {
    const PROCESSOR_INFORMATION_LEVEL: i32 = 11;

    let dll_name = to_wide("powrprof.dll");
    // SAFETY: carrega `powrprof.dll` dinamicamente e descarrega ao final.
    let module = unsafe { LoadLibraryW(dll_name.as_ptr()) };
    if module.is_null() {
        return None;
    }

    let proc_name = c"CallNtPowerInformation";
    // SAFETY: `module` é um HMODULE válido.
    let proc = unsafe { GetProcAddress(module, proc_name.as_ptr().cast::<u8>()) };
    let Some(proc) = proc else {
        // SAFETY: libera `powrprof.dll`.
        unsafe {
            FreeLibrary(module);
        }
        return None;
    };

    type CallNtPowerInfoFn = unsafe extern "system" fn(
        information_level: i32,
        input_buffer: *const c_void,
        input_buffer_length: u32,
        output_buffer: *mut c_void,
        output_buffer_length: u32,
    ) -> i32;
    // SAFETY: assinatura oficial de CallNtPowerInformation.
    let call_nt_power: CallNtPowerInfoFn = unsafe { std::mem::transmute(proc) };

    // `CallNtPowerInformation(ProcessorInformation)` opera sobre o Processor Group 0;
    // dimensionar exatamente com `GetActiveProcessorCount(0)` evita falha em sistemas > 64 threads.
    let count = query_active_processor_count(0)
        .unwrap_or(logical_cores.min(64))
        .clamp(1, 64) as usize;
    let mut infos = vec![ProcessorPowerInfo::default(); count];
    let out_len = (infos.len() * std::mem::size_of::<ProcessorPowerInfo>()) as u32;
    // SAFETY: `infos` tem tamanho exato `out_len` bytes.
    let status = unsafe {
        call_nt_power(
            PROCESSOR_INFORMATION_LEVEL,
            null(),
            0,
            infos.as_mut_ptr().cast::<c_void>(),
            out_len,
        )
    };
    // SAFETY: libera `powrprof.dll`.
    unsafe {
        FreeLibrary(module);
    }

    if status < 0 {
        return None;
    }

    let mut sum = 0u64;
    let mut valid = 0u64;
    for info in &infos {
        if info.current_mhz > 0 {
            sum += info.current_mhz as u64;
            valid += 1;
        }
    }
    sum.checked_div(valid).map(|avg| avg as u32)
}

fn engine_group_key(instance_lower: &str) -> String {
    if let Some(pos) = instance_lower.find("luid_") {
        instance_lower[pos..].to_string()
    } else if let Some(pos) = instance_lower.find("engtype_") {
        instance_lower[pos..].to_string()
    } else {
        instance_lower.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_fixed_length() {
        let mut h = History::new();
        assert_eq!(h.as_vec().len(), HISTORY_LEN);
        for i in 0..100 {
            h.push(i as f32);
        }
        let v = h.as_vec();
        assert_eq!(v.len(), HISTORY_LEN);
        assert_eq!(*v.last().unwrap(), 99.0);
        assert_eq!(v[0], 40.0);
    }

    #[test]
    fn cpu_current_mhz_computation() {
        // Multiplica a frequência base do registro por % Processor Performance (Turbo > 100%)
        assert_eq!(compute_cpu_current_mhz(Some(125.0), 3600, Some(3600.0)), Some(4500));
        // Redução de clock em idle (< 100%): NÃO deve multiplicar duas vezes pelo P-state atual (1600)
        assert_eq!(compute_cpu_current_mhz(Some(45.8), 3492, Some(1600.0)), Some(1599));
        // Fallback para Processor Frequency (P-state atual) quando % Processor Performance está ausente
        assert_eq!(compute_cpu_current_mhz(None, 3492, Some(1600.0)), Some(1600));
        // Fallback para P-state quando base_mhz == 0
        assert_eq!(compute_cpu_current_mhz(Some(50.0), 0, Some(1600.0)), Some(1600));
        // Ignora valores inválidos/zerados quando não há fallback válido
        assert_eq!(compute_cpu_current_mhz(Some(0.0), 3600, None), None);
        assert_eq!(compute_cpu_current_mhz(Some(f64::NAN), 3600, None), None);
        assert_eq!(compute_cpu_current_mhz(None, 3600, None), None);
    }

    #[test]
    fn engine_key_strips_pid() {
        let k = engine_group_key("pid_4212_luid_0x00000000_0x0000e2a1_phys_0_eng_0_engtype_3d");
        assert_eq!(k, "luid_0x00000000_0x0000e2a1_phys_0_eng_0_engtype_3d");
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn system_process_info_layout_matches_windows_x64() {
        assert_eq!(std::mem::size_of::<SystemProcessInfo>(), 256);
        assert_eq!(std::mem::offset_of!(SystemProcessInfo, working_set_private_size), 0x08);
        assert_eq!(std::mem::offset_of!(SystemProcessInfo, create_time), 0x20);
        assert_eq!(std::mem::offset_of!(SystemProcessInfo, user_time), 0x28);
        assert_eq!(std::mem::offset_of!(SystemProcessInfo, kernel_time), 0x30);
        assert_eq!(std::mem::offset_of!(SystemProcessInfo, image_name), 0x38);
        assert_eq!(std::mem::offset_of!(SystemProcessInfo, unique_process_id), 0x50);
        assert_eq!(std::mem::offset_of!(SystemProcessInfo, inherited_from_pid), 0x58);
        assert_eq!(std::mem::offset_of!(SystemProcessInfo, handle_count), 0x60);
        assert_eq!(std::mem::offset_of!(SystemProcessInfo, working_set_size), 0x90);
        assert_eq!(std::mem::offset_of!(SystemProcessInfo, read_transfer_count), 0xE8);
        assert_eq!(std::mem::offset_of!(SystemProcessInfo, write_transfer_count), 0xF0);
    }

    #[test]
    fn nt_process_enumeration_reads_self() {
        let entries = snapshot_process_tree_entries();
        // SAFETY: GetCurrentProcessId não possui pré-condições.
        let my_pid = unsafe { GetCurrentProcessId() };
        assert!(
            entries.iter().any(|&(pid, _, ct)| pid == my_pid && ct > 0),
            "processo atual deve aparecer com creation_time válido"
        );
    }

    #[test]
    fn disk_active_from_idle_items_uses_max_and_ignores_total() {
        let items = vec![
            ("_Total".to_string(), 66.7),
            ("0 C:".to_string(), 0.0),
            ("1 D:".to_string(), 100.0),
            ("2 E:".to_string(), 100.0),
        ];
        assert_eq!(compute_disk_active_from_idle_items(&items), Some(100.0));

        let partial = vec![
            ("_TOTAL".to_string(), 80.0),
            ("0 C:".to_string(), 102.5),
            ("1 D:".to_string(), 35.0),
            ("2 E:".to_string(), f64::NAN),
        ];
        assert_eq!(compute_disk_active_from_idle_items(&partial), Some(65.0));

        let only_total = vec![("_Total".to_string(), 50.0)];
        assert_eq!(compute_disk_active_from_idle_items(&only_total), None);
        assert_eq!(compute_disk_active_from_idle_items(&[]), None);
    }

    #[test]
    fn excluded_adapter_desc_filters_virtual_and_vpn_adapters() {
        for rejected in [
            "WAN Miniport (IP)",
            "WAN Miniport (IPv6)",
            "WAN Miniport (Network Monitor)",
            "WireGuard Tunnel",
            "Wintun Userspace Tunnel",
            "TAP-Windows Adapter V9",
            "Hyper-V Virtual Ethernet Adapter",
            "vEthernet (WSL)",
            "VMware Virtual Ethernet Adapter for VMnet8",
            "VirtualBox Host-Only Ethernet Adapter",
            "Microsoft Wi-Fi Direct Virtual Adapter",
            "NordLynx Tunnel",
            "Tailscale Tunnel",
            "ZeroTier One [a1b2c3]",
            "Bluetooth Device (Personal Area Network)",
            "Teredo Tunneling Pseudo-Interface",
        ] {
            assert!(
                is_excluded_adapter_desc(rejected),
                "esperava rejeitar adaptador virtual/VPN: {rejected}"
            );
        }

        for accepted in [
            "TP-Link Wireless USB Adapter",
            "Intel(R) Ethernet Connection (7) I219-V",
            "Realtek PCIe GbE Family Controller",
            "Intel(R) Wi-Fi 6 AX200 160MHz",
        ] {
            assert!(
                !is_excluded_adapter_desc(accepted),
                "não deveria rejeitar adaptador físico real: {accepted}"
            );
        }
    }

    #[test]
    fn physical_nic_filter_rejects_wan_miniport_and_vpn_in_both_passes() {
        fn make_row(desc: &str, if_type: u32, flags: u8) -> MIB_IF_ROW2 {
            // SAFETY: MIB_IF_ROW2 é POD (struct Win32 C).
            let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
            row.OperStatus = IfOperStatusUp;
            row.Type = if_type;
            row.PhysicalAddressLength = 6;
            row.InterfaceAndOperStatusFlags._bitfield = flags;
            let wide = to_wide(desc);
            let n = wide.len().min(row.Description.len());
            row.Description[..n].copy_from_slice(&wide[..n]);
            row
        }

        // HardwareInterface (0x01) | ConnectorPresent (0x04)
        let hw_flags = 0x01 | 0x04;

        let wan_ip = make_row("WAN Miniport (IP)", 6, 0);
        let wan_ip_hw = make_row("WAN Miniport (IP)", 6, hw_flags);
        let wg_hw = make_row("WireGuard Tunnel", 6, hw_flags);
        let real_wifi = make_row("TP-Link Wireless USB Adapter", 71, hw_flags);
        let real_eth = make_row("Realtek PCIe GbE Family Controller", 6, hw_flags);

        assert!(!is_physical_active_nic(&wan_ip, false));
        assert!(!is_physical_active_nic(&wan_ip_hw, true));
        assert!(!is_physical_active_nic(&wg_hw, true));
        assert!(!is_physical_active_nic(&wg_hw, false));
        assert!(is_physical_active_nic(&real_wifi, true));
        assert!(is_physical_active_nic(&real_eth, true));
    }

    #[test]
    fn primary_nic_selection_hysteresis_and_failover() {
        let nic = |luid, name: &str, rx_total, tx_total, delta_rx, delta_tx| ActiveNicSample {
            luid,
            name: name.to_string(),
            link_speed: 1_000_000_000,
            rx_total,
            tx_total,
            delta_rx,
            delta_tx,
        };

        // Seleção inicial escolhe a NIC com maior delta (ou maior acumulado em empate)
        let initial = vec![
            nic(1, "Ethernet", 500_000, 100_000, 0, 0),
            nic(2, "Wi-Fi", 2_000_000, 500_000, 0, 0),
        ];
        assert_eq!(select_primary_nic(&initial, None), Some(1));

        // Ruído pequeno na outra NIC (< 64 KiB) NÃO troca a NIC principal travada
        let idle_chatter = vec![
            nic(1, "Ethernet", 504_000, 100_000, 4_000, 0),
            nic(2, "Wi-Fi", 2_000_000, 500_000, 0, 0),
        ];
        assert_eq!(select_primary_nic(&idle_chatter, Some(2)), Some(1));

        // Diferença moderada (< 2x) NÃO causa alternância entre NICs
        let moderate = vec![
            nic(1, "Ethernet", 650_000, 100_000, 150_000, 0),
            nic(2, "Wi-Fi", 2_100_000, 500_000, 100_000, 0),
        ];
        assert_eq!(select_primary_nic(&moderate, Some(2)), Some(1));

        // Tráfego significativamente maior (>= 2x e >= 64 KiB acima) troca para a NIC ativa
        let heavy_switch = vec![
            nic(1, "Ethernet", 900_000, 100_000, 250_000, 0),
            nic(2, "Wi-Fi", 2_101_000, 500_000, 1_000, 0),
        ];
        assert_eq!(select_primary_nic(&heavy_switch, Some(2)), Some(0));

        // Se a NIC primária cair/desaparecer, faz failover imediato para a remanescente
        let failover = vec![nic(1, "Ethernet", 900_000, 100_000, 0, 0)];
        assert_eq!(select_primary_nic(&failover, Some(2)), Some(0));

        // Sem NICs ativas retorna None
        assert_eq!(select_primary_nic(&[], Some(2)), None);
    }

    #[test]
    fn mem_cached_fallback_updates_continuously_when_pdh_unavailable() {
        let mem_total = 16 * 1024 * 1024 * 1024;
        let mut mem_cached = 0u64;
        let mut from_pdh = false;

        // Antes do PDH: usa SystemCache
        apply_mem_cached_fallback(&mut mem_cached, from_pdh, 1_000_000);
        assert_eq!(mem_cached, 1_000_000);

        // PDH fornece Standby + Modified: assume controle
        apply_pdh_mem_cached(
            &mut mem_cached,
            &mut from_pdh,
            Some(4_000_000),
            Some(1_100_000),
            mem_total,
        );
        assert!(from_pdh);
        assert_eq!(mem_cached, 4_000_000);

        // Enquanto PDH está ativo, fallback não sobrescreve
        apply_mem_cached_fallback(&mut mem_cached, from_pdh, 1_200_000);
        assert_eq!(mem_cached, 4_000_000);

        // Se PDH falhar (None), desativa flag e atualiza imediatamente mesmo com `mem_cached != 0`
        apply_pdh_mem_cached(
            &mut mem_cached,
            &mut from_pdh,
            None,
            Some(1_500_000),
            mem_total,
        );
        assert!(!from_pdh);
        assert_eq!(mem_cached, 1_500_000);

        // Nos ticks seguintes sem PDH, o fallback continua atualizando (não congela!)
        apply_mem_cached_fallback(&mut mem_cached, from_pdh, 2_250_000);
        assert_eq!(mem_cached, 2_250_000);

        // Se o PDH voltar, retoma Standby + Modified normalmente
        apply_pdh_mem_cached(
            &mut mem_cached,
            &mut from_pdh,
            Some(5_000_000),
            Some(2_300_000),
            mem_total,
        );
        assert!(from_pdh);
        assert_eq!(mem_cached, 5_000_000);
    }

    #[test]
    fn cpu_percent_prefers_pdh_utility_with_fallback() {
        assert_eq!(select_cpu_percent(Some(1.1), Some(2.9)), Some(1.1));
        assert_eq!(select_cpu_percent(Some(118.5), Some(80.0)), Some(100.0));
        assert_eq!(select_cpu_percent(Some(f64::NAN), Some(14.5)), Some(14.5));
        assert_eq!(select_cpu_percent(Some(-1.0), Some(14.5)), Some(14.5));
        assert_eq!(select_cpu_percent(None, Some(22.5)), Some(22.5));
        assert_eq!(select_cpu_percent(None, None), None);
    }

    #[test]
    fn per_core_performance_query_returns_all_logical_cores() {
        let logical = query_logical_cores().max(1);
        let cores = query_per_core_performance(
            load_nt_query_system_information_ex(),
            load_nt_query_system_information(),
            logical,
        )
        .expect("consulta por núcleo lógico deve ter sucesso no Windows");
        assert_eq!(cores.len(), logical as usize);
    }

    #[test]
    fn reset_rate_baselines_does_not_push_histories_and_refresh_pushes_once() {
        let mut collector = MetricsCollector::new();
        for i in 1..=HISTORY_LEN {
            let v = i as f32;
            collector.snapshot.cpu_history.push(v);
            collector.snapshot.mem_history.push(v);
            collector.snapshot.disk_active_history.push(v);
            collector.snapshot.gpu_history.push(v);
            collector.snapshot.net_rx_history.push(v);
        }
        let expected_before: Vec<f32> = (1..=HISTORY_LEN).map(|i| i as f32).collect();
        let proc_count_before = collector.snapshot.processes.len();

        collector.reset_rate_baselines();

        assert_eq!(collector.snapshot.cpu_history.as_vec(), expected_before);
        assert_eq!(collector.snapshot.mem_history.as_vec(), expected_before);
        assert_eq!(collector.snapshot.disk_active_history.as_vec(), expected_before);
        assert_eq!(collector.snapshot.gpu_history.as_vec(), expected_before);
        assert_eq!(collector.snapshot.net_rx_history.as_vec(), expected_before);
        assert_eq!(collector.snapshot.processes.len(), proc_count_before);

        std::thread::sleep(std::time::Duration::from_millis(200));
        collector.refresh();

        // Cada série deve ter avançado exatamente 1 amostra (índice 0 agora é 2.0, penúltimo é 60.0).
        let cpu = collector.snapshot.cpu_history.as_vec();
        let mem = collector.snapshot.mem_history.as_vec();
        let disk = collector.snapshot.disk_active_history.as_vec();
        let gpu = collector.snapshot.gpu_history.as_vec();
        let net = collector.snapshot.net_rx_history.as_vec();

        for (label, series) in [
            ("cpu", &cpu),
            ("mem", &mem),
            ("disk", &disk),
            ("gpu", &gpu),
            ("net", &net),
        ] {
            assert_eq!(series[0], 2.0, "{label} deveria avançar exatamente 1 slot");
            assert_eq!(
                series[HISTORY_LEN - 2],
                HISTORY_LEN as f32,
                "{label} não pode ter push duplicado no mesmo refresh()"
            );
        }
    }
}
