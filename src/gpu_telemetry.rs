//! Telemetria de GPU (clock do chip, clock da memória e temperatura) via DLLs oficiais dos drivers.
//!
//! Carregamento 100% dinâmico (`LoadLibraryW` + `GetProcAddress`), sem dependências externas nem
//! drivers de kernel adicionais:
//! - AMD: `atiadlxx.dll` (ADL2 — Overdrive5 / Overdrive6 / OverdriveN / Overdrive8 PMLog)
//! - NVIDIA: `nvml.dll` (NVML)

use std::ffi::{CStr, c_char, c_void};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::{GetProcessHeap, HEAP_ZERO_MEMORY, HeapAlloc};

use crate::format::to_wide;

const PCI_VENDOR_AMD: u32 = 0x1002;
const PCI_VENDOR_NVIDIA: u32 = 0x10DE;

/// Amostra instantânea de telemetria de hardware da GPU.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GpuTelemetrySample {
    pub core_mhz: Option<u32>,
    pub mem_mhz: Option<u32>,
    pub temp_c: Option<i32>,
}

/// Coletor de telemetria de GPU multi-fabricante com fallback silencioso.
pub struct GpuTelemetry {
    backend: Backend,
}

enum Backend {
    Amd(AmdAdlBackend),
    Nvidia(NvidiaNvmlBackend),
    None,
}

impl GpuTelemetry {
    pub fn new(vendor_id: u32, gpu_name: &str) -> Self {
        let lower = gpu_name.to_ascii_lowercase();
        let backend = if vendor_id == PCI_VENDOR_AMD
            || (vendor_id == 0 && (lower.contains("radeon") || lower.contains("amd")))
        {
            AmdAdlBackend::try_init(gpu_name)
                .map(Backend::Amd)
                .unwrap_or(Backend::None)
        } else if vendor_id == PCI_VENDOR_NVIDIA
            || (vendor_id == 0 && (lower.contains("nvidia") || lower.contains("geforce") || lower.contains("rtx") || lower.contains("gtx")))
        {
            NvidiaNvmlBackend::try_init(gpu_name)
                .map(Backend::Nvidia)
                .unwrap_or(Backend::None)
        } else {
            Backend::None
        };
        Self { backend }
    }

    pub fn sample(&self) -> GpuTelemetrySample {
        match &self.backend {
            Backend::Amd(amd) => amd.sample(),
            Backend::Nvidia(nv) => nv.sample(),
            Backend::None => GpuTelemetrySample::default(),
        }
    }
}

// ============================================================================
// AMD ADL2 (`atiadlxx.dll`)
// ============================================================================

const ADL_OK: i32 = 0;
const ADL_MAX_PATH: usize = 256;
const ADL_ODN_TEMPERATURE_EDGE: i32 = 1;
const ADL_PMLOG_MAX_SENSORS: usize = 256;
const PMLOG_CLK_GFXCLK: usize = 1;
const PMLOG_CLK_MEMCLK: usize = 2;
const PMLOG_TEMPERATURE_EDGE: usize = 8;
const PMLOG_TEMPERATURE_HOTSPOT: usize = 27;

#[repr(C)]
struct AdlAdapterInfo {
    size: i32,
    adapter_index: i32,
    udid: [c_char; ADL_MAX_PATH],
    bus_number: i32,
    device_number: i32,
    function_number: i32,
    vendor_id: i32,
    adapter_name: [c_char; ADL_MAX_PATH],
    display_name: [c_char; ADL_MAX_PATH],
    present: i32,
    exist: i32,
    driver_path: [c_char; ADL_MAX_PATH],
    driver_path_ext: [c_char; ADL_MAX_PATH],
    pnp_string: [c_char; ADL_MAX_PATH],
    os_display_index: i32,
}

#[repr(C)]
#[derive(Default)]
struct AdlOdNPerformanceStatus {
    core_clock: i32,
    memory_clock: i32,
    dcef_clock: i32,
    gfx_clock: i32,
    uvd_clock: i32,
    vce_clock: i32,
    gpu_activity_percent: i32,
    current_core_perf_level: i32,
    current_mem_perf_level: i32,
    current_dcef_perf_level: i32,
    current_gfx_perf_level: i32,
    uvd_perf_level: i32,
    vce_perf_level: i32,
    current_bus_speed: i32,
    current_bus_lanes: i32,
    max_bus_lanes: i32,
    vddc: i32,
    vddci: i32,
}

#[repr(C)]
#[derive(Default)]
struct AdlOd6CurrentStatus {
    engine_clock: i32,
    memory_clock: i32,
    activity_percent: i32,
    current_perf_level: i32,
    current_bus_speed: i32,
    current_bus_lanes: i32,
    max_bus_lanes: i32,
    reserved: i32,
}

#[repr(C)]
#[derive(Default)]
struct AdlPmActivity {
    size: i32,
    engine_clock: i32,
    memory_clock: i32,
    vddc: i32,
    activity_percent: i32,
    current_perf_level: i32,
    current_bus_speed: i32,
    current_bus_lanes: i32,
    max_bus_lanes: i32,
    reserved: i32,
}

#[repr(C)]
#[derive(Default)]
struct AdlTemperature {
    size: i32,
    temperature: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AdlSingleSensorData {
    supported: i32,
    value: i32,
}

#[repr(C)]
struct AdlPmLogDataOutput {
    size: i32,
    sensors: [AdlSingleSensorData; ADL_PMLOG_MAX_SENSORS],
}

type AdlAllocCallback = unsafe extern "C" fn(i32) -> *mut c_void;
type Adl2MainControlCreateFn =
    unsafe extern "C" fn(AdlAllocCallback, i32, *mut *mut c_void) -> i32;
type Adl2MainControlDestroyFn = unsafe extern "C" fn(*mut c_void) -> i32;
type Adl2AdapterNumberOfAdaptersGetFn = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;
type Adl2AdapterAdapterInfoGetFn =
    unsafe extern "C" fn(*mut c_void, *mut AdlAdapterInfo, i32) -> i32;
type Adl2AdapterActiveGetFn = unsafe extern "C" fn(*mut c_void, i32, *mut i32) -> i32;
type Adl2OverdriveCapsFn =
    unsafe extern "C" fn(*mut c_void, i32, *mut i32, *mut i32, *mut i32) -> i32;
type Adl2OdNPerfStatusGetFn =
    unsafe extern "C" fn(*mut c_void, i32, *mut AdlOdNPerformanceStatus) -> i32;
type Adl2OdNTempGetFn = unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32) -> i32;
type Adl2Od6CurrentStatusGetFn =
    unsafe extern "C" fn(*mut c_void, i32, *mut AdlOd6CurrentStatus) -> i32;
type Adl2Od6TempGetFn = unsafe extern "C" fn(*mut c_void, i32, *mut i32) -> i32;
type Adl2Od5CurrentActivityGetFn =
    unsafe extern "C" fn(*mut c_void, i32, *mut AdlPmActivity) -> i32;
type Adl2Od5TempGetFn = unsafe extern "C" fn(*mut c_void, i32, i32, *mut AdlTemperature) -> i32;
type Adl2NewQueryPmLogDataGetFn =
    unsafe extern "C" fn(*mut c_void, i32, *mut AdlPmLogDataOutput) -> i32;

unsafe extern "C" fn adl_main_memory_alloc(size: i32) -> *mut c_void {
    if size <= 0 {
        return null_mut();
    }
    // SAFETY: GetProcessHeap retorna o heap padrão válido do processo; HeapAlloc aloca `size` bytes zerados.
    unsafe {
        let heap = GetProcessHeap();
        if heap.is_null() {
            null_mut()
        } else {
            HeapAlloc(heap, HEAP_ZERO_MEMORY, size as usize)
        }
    }
}

struct DllModule(*mut c_void);

impl DllModule {
    fn load(name: &str) -> Option<Self> {
        let wide = to_wide(name);
        // SAFETY: `wide` é UTF-16 terminado em NUL; o handle retornado será liberado em `Drop`.
        let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
        (!handle.is_null()).then_some(Self(handle))
    }

    fn proc<T>(&self, name: &CStr) -> Option<T> {
        load_proc(self.0, name)
    }
}

impl Drop for DllModule {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` foi obtido por `LoadLibraryW` e nunca foi liberado.
            unsafe {
                FreeLibrary(self.0);
            }
            self.0 = null_mut();
        }
    }
}

struct AmdAdlBackend {
    _module: DllModule,
    ctx: *mut c_void,
    adapter_index: i32,
    od_version: i32,
    destroy_fn: Adl2MainControlDestroyFn,
    odn_perf: Option<Adl2OdNPerfStatusGetFn>,
    odn_temp: Option<Adl2OdNTempGetFn>,
    od6_status: Option<Adl2Od6CurrentStatusGetFn>,
    od6_temp: Option<Adl2Od6TempGetFn>,
    od5_activity: Option<Adl2Od5CurrentActivityGetFn>,
    od5_temp: Option<Adl2Od5TempGetFn>,
    pmlog_query: Option<Adl2NewQueryPmLogDataGetFn>,
}

impl AmdAdlBackend {
    fn try_init(primary_gpu_name: &str) -> Option<Self> {
        let module = DllModule::load("atiadlxx.dll")?;

        let create_fn: Adl2MainControlCreateFn = module.proc(c"ADL2_Main_Control_Create")?;
        let destroy_fn: Adl2MainControlDestroyFn = module.proc(c"ADL2_Main_Control_Destroy")?;
        let num_adapters_fn: Adl2AdapterNumberOfAdaptersGetFn =
            module.proc(c"ADL2_Adapter_NumberOfAdapters_Get")?;
        let adapter_info_fn: Adl2AdapterAdapterInfoGetFn =
            module.proc(c"ADL2_Adapter_AdapterInfo_Get")?;
        let active_get_fn: Adl2AdapterActiveGetFn = module.proc(c"ADL2_Adapter_Active_Get")?;
        let od_caps_fn: Option<Adl2OverdriveCapsFn> = module.proc(c"ADL2_Overdrive_Caps");

        let mut ctx: *mut c_void = null_mut();
        // SAFETY: inicializa contexto ADL2 com `enumConnectedAdapters = 1`.
        let status = unsafe { create_fn(adl_main_memory_alloc, 1, &raw mut ctx) };
        if status != ADL_OK || ctx.is_null() {
            return None;
        }

        let mut num_adapters = 0i32;
        // SAFETY: `ctx` válido.
        let st_num = unsafe { num_adapters_fn(ctx, &raw mut num_adapters) };
        if st_num != ADL_OK || num_adapters <= 0 || num_adapters > 128 {
            // SAFETY: destrói contexto ADL2 aberto acima antes de liberar a DLL via `Drop`.
            unsafe {
                let _ = destroy_fn(ctx);
            }
            return None;
        }

        let count = num_adapters as usize;
        // SAFETY: `AdlAdapterInfo` é struct POD (`#[repr(C)]` apenas inteiros e arrays de `c_char`).
        let mut infos: Vec<AdlAdapterInfo> = (0..count)
            .map(|_| unsafe { std::mem::zeroed() })
            .collect();
        let buf_bytes = (count * std::mem::size_of::<AdlAdapterInfo>()) as i32;
        // SAFETY: `infos` tem exatamente `buf_bytes` bytes.
        let st_info = unsafe { adapter_info_fn(ctx, infos.as_mut_ptr(), buf_bytes) };
        if st_info != ADL_OK {
            // SAFETY: destrói contexto ADL2 aberto acima.
            unsafe {
                let _ = destroy_fn(ctx);
            }
            return None;
        }

        let mut best: Option<(i32, i32, i32)> = None; // (score, adapter_index, od_version)

        for info in &infos {
            // No ADL o VendorID da AMD vem em decimal `1002` (0x3ea), mas aceitamos também `0x1002`.
            let is_amd = info.vendor_id == 1002 || info.vendor_id == PCI_VENDOR_AMD as i32;
            if !is_amd {
                continue;
            }
            let mut active = 0i32;
            // SAFETY: `ctx` e `adapter_index` válidos.
            let _ = unsafe { active_get_fn(ctx, info.adapter_index, &raw mut active) };

            let mut od_supported = 0i32;
            let mut od_enabled = 0i32;
            let mut od_version = 0i32;
            if let Some(caps) = od_caps_fn {
                // SAFETY: ponteiros válidos na stack.
                let _ = unsafe {
                    caps(
                        ctx,
                        info.adapter_index,
                        &raw mut od_supported,
                        &raw mut od_enabled,
                        &raw mut od_version,
                    )
                };
            }

            let adapter_name = c_char_buf_to_string(&info.adapter_name);
            let score = score_amd_adapter(
                &adapter_name,
                primary_gpu_name,
                active != 0,
                od_supported != 0,
                od_version,
            );

            if best.is_none_or(|(best_score, _, _)| score > best_score) {
                best = Some((score, info.adapter_index, od_version));
            }
        }

        let Some((_, adapter_index, od_version)) = best else {
            // SAFETY: destrói contexto ADL2 aberto acima.
            unsafe {
                let _ = destroy_fn(ctx);
            }
            return None;
        };

        let odn_perf = module.proc(c"ADL2_OverdriveN_PerformanceStatus_Get");
        let odn_temp = module.proc(c"ADL2_OverdriveN_Temperature_Get");
        let od6_status = module.proc(c"ADL2_Overdrive6_CurrentStatus_Get");
        let od6_temp = module.proc(c"ADL2_Overdrive6_Temperature_Get");
        let od5_activity = module.proc(c"ADL2_Overdrive5_CurrentActivity_Get");
        let od5_temp = module.proc(c"ADL2_Overdrive5_Temperature_Get");
        let pmlog_query = module.proc(c"ADL2_New_QueryPMLogData_Get");

        Some(Self {
            _module: module,
            ctx,
            adapter_index,
            od_version,
            destroy_fn,
            odn_perf,
            odn_temp,
            od6_status,
            od6_temp,
            od5_activity,
            od5_temp,
            pmlog_query,
        })
    }

    fn sample(&self) -> GpuTelemetrySample {
        // RDNA 1/2/3/4 (Overdrive 8+) usa PMLog com valores diretamente em MHz e °C.
        if self.od_version >= 8
            && let Some(sample) = self.sample_pmlog()
            && (sample.core_mhz.is_some() || sample.mem_mhz.is_some())
        {
            return sample;
        }

        // Polaris / Vega (OverdriveN = 7) — também serve como fallback de OD8.
        if (self.od_version >= 7 || self.od_version == 0)
            && let Some(sample) = self.sample_odn()
            && (sample.core_mhz.is_some() || sample.mem_mhz.is_some())
        {
            return sample;
        }

        // GCN 2/3 (Overdrive 6)
        if self.od_version == 6
            && let Some(sample) = self.sample_od6()
            && (sample.core_mhz.is_some() || sample.mem_mhz.is_some())
        {
            return sample;
        }

        // Clássicas (Overdrive 5) ou último fallback
        self.sample_od5()
            .or_else(|| self.sample_pmlog())
            .unwrap_or_default()
    }

    fn sample_pmlog(&self) -> Option<GpuTelemetrySample> {
        let query = self.pmlog_query?;
        let mut out = AdlPmLogDataOutput {
            size: std::mem::size_of::<AdlPmLogDataOutput>() as i32,
            sensors: [AdlSingleSensorData::default(); ADL_PMLOG_MAX_SENSORS],
        };
        // SAFETY: `out.size` preenchido corretamente e `ctx` válido.
        let status = unsafe { query(self.ctx, self.adapter_index, &raw mut out) };
        if status != ADL_OK {
            return None;
        }

        let core = sensor_u32(&out.sensors, PMLOG_CLK_GFXCLK);
        let mem = sensor_u32(&out.sensors, PMLOG_CLK_MEMCLK);
        let temp = sensor_temp_c(&out.sensors, PMLOG_TEMPERATURE_EDGE)
            .or_else(|| sensor_temp_c(&out.sensors, PMLOG_TEMPERATURE_HOTSPOT));

        Some(GpuTelemetrySample {
            core_mhz: core,
            mem_mhz: mem,
            temp_c: temp,
        })
    }

    fn sample_odn(&self) -> Option<GpuTelemetrySample> {
        let perf_fn = self.odn_perf?;
        let mut st = AdlOdNPerformanceStatus::default();
        // SAFETY: `ctx` válido e `st` inicializado.
        let ok = unsafe { perf_fn(self.ctx, self.adapter_index, &raw mut st) };
        if ok != ADL_OK {
            return None;
        }

        let core_mhz = odn_core_clock_mhz(&st);
        let mem_mhz = adl_10khz_to_mhz(st.memory_clock);
        let temp_c = self.odn_temp.and_then(|temp_fn| {
            let mut milli_c = 0i32;
            // SAFETY: `ctx` válido.
            let r = unsafe {
                temp_fn(
                    self.ctx,
                    self.adapter_index,
                    ADL_ODN_TEMPERATURE_EDGE,
                    &raw mut milli_c,
                )
            };
            (r == ADL_OK).then(|| millideg_to_c(milli_c)).flatten()
        });

        Some(GpuTelemetrySample {
            core_mhz,
            mem_mhz,
            temp_c,
        })
    }

    fn sample_od6(&self) -> Option<GpuTelemetrySample> {
        let status_fn = self.od6_status?;
        let mut st = AdlOd6CurrentStatus::default();
        // SAFETY: `ctx` válido.
        let ok = unsafe { status_fn(self.ctx, self.adapter_index, &raw mut st) };
        if ok != ADL_OK {
            return None;
        }

        let temp_c = self.od6_temp.and_then(|temp_fn| {
            let mut milli_c = 0i32;
            // SAFETY: `ctx` válido.
            let r = unsafe { temp_fn(self.ctx, self.adapter_index, &raw mut milli_c) };
            (r == ADL_OK).then(|| millideg_to_c(milli_c)).flatten()
        });

        Some(GpuTelemetrySample {
            core_mhz: adl_10khz_to_mhz(st.engine_clock),
            mem_mhz: adl_10khz_to_mhz(st.memory_clock),
            temp_c,
        })
    }

    fn sample_od5(&self) -> Option<GpuTelemetrySample> {
        let act_fn = self.od5_activity?;
        let mut act = AdlPmActivity {
            size: std::mem::size_of::<AdlPmActivity>() as i32,
            ..Default::default()
        };
        // SAFETY: `act.size` preenchido corretamente.
        let ok = unsafe { act_fn(self.ctx, self.adapter_index, &raw mut act) };
        if ok != ADL_OK {
            return None;
        }

        let temp_c = self.od5_temp.and_then(|temp_fn| {
            let mut t = AdlTemperature {
                size: std::mem::size_of::<AdlTemperature>() as i32,
                temperature: 0,
            };
            // SAFETY: `t.size` preenchido corretamente.
            let r = unsafe { temp_fn(self.ctx, self.adapter_index, 0, &raw mut t) };
            (r == ADL_OK).then(|| millideg_to_c(t.temperature)).flatten()
        });

        Some(GpuTelemetrySample {
            core_mhz: adl_10khz_to_mhz(act.engine_clock),
            mem_mhz: adl_10khz_to_mhz(act.memory_clock),
            temp_c,
        })
    }
}

impl Drop for AmdAdlBackend {
    fn drop(&mut self) {
        // SAFETY: destrói contexto ADL2 criado em `try_init` antes de `_module` chamar `FreeLibrary`.
        unsafe {
            if !self.ctx.is_null() {
                let _ = (self.destroy_fn)(self.ctx);
                self.ctx = null_mut();
            }
        }
    }
}

// ============================================================================
// NVIDIA NVML (`nvml.dll`)
// ============================================================================

const NVML_SUCCESS: i32 = 0;
const NVML_CLOCK_GRAPHICS: u32 = 0;
const NVML_CLOCK_MEM: u32 = 2;
const NVML_TEMPERATURE_GPU: u32 = 0;

type NvmlInitFn = unsafe extern "C" fn() -> i32;
type NvmlShutdownFn = unsafe extern "C" fn() -> i32;
type NvmlDeviceGetCountFn = unsafe extern "C" fn(*mut u32) -> i32;
type NvmlDeviceGetHandleByIndexFn = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type NvmlDeviceGetNameFn = unsafe extern "C" fn(*mut c_void, *mut c_char, u32) -> i32;
type NvmlDeviceGetClockInfoFn = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type NvmlDeviceGetTemperatureFn = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;

struct NvidiaNvmlBackend {
    _module: DllModule,
    device: *mut c_void,
    shutdown_fn: NvmlShutdownFn,
    get_clock_fn: NvmlDeviceGetClockInfoFn,
    get_temp_fn: Option<NvmlDeviceGetTemperatureFn>,
}

impl NvidiaNvmlBackend {
    fn try_init(primary_gpu_name: &str) -> Option<Self> {
        let module = load_nvml_dll()?;

        let init_fn: NvmlInitFn = module
            .proc(c"nvmlInit_v2")
            .or_else(|| module.proc(c"nvmlInit"))?;
        let shutdown_fn: NvmlShutdownFn = module.proc(c"nvmlShutdown")?;
        let get_count_fn: NvmlDeviceGetCountFn = module
            .proc(c"nvmlDeviceGetCount_v2")
            .or_else(|| module.proc(c"nvmlDeviceGetCount"))?;
        let get_handle_fn: NvmlDeviceGetHandleByIndexFn = module
            .proc(c"nvmlDeviceGetHandleByIndex_v2")
            .or_else(|| module.proc(c"nvmlDeviceGetHandleByIndex"))?;
        let get_clock_fn: NvmlDeviceGetClockInfoFn = module.proc(c"nvmlDeviceGetClockInfo")?;
        let get_name_fn: Option<NvmlDeviceGetNameFn> = module.proc(c"nvmlDeviceGetName");
        let get_temp_fn: Option<NvmlDeviceGetTemperatureFn> =
            module.proc(c"nvmlDeviceGetTemperature");

        // SAFETY: inicializa biblioteca NVML.
        if unsafe { init_fn() } != NVML_SUCCESS {
            return None;
        }

        let mut count = 0u32;
        // SAFETY: NVML inicializado.
        if unsafe { get_count_fn(&raw mut count) } != NVML_SUCCESS || count == 0 {
            // SAFETY: encerra NVML aberto acima antes de liberar a DLL via `Drop`.
            unsafe {
                let _ = shutdown_fn();
            }
            return None;
        }

        let target_lower = primary_gpu_name.trim().to_ascii_lowercase();
        let mut chosen: *mut c_void = null_mut();
        for idx in 0..count.min(16) {
            let mut dev: *mut c_void = null_mut();
            // SAFETY: `idx < count`.
            if unsafe { get_handle_fn(idx, &raw mut dev) } != NVML_SUCCESS || dev.is_null() {
                continue;
            }
            if chosen.is_null() {
                chosen = dev;
            }
            if !target_lower.is_empty()
                && let Some(name_fn) = get_name_fn
            {
                let mut buf = [0 as c_char; 128];
                // SAFETY: `buf` tem 128 bytes.
                if unsafe { name_fn(dev, buf.as_mut_ptr(), buf.len() as u32) } == NVML_SUCCESS {
                    let dev_name = c_char_buf_to_string(&buf).to_ascii_lowercase();
                    if !dev_name.is_empty()
                        && (dev_name.contains(&target_lower) || target_lower.contains(&dev_name))
                    {
                        chosen = dev;
                        break;
                    }
                }
            }
        }

        if chosen.is_null() {
            // SAFETY: encerra NVML aberto acima.
            unsafe {
                let _ = shutdown_fn();
            }
            return None;
        }

        Some(Self {
            _module: module,
            device: chosen,
            shutdown_fn,
            get_clock_fn,
            get_temp_fn,
        })
    }

    fn sample(&self) -> GpuTelemetrySample {
        let mut core_mhz = 0u32;
        // SAFETY: `self.device` é handle NVML válido enquanto NVML estiver ativo.
        let core_ok =
            unsafe { (self.get_clock_fn)(self.device, NVML_CLOCK_GRAPHICS, &raw mut core_mhz) }
                == NVML_SUCCESS
                && core_mhz > 0;

        let mut mem_mhz = 0u32;
        // SAFETY: `self.device` válido.
        let mem_ok =
            unsafe { (self.get_clock_fn)(self.device, NVML_CLOCK_MEM, &raw mut mem_mhz) }
                == NVML_SUCCESS
                && mem_mhz > 0;

        let temp_c = self.get_temp_fn.and_then(|temp_fn| {
            let mut t = 0u32;
            // SAFETY: `self.device` válido.
            let ok = unsafe { temp_fn(self.device, NVML_TEMPERATURE_GPU, &raw mut t) }
                == NVML_SUCCESS;
            (ok && t > 0 && t < 150).then_some(t as i32)
        });

        GpuTelemetrySample {
            core_mhz: core_ok.then_some(core_mhz),
            mem_mhz: mem_ok.then_some(mem_mhz),
            temp_c,
        }
    }
}

impl Drop for NvidiaNvmlBackend {
    fn drop(&mut self) {
        // SAFETY: encerra NVML inicializado em `try_init` antes de `_module` chamar `FreeLibrary`.
        unsafe {
            let _ = (self.shutdown_fn)();
        }
    }
}

fn load_nvml_dll() -> Option<DllModule> {
    if let Some(m) = DllModule::load("nvml.dll") {
        return Some(m);
    }
    if let Ok(pf) = std::env::var("ProgramFiles") {
        return DllModule::load(&format!(r"{pf}\NVIDIA Corporation\NVSMI\nvml.dll"));
    }
    None
}

// ============================================================================
// Utilitários internos
// ============================================================================

fn load_proc<T>(module: *mut c_void, name: &CStr) -> Option<T> {
    // SAFETY: `module` é um HMODULE válido e `name` é string C terminada em NUL.
    let proc = unsafe { GetProcAddress(module, name.as_ptr().cast::<u8>()) }?;
    // SAFETY: chamador garante que `T` corresponde à assinatura C exportada por `name`.
    Some(unsafe { std::mem::transmute_copy(&proc) })
}

fn c_char_buf_to_string(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

fn score_amd_adapter(
    adapter_name: &str,
    primary_gpu_name: &str,
    active: bool,
    od_supported: bool,
    od_version: i32,
) -> i32 {
    let name = adapter_name.trim().to_ascii_lowercase();
    let target = primary_gpu_name.trim().to_ascii_lowercase();
    let mut score = 0i32;
    if active {
        score += 60;
    }
    if od_supported {
        score += 40;
    }
    if od_version > 0 {
        score += 20;
    }
    if !target.is_empty() && !name.is_empty() && (name.contains(&target) || target.contains(&name)) {
        score += 200;
    }
    score
}

fn odn_core_clock_mhz(st: &AdlOdNPerformanceStatus) -> Option<u32> {
    adl_10khz_to_mhz(st.core_clock).or_else(|| adl_10khz_to_mhz(st.gfx_clock))
}

fn adl_10khz_to_mhz(val_10khz: i32) -> Option<u32> {
    if val_10khz <= 0 {
        return None;
    }
    let mhz = (val_10khz as u64 + 50) / 100;
    (mhz > 0 && mhz <= 20_000).then_some(mhz as u32)
}

fn millideg_to_c(milli_c: i32) -> Option<i32> {
    let c = (milli_c + 500) / 1000;
    (c > 0 && c < 150).then_some(c)
}

fn sensor_u32(sensors: &[AdlSingleSensorData; ADL_PMLOG_MAX_SENSORS], idx: usize) -> Option<u32> {
    let s = sensors.get(idx)?;
    (s.supported != 0 && s.value > 0 && s.value <= 20_000).then_some(s.value as u32)
}

fn sensor_temp_c(sensors: &[AdlSingleSensorData; ADL_PMLOG_MAX_SENSORS], idx: usize) -> Option<i32> {
    let s = sensors.get(idx)?;
    (s.supported != 0 && s.value > 0 && s.value < 150).then_some(s.value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adl_unit_conversions() {
        assert_eq!(adl_10khz_to_mhz(21400), Some(214));
        assert_eq!(adl_10khz_to_mhz(118350), Some(1184));
        assert_eq!(adl_10khz_to_mhz(175000), Some(1750));
        assert_eq!(adl_10khz_to_mhz(0), None);
        assert_eq!(adl_10khz_to_mhz(-100), None);

        assert_eq!(millideg_to_c(38000), Some(38));
        assert_eq!(millideg_to_c(64600), Some(65));
        assert_eq!(millideg_to_c(0), None);
        assert_eq!(millideg_to_c(200_000), None);
    }

    #[test]
    fn adl_struct_sizes_match_sdk() {
        // AdapterInfo: 9 * i32 (36) + 6 * 256 (1536) = 1572 bytes
        assert_eq!(std::mem::size_of::<AdlAdapterInfo>(), 1572);
        assert_eq!(std::mem::size_of::<AdlOdNPerformanceStatus>(), 18 * 4);
        assert_eq!(std::mem::size_of::<AdlOd6CurrentStatus>(), 8 * 4);
        assert_eq!(std::mem::size_of::<AdlPmActivity>(), 10 * 4);
        assert_eq!(std::mem::size_of::<AdlTemperature>(), 8);
    }

    #[test]
    fn pmlog_temperature_indices_match_amd_adl_sdk() {
        assert_eq!(PMLOG_TEMPERATURE_EDGE, 8);
        assert_eq!(PMLOG_TEMPERATURE_HOTSPOT, 27);
    }

    #[test]
    fn amd_adapter_scoring_prefers_dxgi_primary_over_active_igpu() {
        let target = "AMD Radeon RX 7700S";
        let igpu_score = score_amd_adapter("AMD Radeon(TM) 780M Graphics", target, true, true, 8);
        let dgpu_inactive_score = score_amd_adapter("AMD Radeon RX 7700S", target, false, true, 8);
        let dgpu_active_score = score_amd_adapter("AMD Radeon RX 7700S", target, true, true, 8);

        assert!(
            dgpu_inactive_score > igpu_score,
            "dGPU correspondente ao DXGI ({dgpu_inactive_score}) deve vencer iGPU ativa ({igpu_score})"
        );
        assert!(
            dgpu_active_score > dgpu_inactive_score,
            "entre duas saídas da mesma dGPU, a ativa ({dgpu_active_score}) deve vencer ({dgpu_inactive_score})"
        );
    }

    #[test]
    fn odn_core_clock_falls_back_to_gfx_clock() {
        let mut st = AdlOdNPerformanceStatus {
            core_clock: 118_300,
            gfx_clock: 90_000,
            ..Default::default()
        };
        assert_eq!(odn_core_clock_mhz(&st), Some(1183));

        st.core_clock = 0;
        st.gfx_clock = 107_100;
        assert_eq!(odn_core_clock_mhz(&st), Some(1071));

        st.core_clock = -1;
        st.gfx_clock = 0;
        assert_eq!(odn_core_clock_mhz(&st), None);
    }
}
