//! Interface Win32 nativa 100% dark com double buffering, tabela virtualizada e gráficos suaves.

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DC_BRUSH, DC_PEN, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DeleteDC,
    DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW, GetStockObject, GetTextMetricsW,
    HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, IntersectClipRect, InvalidateRect, LineTo,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MoveToEx, PAINTSTRUCT, RestoreDC,
    RoundRect, SRCCOPY, SaveDC, SelectObject, SetBkColor, SetBkMode, SetDCBrushColor,
    SetDCPenColor, SetTextColor, TEXTMETRICW, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
    TrackMouseEvent, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F5, VK_HOME, VK_MENU,
    VK_NEXT, VK_PRIOR, VK_RETURN, VK_SHIFT, VK_SPACE, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS, ES_AUTOHSCROLL, FindWindowW, GWLP_USERDATA,
    GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, HICON, HTCLIENT, IDC_ARROW, IDC_HAND, IDC_IBEAM, IDYES,
    IMAGE_ICON, IsIconic, KillTimer, LR_DEFAULTCOLOR, LR_SHARED, LoadCursorW, LoadImageW,
    MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MINMAXINFO, MSG, MessageBoxW, MoveWindow,
    PostMessageW, PostQuitMessage, RegisterClassExW, SM_CXICON, SM_CXSCREEN, SM_CXSMICON,
    SM_CYICON, SM_CYSCREEN, SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL,
    SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, SetCursor, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, WA_INACTIVE,
    WM_ACTIVATE, WM_CANCELMODE, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CREATE,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCLBUTTONDOWN, WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR,
    WM_SETFONT, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
};

use crate::actions::{
    ElevationResult, PriorityLevel, copy_text_to_clipboard, is_elevated, is_realtime_priority,
    open_file_location, relaunch_as_admin, set_process_priority, terminate_process,
    terminate_process_tree,
};
use crate::format::{
    fmt_bytes, fmt_bytes_per_sec, fmt_count, fmt_disk_scale, fmt_gpu_clock, fmt_link_speed,
    fmt_mem_proc, fmt_mhz, fmt_net_bps, fmt_net_scale, fmt_percent, fmt_percent_int, fmt_temp_c,
    fmt_uptime, to_wide,
};
use crate::graph::{Canvas32, GraphOptions, GraphSeries};
use crate::metrics::{MetricsCollector, ProcessInfo, SystemSnapshot};
use crate::theme::{
    ThemeResources, blend_color, colors, enable_dark_control_theme, enable_dark_titlebar, s,
};

const TIMER_REFRESH_ID: usize = 1;
const REFRESH_INTERVAL_MS: u32 = 1000;
const IDC_SEARCH_EDIT: isize = 1001;
const EM_SETSEL: u32 = 0x00B1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const MIN_WIN_W: i32 = 760;
const MIN_WIN_H: i32 = 520;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Processes,
    Performance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PerfMetric {
    #[default]
    Cpu,
    Memory,
    Disk,
    Gpu,
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SortColumn {
    #[default]
    Name,
    Pid,
    Cpu,
    Memory,
    Disk,
    Threads,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContextAction {
    EndTask,
    EndTree,
    OpenLocation,
    CopyPath,
    CopyPid,
    SetPriority(PriorityLevel),
}

struct ContextMenuItem {
    label: String,
    shortcut: &'static str,
    action: Option<ContextAction>,
    danger: bool,
    checked: bool,
    enabled: bool,
}

struct ContextMenuState {
    pid: u32,
    creation_time: u64,
    name: String,
    path: String,
    rect: RECT,
    item_h: i32,
    sep_h: i32,
    pad_v: i32,
    items: Vec<ContextMenuItem>,
    hover_idx: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusTone {
    Normal,
    Success,
    Error,
}

struct StatusMessage {
    text: String,
    tone: StatusTone,
    expires_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum HoverTarget {
    #[default]
    None,
    TabPerformance,
    TabProcesses,
    BadgeCpu,
    BadgeRam,
    BadgeGpu,
    BtnPause,
    BtnAdmin,
    SearchBox,
    BtnClearSearch,
    BtnOpenLoc,
    BtnEndTask,
    HeaderCol(usize),
    TableRow(usize),
    ScrollThumb,
    PerfCard(usize),
    ContextItem(usize),
}

/// Operações Win32 síncronas/modais executadas FORA do empréstimo do `RefCell<AppState>`
/// para garantir ausência absoluta de aliasing/reentrância em `wnd_proc`.
enum UiOp {
    SetFocus(HWND),
    ShowEdit {
        hwnd: HWND,
        show: bool,
    },
    MoveEdit {
        hwnd: HWND,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    },
    ClearEditText(HWND),
    FocusAndSelectEdit(HWND),
    SelectAllEdit(HWND),
    ReleaseCapture,
    RelaunchAdmin(HWND),
    OpenLocation {
        hwnd: HWND,
        name: String,
        path: String,
    },
    ConfirmAndEndTree {
        hwnd: HWND,
        pid: u32,
        creation_time: u64,
        name: String,
    },
}

/// Áreas interativas calculadas no layout e reutilizadas no render/hit-testing.
#[derive(Default)]
struct HitAreas {
    tab_processes: RECT,
    tab_performance: RECT,
    badge_cpu: RECT,
    badge_ram: RECT,
    badge_gpu: RECT,
    btn_pause: RECT,
    btn_admin: RECT,

    // Processos
    search_box: RECT,
    btn_clear_search: RECT,
    btn_open_loc: RECT,
    btn_end_task: RECT,
    header_cols: [(SortColumn, RECT); 6],
    table_body: RECT,
    scroll_track: RECT,
    scroll_thumb: RECT,

    // Desempenho
    perf_cards: [(PerfMetric, RECT); 5],
}

impl HitAreas {
    fn new() -> Self {
        Self {
            header_cols: [
                (SortColumn::Name, zero_rect()),
                (SortColumn::Pid, zero_rect()),
                (SortColumn::Cpu, zero_rect()),
                (SortColumn::Memory, zero_rect()),
                (SortColumn::Disk, zero_rect()),
                (SortColumn::Threads, zero_rect()),
            ],
            perf_cards: [
                (PerfMetric::Cpu, zero_rect()),
                (PerfMetric::Memory, zero_rect()),
                (PerfMetric::Disk, zero_rect()),
                (PerfMetric::Gpu, zero_rect()),
                (PerfMetric::Network, zero_rect()),
            ],
            ..Self::default()
        }
    }
}

struct BackBuffer {
    dc: HDC,
    bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    width: i32,
    height: i32,
}

impl BackBuffer {
    fn new() -> Self {
        Self {
            dc: null_mut(),
            bmp: null_mut(),
            old_bmp: null_mut(),
            width: 0,
            height: 0,
        }
    }

    fn ensure(&mut self, ref_dc: HDC, width: i32, height: i32) -> Option<HDC> {
        let w = width.max(1);
        let h = height.max(1);
        if !self.dc.is_null() && !self.bmp.is_null() && self.width == w && self.height == h {
            return Some(self.dc);
        }
        self.destroy();
        // SAFETY: cria MemDC e bitmap compatíveis com `ref_dc`, salvando `old_bmp` para restauração.
        unsafe {
            let dc = CreateCompatibleDC(ref_dc);
            if dc.is_null() {
                return None;
            }
            let bmp = CreateCompatibleBitmap(ref_dc, w, h);
            if bmp.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp);
            self.dc = dc;
            self.bmp = bmp;
            self.old_bmp = old;
            self.width = w;
            self.height = h;
            Some(dc)
        }
    }

    fn destroy(&mut self) {
        // SAFETY: restaura o bitmap padrão no DC antes de deletar `bmp` e `dc`.
        unsafe {
            if !self.dc.is_null() {
                if !self.old_bmp.is_null() {
                    SelectObject(self.dc, self.old_bmp);
                    self.old_bmp = null_mut();
                }
                if !self.bmp.is_null() {
                    DeleteObject(self.bmp);
                    self.bmp = null_mut();
                }
                DeleteDC(self.dc);
                self.dc = null_mut();
            } else if !self.bmp.is_null() {
                DeleteObject(self.bmp);
                self.bmp = null_mut();
            }
        }
        self.width = 0;
        self.height = 0;
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        self.destroy();
    }
}

struct AppState {
    hwnd: HWND,
    search_hwnd: HWND,
    dpi: u32,
    theme: ThemeResources,
    backbuffer: BackBuffer,
    collector: MetricsCollector,
    elevated: bool,

    active_tab: Tab,
    active_perf: PerfMetric,
    paused: bool,

    search_text: String,
    sort_col: SortColumn,
    sort_desc: bool,
    filtered_indices: Vec<usize>,
    selected_pid: Option<u32>,
    selected_creation_time: Option<u64>,
    scroll_offset: usize,

    mouse_pos: POINT,
    tracking_mouse_leave: bool,
    hover_target: HoverTarget,
    dragging_scroll: bool,
    drag_scroll_offset_y: i32,

    context_menu: Option<ContextMenuState>,
    status_msg: Option<StatusMessage>,
    hit: HitAreas,
    pending_ops: Vec<UiOp>,
}

impl AppState {
    fn new(hwnd: HWND, dpi: u32) -> Self {
        let mut state = Self {
            hwnd,
            search_hwnd: null_mut(),
            dpi,
            theme: ThemeResources::new(dpi),
            backbuffer: BackBuffer::new(),
            collector: MetricsCollector::new(),
            elevated: is_elevated(),

            active_tab: Tab::Performance,
            active_perf: PerfMetric::Cpu,
            paused: false,

            search_text: String::new(),
            sort_col: SortColumn::Cpu,
            sort_desc: true,
            filtered_indices: Vec::new(),
            selected_pid: None,
            selected_creation_time: None,
            scroll_offset: 0,

            mouse_pos: POINT { x: -1, y: -1 },
            tracking_mouse_leave: false,
            hover_target: HoverTarget::None,
            dragging_scroll: false,
            drag_scroll_offset_y: 0,

            context_menu: None,
            status_msg: None,
            hit: HitAreas::new(),
            pending_ops: Vec::new(),
        };
        state.rebuild_filtered_processes();
        state
    }

    fn set_status(&mut self, text: impl Into<String>, tone: StatusTone) {
        self.status_msg = Some(StatusMessage {
            text: text.into(),
            tone,
            expires_at: Instant::now() + Duration::from_secs(4),
        });
    }

    fn clear_selection(&mut self) {
        self.selected_pid = None;
        self.selected_creation_time = None;
    }

    fn select_proc(&mut self, pid: u32, creation_time: u64) {
        self.selected_pid = Some(pid);
        self.selected_creation_time = Some(creation_time);
    }

    fn refresh_now(&mut self) {
        self.collector.refresh();
        self.rebuild_filtered_processes();
        self.invalidate();
    }

    fn refresh_after_action(&mut self) {
        if self.paused {
            self.collector.refresh_processes_only();
        } else {
            self.collector.refresh();
        }
        self.rebuild_filtered_processes();
        self.invalidate();
    }

    fn rebuild_filtered_processes(&mut self) {
        let query = self.search_text.trim().to_lowercase();

        // Limpa seleção se o processo encerrou ou se o PID foi reutilizado
        if let Some(sel_pid) = self.selected_pid {
            let alive = self
                .collector
                .snapshot()
                .processes
                .iter()
                .find(|p| p.pid == sel_pid)
                .is_some_and(|p| match self.selected_creation_time {
                    Some(ct) if ct > 0 && p.creation_time > 0 => p.creation_time == ct,
                    _ => true,
                });
            if !alive {
                self.clear_selection();
            }
        }

        let procs = &self.collector.snapshot().processes;

        self.filtered_indices.clear();
        for (idx, p) in procs.iter().enumerate() {
            if query.is_empty()
                || p.name.to_lowercase().contains(&query)
                || p.pid.to_string().contains(&query)
                || p.path.to_lowercase().contains(&query)
            {
                self.filtered_indices.push(idx);
            }
        }

        let col = self.sort_col;
        let desc = self.sort_desc;
        self.filtered_indices.sort_by(|&a, &b| {
            let pa = &procs[a];
            let pb = &procs[b];
            let ord = match col {
                SortColumn::Name => pa.name.to_lowercase().cmp(&pb.name.to_lowercase()),
                SortColumn::Pid => pa.pid.cmp(&pb.pid),
                SortColumn::Cpu => pa
                    .cpu_percent
                    .total_cmp(&pb.cpu_percent)
                    .then_with(|| pa.memory_bytes.cmp(&pb.memory_bytes)),
                SortColumn::Memory => pa
                    .memory_bytes
                    .cmp(&pb.memory_bytes)
                    .then_with(|| pa.cpu_percent.total_cmp(&pb.cpu_percent)),
                SortColumn::Disk => pa.disk_bytes_per_sec.total_cmp(&pb.disk_bytes_per_sec),
                SortColumn::Threads => pa.threads.cmp(&pb.threads),
            };
            let primary = if desc { ord.reverse() } else { ord };
            primary.then_with(|| pa.pid.cmp(&pb.pid))
        });

        // Garante que scroll_offset permanece válido
        let max_vis = self.visible_row_count().max(1);
        let max_scroll = self.filtered_indices.len().saturating_sub(max_vis);
        if self.scroll_offset > max_scroll {
            self.scroll_offset = max_scroll;
        }
    }

    /// Retorna o processo selecionado SOMENTE se estiver visível na lista filtrada atual
    /// (evita encerrar acidentalmente um processo oculto pelo filtro de busca).
    fn selected_process(&self) -> Option<&ProcessInfo> {
        let pid = self.selected_pid?;
        let procs = &self.collector.snapshot().processes;
        self.filtered_indices
            .iter()
            .map(|&i| &procs[i])
            .find(|p| p.pid == pid)
    }

    fn can_kill_process(&self, proc_info: &ProcessInfo) -> bool {
        let self_pid = self.collector.snapshot().self_pid;
        proc_info.pid != 0 && proc_info.pid != 4 && proc_info.pid != self_pid
    }

    fn row_height(&self) -> i32 {
        s(28, self.dpi).max(20)
    }

    fn visible_row_count(&self) -> usize {
        let h = (self.hit.table_body.bottom - self.hit.table_body.top).max(0);
        (h / self.row_height()) as usize
    }

    fn is_search_focused(&self) -> bool {
        if self.search_hwnd.is_null() {
            return false;
        }
        // SAFETY: GetFocus não tem pré-condições e apenas compara handles.
        unsafe { GetFocus() == self.search_hwnd }
    }

    fn menu_overlaps_search(&self) -> bool {
        let Some(ref menu) = self.context_menu else {
            return false;
        };
        rects_intersect(menu.rect, self.hit.search_box)
    }

    fn queue_search_visibility(&mut self) {
        if self.search_hwnd.is_null() {
            return;
        }
        let show = self.active_tab == Tab::Processes
            && !self.menu_overlaps_search()
            && (self.is_search_focused() || !self.search_text.is_empty());
        if !show && self.is_search_focused() {
            self.pending_ops.push(UiOp::SetFocus(self.hwnd));
        }
        self.pending_ops.push(UiOp::ShowEdit {
            hwnd: self.search_hwnd,
            show,
        });
    }

    fn close_context_menu(&mut self) -> bool {
        if self.context_menu.take().is_some() {
            self.queue_search_visibility();
            self.hover_target = self.compute_hover_target(self.mouse_pos.x, self.mouse_pos.y);
            self.invalidate();
            true
        } else {
            false
        }
    }

    fn switch_tab(&mut self, tab: Tab) {
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        self.context_menu = None;
        if self.dragging_scroll {
            self.dragging_scroll = false;
            self.pending_ops.push(UiOp::ReleaseCapture);
        }
        if tab != Tab::Processes && self.is_search_focused() {
            self.pending_ops.push(UiOp::SetFocus(self.hwnd));
        }
        self.compute_layout();
        self.queue_search_visibility();
        self.hover_target = self.compute_hover_target(self.mouse_pos.x, self.mouse_pos.y);
        self.invalidate();
    }

    fn toggle_pause(&mut self) {
        let was_paused = self.paused;
        self.paused = !self.paused;
        if was_paused && !self.paused {
            self.collector.reset_rate_baselines();
        }
        self.set_status(
            if self.paused {
                "Atualização pausada."
            } else {
                "Atualização retomada."
            },
            StatusTone::Normal,
        );
        self.invalidate();
    }

    /// Calcula todas as áreas interativas (topbar, toolbar, colunas, corpo da tabela,
    /// scrollbar e sidebar de desempenho) para manter hit-testing e `visible_row_count()`
    /// sempre sincronizados mesmo antes de `WM_PAINT`.
    fn compute_layout(&mut self) {
        let rc = client_rect(self.hwnd);
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);
        let dpi = self.dpi;
        let top_h = s(48, dpi);
        let footer_h = s(28, dpi);
        let content_top = top_h;
        let content_bottom = (h - footer_h).max(top_h);

        // Top Bar
        let tab_y = s(8, dpi);
        let tab_h = top_h - s(16, dpi);
        let t1 = RECT {
            left: s(108, dpi),
            top: tab_y,
            right: s(216, dpi),
            bottom: tab_y + tab_h,
        };
        let t2 = RECT {
            left: t1.right + s(6, dpi),
            top: tab_y,
            right: t1.right + s(104, dpi),
            bottom: tab_y + tab_h,
        };
        self.hit.tab_performance = t1;
        self.hit.tab_processes = t2;

        let mut cursor_x = w - s(14, dpi);
        let btn_h = s(28, dpi);
        let btn_y = (top_h - btn_h) / 2;

        let admin_w = s(74, dpi);
        let admin_rect = RECT {
            left: cursor_x - admin_w,
            top: btn_y,
            right: cursor_x,
            bottom: btn_y + btn_h,
        };
        self.hit.btn_admin = admin_rect;
        cursor_x = admin_rect.left - s(8, dpi);

        let pause_w = s(74, dpi);
        let pause_rect = RECT {
            left: cursor_x - pause_w,
            top: btn_y,
            right: cursor_x,
            bottom: btn_y + btn_h,
        };
        self.hit.btn_pause = pause_rect;
        cursor_x = pause_rect.left - s(12, dpi);

        let min_left_for_badges = t2.right + s(16, dpi);
        let badge_w = s(84, dpi);
        let badge_gap = s(6, dpi);
        if cursor_x - (badge_w * 3 + badge_gap * 2) >= min_left_for_badges {
            let gpu_rect = RECT {
                left: cursor_x - badge_w,
                top: btn_y,
                right: cursor_x,
                bottom: btn_y + btn_h,
            };
            cursor_x = gpu_rect.left - badge_gap;
            let ram_rect = RECT {
                left: cursor_x - badge_w,
                top: btn_y,
                right: cursor_x,
                bottom: btn_y + btn_h,
            };
            cursor_x = ram_rect.left - badge_gap;
            let cpu_rect = RECT {
                left: cursor_x - badge_w,
                top: btn_y,
                right: cursor_x,
                bottom: btn_y + btn_h,
            };
            self.hit.badge_cpu = cpu_rect;
            self.hit.badge_ram = ram_rect;
            self.hit.badge_gpu = gpu_rect;
        } else {
            self.hit.badge_cpu = zero_rect();
            self.hit.badge_ram = zero_rect();
            self.hit.badge_gpu = zero_rect();
        }

        // Aba Processos
        let pad = s(14, dpi);
        let toolbar_h = s(46, dpi);
        let header_h = s(30, dpi);
        let end_w = s(116, dpi);
        let loc_w = s(92, dpi);
        let tb_btn_y = content_top + (toolbar_h - btn_h) / 2;

        let end_rect = RECT {
            left: w - pad - end_w,
            top: tb_btn_y,
            right: w - pad,
            bottom: tb_btn_y + btn_h,
        };
        let loc_rect = RECT {
            left: end_rect.left - s(8, dpi) - loc_w,
            top: tb_btn_y,
            right: end_rect.left - s(8, dpi),
            bottom: tb_btn_y + btn_h,
        };
        self.hit.btn_end_task = end_rect;
        self.hit.btn_open_loc = loc_rect;

        let search_max_w = (loc_rect.left - pad - s(120, dpi)).max(s(140, dpi));
        let search_w = (w - s(380, dpi)).clamp(s(160, dpi), s(340, dpi)).min(search_max_w);
        let search_h = s(28, dpi);
        let search_y = content_top + (toolbar_h - search_h) / 2;
        self.hit.search_box = RECT {
            left: pad,
            top: search_y,
            right: pad + search_w,
            bottom: search_y + search_h,
        };

        if !self.search_text.is_empty() {
            self.hit.btn_clear_search = RECT {
                left: self.hit.search_box.right - s(24, dpi),
                top: self.hit.search_box.top + s(2, dpi),
                right: self.hit.search_box.right - s(2, dpi),
                bottom: self.hit.search_box.bottom - s(2, dpi),
            };
        } else {
            self.hit.btn_clear_search = zero_rect();
        }

        if !self.search_hwnd.is_null() {
            let edit_left = self.hit.search_box.left + s(10, dpi);
            let edit_right = self.hit.search_box.right - s(26, dpi);
            let font_h = measure_font_height(self.hwnd, self.theme.font_ui).unwrap_or(s(18, dpi));
            let edit_h = (font_h + s(2, dpi)).clamp(s(18, dpi), search_h - s(4, dpi));
            let edit_top = self.hit.search_box.top + (search_h - edit_h) / 2;
            self.pending_ops.push(UiOp::MoveEdit {
                hwnd: self.search_hwnd,
                x: edit_left,
                y: edit_top,
                w: (edit_right - edit_left).max(s(20, dpi)),
                h: edit_h,
            });
        }

        // Tabela de processos
        let scroll_w = s(12, dpi);
        let table_left = 0;
        let table_right = (w - scroll_w).max(s(100, dpi));
        let header_top = content_top + toolbar_h;
        let header_bottom = header_top + header_h;

        let col_edges = compute_table_columns(table_left, table_right, dpi);
        let cols_meta = [
            SortColumn::Name,
            SortColumn::Pid,
            SortColumn::Cpu,
            SortColumn::Memory,
            SortColumn::Disk,
            SortColumn::Threads,
        ];
        for (i, col) in cols_meta.iter().enumerate() {
            self.hit.header_cols[i] = (
                *col,
                RECT {
                    left: col_edges[i],
                    top: header_top,
                    right: col_edges[i + 1],
                    bottom: header_bottom,
                },
            );
        }

        self.hit.table_body = RECT {
            left: table_left,
            top: header_bottom,
            right: table_right,
            bottom: content_bottom,
        };
        self.hit.scroll_track = RECT {
            left: table_right,
            top: header_bottom,
            right: w,
            bottom: content_bottom,
        };

        // Clampa scroll_offset e recalcula thumb
        let vis = self.visible_row_count().max(1);
        let total_rows = self.filtered_indices.len();
        let max_scroll = total_rows.saturating_sub(vis);
        if self.scroll_offset > max_scroll {
            self.scroll_offset = max_scroll;
        }
        self.update_scroll_thumb();

        // Sidebar de Desempenho (ajusta altura dos 5 cards para nunca vazar no rodapé)
        let sidebar_w = s(228, dpi).min(w / 3);
        let sb_pad = s(10, dpi);
        let sb_avail_h = (content_bottom - content_top - sb_pad * 2).max(s(120, dpi));
        let gap = if sb_avail_h < s(380, dpi) {
            s(4, dpi)
        } else {
            s(6, dpi)
        };
        let card_h = ((sb_avail_h - gap * 4) / 5).clamp(s(48, dpi), s(72, dpi));
        let mut cy = content_top + sb_pad;
        let metrics = [
            PerfMetric::Cpu,
            PerfMetric::Memory,
            PerfMetric::Disk,
            PerfMetric::Gpu,
            PerfMetric::Network,
        ];
        for (i, metric) in metrics.iter().enumerate() {
            let bottom = (cy + card_h).min(content_bottom - sb_pad / 2);
            self.hit.perf_cards[i] = (
                *metric,
                RECT {
                    left: sb_pad,
                    top: cy,
                    right: sidebar_w - sb_pad - s(1, dpi),
                    bottom,
                },
            );
            cy += card_h + gap;
        }
    }

    fn update_scroll_thumb(&mut self) {
        let dpi = self.dpi;
        let track = self.hit.scroll_track;
        let vis = self.visible_row_count().max(1);
        let total_rows = self.filtered_indices.len();
        if total_rows > vis && track.bottom > track.top {
            let track_h = (track.bottom - track.top).max(1);
            let max_scroll = total_rows.saturating_sub(vis).max(1);
            let thumb_h = (((vis as f64 / total_rows as f64) * track_h as f64)
                .round()
                .max(s(28, dpi) as f64) as i32)
                .min(track_h);
            let travel = (track_h - thumb_h).max(0);
            let thumb_top = track.top
                + ((self.scroll_offset as f64 / max_scroll as f64) * travel as f64).round()
                    as i32;
            self.hit.scroll_thumb = RECT {
                left: track.left + s(2, dpi),
                top: thumb_top,
                right: track.right - s(2, dpi),
                bottom: (thumb_top + thumb_h).min(track.bottom),
            };
        } else {
            self.hit.scroll_thumb = zero_rect();
        }
    }

    fn invalidate(&self) {
        if !self.hwnd.is_null() {
            // SAFETY: solicita repintura sem apagar fundo (double buffered).
            unsafe {
                InvalidateRect(self.hwnd, null(), 0);
            }
        }
    }

    fn focus_search(&mut self) {
        if self.active_tab == Tab::Processes && !self.search_hwnd.is_null() {
            self.close_context_menu();
            self.pending_ops
                .push(UiOp::FocusAndSelectEdit(self.search_hwnd));
            self.invalidate();
        }
    }

    fn clear_search(&mut self) {
        self.search_text.clear();
        if !self.search_hwnd.is_null() {
            self.pending_ops.push(UiOp::ClearEditText(self.search_hwnd));
        }
        self.scroll_offset = 0;
        self.rebuild_filtered_processes();
        self.compute_layout();
        self.queue_search_visibility();
        self.invalidate();
    }

    fn sync_search_from_edit(&mut self) {
        if self.search_hwnd.is_null() {
            return;
        }
        // SAFETY: lê texto UTF-16 do controle EDIT filho.
        let text = unsafe {
            let len = GetWindowTextLengthW(self.search_hwnd);
            if len <= 0 {
                String::new()
            } else {
                let mut buf = vec![0u16; (len + 1) as usize];
                let copied = GetWindowTextW(self.search_hwnd, buf.as_mut_ptr(), buf.len() as i32);
                String::from_utf16_lossy(&buf[..copied.max(0) as usize])
            }
        };
        if text != self.search_text {
            self.search_text = text;
            self.scroll_offset = 0;
            self.rebuild_filtered_processes();
            self.compute_layout();
            self.invalidate();
        }
    }

    fn end_selected_process(&mut self, tree: bool) {
        let Some(proc_info) = self.selected_process().cloned() else {
            return;
        };
        if !self.can_kill_process(&proc_info) {
            let msg = if proc_info.pid == self.collector.snapshot().self_pid {
                "Não é possível encerrar o próprio WinTask por aqui."
            } else {
                "Processo protegido do sistema."
            };
            self.set_status(msg, StatusTone::Error);
            self.invalidate();
            return;
        }

        if tree {
            // Encerrar árvore de processos exige confirmação explícita (executada fora do borrow)
            self.pending_ops.push(UiOp::ConfirmAndEndTree {
                hwnd: self.hwnd,
                pid: proc_info.pid,
                creation_time: proc_info.creation_time,
                name: proc_info.name,
            });
            return;
        }

        match terminate_process(proc_info.pid, Some(proc_info.creation_time)) {
            Ok(()) => {
                self.set_status(
                    format!(
                        "Processo {} (PID {}) encerrado.",
                        proc_info.name, proc_info.pid
                    ),
                    StatusTone::Success,
                );
                self.clear_selection();
                self.refresh_after_action();
            }
            Err(e) => {
                self.set_status(e, StatusTone::Error);
                self.invalidate();
            }
        }
    }

    fn execute_end_tree_confirmed(&mut self, pid: u32, creation_time: u64, name: &str) {
        match terminate_process_tree(pid, Some(creation_time)) {
            Ok(report) => {
                let proc_word = if report.killed == 1 {
                    "processo"
                } else {
                    "processos"
                };
                if report.root_killed && report.failed == 0 && !report.skipped_self {
                    self.set_status(
                        format!(
                            "Árvore de {name} encerrada ({} {proc_word}).",
                            report.killed
                        ),
                        StatusTone::Success,
                    );
                    self.clear_selection();
                } else if report.root_killed {
                    let mut note = format!(
                        "Árvore de {name}: {} {proc_word} encerrado(s)",
                        report.killed
                    );
                    if report.skipped_critical > 0 {
                        note.push_str(&format!(
                            ", {} crítico(s) protegido(s)",
                            report.skipped_critical
                        ));
                    }
                    let non_critical_failed = report.failed.saturating_sub(report.skipped_critical);
                    if non_critical_failed > 0 {
                        note.push_str(&format!(", {non_critical_failed} falha(s)"));
                    }
                    if report.skipped_self {
                        note.push_str(" (WinTask preservado)");
                    }
                    note.push('.');
                    self.set_status(note, StatusTone::Normal);
                    self.clear_selection();
                } else {
                    let err_detail = report
                        .last_error
                        .unwrap_or_else(|| "acesso negado ao processo raiz.".to_string());
                    self.set_status(
                        format!(
                            "Falha parcial: {name} permaneceu ativo ({} filho(s) encerrado(s); {err_detail})",
                            report.killed
                        ),
                        StatusTone::Error,
                    );
                }
                self.refresh_after_action();
            }
            Err(e) => {
                self.set_status(e, StatusTone::Error);
                self.invalidate();
            }
        }
    }

    fn open_selected_location(&mut self) {
        let Some(proc_info) = self.selected_process().cloned() else {
            return;
        };
        if proc_info.path.is_empty() {
            let msg = if self.elevated {
                "Caminho indisponível para este processo."
            } else {
                "Caminho indisponível (tente executar como Admin)."
            };
            self.set_status(msg, StatusTone::Error);
            self.invalidate();
            return;
        }
        self.pending_ops.push(UiOp::OpenLocation {
            hwnd: self.hwnd,
            name: proc_info.name,
            path: proc_info.path,
        });
    }

    fn open_context_menu(&mut self, x: i32, y: i32, pid: u32) {
        let Some(proc_info) = self
            .collector
            .snapshot()
            .processes
            .iter()
            .find(|p| p.pid == pid)
            .cloned()
        else {
            return;
        };

        let cur_prio = PriorityLevel::from_win32(proc_info.priority_class);
        let is_rt = is_realtime_priority(proc_info.priority_class);
        let has_path = !proc_info.path.is_empty();
        let can_kill = self.can_kill_process(&proc_info);
        let can_prio = pid != 0 && pid != 4;

        let mut items = vec![
            ContextMenuItem {
                label: "Encerrar tarefa".into(),
                shortcut: "Del",
                action: Some(ContextAction::EndTask),
                danger: true,
                checked: false,
                enabled: can_kill,
            },
            ContextMenuItem {
                label: "Encerrar árvore de processos".into(),
                shortcut: "Shift+Del",
                action: Some(ContextAction::EndTree),
                danger: true,
                checked: false,
                enabled: can_kill,
            },
            ContextMenuItem {
                label: String::new(),
                shortcut: "",
                action: None,
                danger: false,
                checked: false,
                enabled: false,
            },
            ContextMenuItem {
                label: "Abrir local do arquivo".into(),
                shortcut: "",
                action: Some(ContextAction::OpenLocation),
                danger: false,
                checked: false,
                enabled: has_path,
            },
            ContextMenuItem {
                label: "Copiar caminho".into(),
                shortcut: "",
                action: Some(ContextAction::CopyPath),
                danger: false,
                checked: false,
                enabled: has_path,
            },
            ContextMenuItem {
                label: format!("Copiar PID ({pid})"),
                shortcut: "",
                action: Some(ContextAction::CopyPid),
                danger: false,
                checked: false,
                enabled: true,
            },
            ContextMenuItem {
                label: String::new(),
                shortcut: "",
                action: None,
                danger: false,
                checked: false,
                enabled: false,
            },
        ];

        if is_rt {
            items.push(ContextMenuItem {
                label: "Prioridade: Tempo real".into(),
                shortcut: "",
                action: Some(ContextAction::SetPriority(PriorityLevel::High)),
                danger: false,
                checked: true,
                enabled: false,
            });
        }
        items.push(prio_item(PriorityLevel::High, cur_prio, can_prio));
        items.push(prio_item(PriorityLevel::AboveNormal, cur_prio, can_prio));
        items.push(prio_item(PriorityLevel::Normal, cur_prio, can_prio));
        items.push(prio_item(PriorityLevel::BelowNormal, cur_prio, can_prio));
        items.push(prio_item(PriorityLevel::Idle, cur_prio, can_prio));

        let dpi = self.dpi;
        let client = client_rect(self.hwnd);
        let avail_h = (client.bottom - client.top - s(12, dpi)).max(s(140, dpi));
        let menu_w = s(280, dpi).min((client.right - client.left - s(12, dpi)).max(s(180, dpi)));

        let action_count = items.iter().filter(|it| it.action.is_some()).count() as i32;
        let sep_count = items.len() as i32 - action_count;
        let pad_v = s(6, dpi);
        let sep_h = s(9, dpi);
        let mut item_h = s(26, dpi);
        let needed_h = pad_v * 2 + action_count * item_h + sep_count * sep_h;
        if needed_h > avail_h && action_count > 0 {
            item_h = ((avail_h - pad_v * 2 - sep_count * sep_h) / action_count).max(s(18, dpi));
        }
        let total_h = pad_v * 2 + action_count * item_h + sep_count * sep_h;

        let margin = s(6, dpi);
        let max_left = (client.right - menu_w - margin).max(margin);
        let max_top = (client.bottom - total_h - margin).max(margin);
        let left = x.clamp(margin, max_left);
        let top = y.clamp(margin, max_top);

        self.context_menu = Some(ContextMenuState {
            pid,
            creation_time: proc_info.creation_time,
            name: proc_info.name,
            path: proc_info.path,
            rect: RECT {
                left,
                top,
                right: left + menu_w,
                bottom: top + total_h,
            },
            item_h,
            sep_h,
            pad_v,
            items,
            hover_idx: None,
        });
        self.pending_ops.push(UiOp::SetFocus(self.hwnd));
        self.queue_search_visibility();
        self.hover_target = self.compute_hover_target(self.mouse_pos.x, self.mouse_pos.y);
        self.invalidate();
    }

    fn execute_context_action(&mut self, menu: &ContextMenuState, action: ContextAction) {
        self.select_proc(menu.pid, menu.creation_time);
        match action {
            ContextAction::EndTask => {
                if self.selected_process().is_some() {
                    self.end_selected_process(false);
                } else {
                    match terminate_process(menu.pid, Some(menu.creation_time)) {
                        Ok(()) => {
                            self.set_status(
                                format!("Processo {} (PID {}) encerrado.", menu.name, menu.pid),
                                StatusTone::Success,
                            );
                            self.clear_selection();
                            self.refresh_after_action();
                        }
                        Err(e) => self.set_status(e, StatusTone::Error),
                    }
                }
            }
            ContextAction::EndTree => {
                self.pending_ops.push(UiOp::ConfirmAndEndTree {
                    hwnd: self.hwnd,
                    pid: menu.pid,
                    creation_time: menu.creation_time,
                    name: menu.name.clone(),
                });
            }
            ContextAction::OpenLocation => {
                if menu.path.is_empty() {
                    self.set_status(
                        "Caminho indisponível para este processo.",
                        StatusTone::Error,
                    );
                } else {
                    self.pending_ops.push(UiOp::OpenLocation {
                        hwnd: self.hwnd,
                        name: menu.name.clone(),
                        path: menu.path.clone(),
                    });
                }
            }
            ContextAction::CopyPath => {
                if menu.path.is_empty() {
                    self.set_status(
                        "Caminho indisponível para este processo.",
                        StatusTone::Error,
                    );
                } else {
                    match copy_text_to_clipboard(self.hwnd, &menu.path) {
                        Ok(()) => self.set_status(
                            "Caminho copiado para a área de transferência.",
                            StatusTone::Success,
                        ),
                        Err(e) => self.set_status(e, StatusTone::Error),
                    }
                }
            }
            ContextAction::CopyPid => {
                match copy_text_to_clipboard(self.hwnd, &menu.pid.to_string()) {
                    Ok(()) => self.set_status(
                        format!("PID {} copiado para a área de transferência.", menu.pid),
                        StatusTone::Success,
                    ),
                    Err(e) => self.set_status(e, StatusTone::Error),
                }
            }
            ContextAction::SetPriority(level) => {
                match set_process_priority(menu.pid, Some(menu.creation_time), level) {
                    Ok(()) => {
                        self.set_status(
                            format!("Prioridade alterada para {}.", level.label()),
                            StatusTone::Success,
                        );
                        self.refresh_after_action();
                    }
                    Err(e) => self.set_status(e, StatusTone::Error),
                }
            }
        }
        self.invalidate();
    }

    fn select_filtered_pos(&mut self, next_pos: usize) {
        let len = self.filtered_indices.len();
        if len == 0 {
            return;
        }
        let pos = next_pos.min(len - 1);
        let p = &self.collector.snapshot().processes[self.filtered_indices[pos]];
        let (pid, ct) = (p.pid, p.creation_time);
        self.select_proc(pid, ct);

        let vis = self.visible_row_count().max(1);
        if pos < self.scroll_offset {
            self.scroll_offset = pos;
        } else if pos >= self.scroll_offset + vis {
            self.scroll_offset = pos + 1 - vis;
        }
        self.update_scroll_thumb();
        self.invalidate();
    }

    fn move_selection(&mut self, delta: isize) {
        let len = self.filtered_indices.len();
        if len == 0 {
            return;
        }
        let procs = &self.collector.snapshot().processes;
        let current_pos = self.selected_pid.and_then(|pid| {
            self.filtered_indices
                .iter()
                .position(|&idx| procs[idx].pid == pid)
        });
        let next_pos = match current_pos {
            Some(pos) => (pos as isize + delta).clamp(0, (len - 1) as isize) as usize,
            None => {
                if delta < 0 {
                    len - 1
                } else {
                    0
                }
            }
        };
        self.select_filtered_pos(next_pos);
    }

    fn compute_hover_target(&self, x: i32, y: i32) -> HoverTarget {
        if x < 0 || y < 0 {
            return HoverTarget::None;
        }
        if let Some(ref menu) = self.context_menu {
            return match hit_test_context_menu(menu, x, y) {
                Some(idx) => HoverTarget::ContextItem(idx),
                None => HoverTarget::None,
            };
        }
        if pt_in(self.hit.tab_performance, x, y) {
            return HoverTarget::TabPerformance;
        }
        if pt_in(self.hit.tab_processes, x, y) {
            return HoverTarget::TabProcesses;
        }
        if pt_in(self.hit.badge_cpu, x, y) {
            return HoverTarget::BadgeCpu;
        }
        if pt_in(self.hit.badge_ram, x, y) {
            return HoverTarget::BadgeRam;
        }
        if pt_in(self.hit.badge_gpu, x, y) {
            return HoverTarget::BadgeGpu;
        }
        if pt_in(self.hit.btn_pause, x, y) {
            return HoverTarget::BtnPause;
        }
        if !self.elevated && pt_in(self.hit.btn_admin, x, y) {
            return HoverTarget::BtnAdmin;
        }

        match self.active_tab {
            Tab::Processes => {
                if !self.search_text.is_empty() && pt_in(self.hit.btn_clear_search, x, y) {
                    return HoverTarget::BtnClearSearch;
                }
                if pt_in(self.hit.search_box, x, y) {
                    return HoverTarget::SearchBox;
                }
                let sel = self.selected_process();
                let has_path = sel.is_some_and(|p| !p.path.is_empty());
                let can_kill = sel.is_some_and(|p| self.can_kill_process(p));
                if has_path && pt_in(self.hit.btn_open_loc, x, y) {
                    return HoverTarget::BtnOpenLoc;
                }
                if can_kill && pt_in(self.hit.btn_end_task, x, y) {
                    return HoverTarget::BtnEndTask;
                }
                for (i, (_, r)) in self.hit.header_cols.iter().enumerate() {
                    if pt_in(*r, x, y) {
                        return HoverTarget::HeaderCol(i);
                    }
                }
                if pt_in(self.hit.scroll_track, x, y)
                    && self.hit.scroll_thumb.bottom > self.hit.scroll_thumb.top
                    && y >= self.hit.scroll_thumb.top
                    && y < self.hit.scroll_thumb.bottom
                {
                    return HoverTarget::ScrollThumb;
                }
                if pt_in(self.hit.table_body, x, y) {
                    let row = ((y - self.hit.table_body.top) / self.row_height()) as usize;
                    let idx = self.scroll_offset + row;
                    if idx < self.filtered_indices.len() {
                        return HoverTarget::TableRow(idx);
                    }
                }
            }
            Tab::Performance => {
                for (i, (_, r)) in self.hit.perf_cards.iter().enumerate() {
                    if pt_in(*r, x, y) {
                        return HoverTarget::PerfCard(i);
                    }
                }
            }
        }
        HoverTarget::None
    }

    fn desired_cursor(&self) -> *const u16 {
        match self.hover_target {
            HoverTarget::TabPerformance
            | HoverTarget::TabProcesses
            | HoverTarget::BadgeCpu
            | HoverTarget::BadgeRam
            | HoverTarget::BadgeGpu
            | HoverTarget::BtnPause
            | HoverTarget::BtnAdmin
            | HoverTarget::BtnClearSearch
            | HoverTarget::BtnOpenLoc
            | HoverTarget::BtnEndTask
            | HoverTarget::HeaderCol(_)
            | HoverTarget::PerfCard(_)
            | HoverTarget::ContextItem(_) => IDC_HAND,
            HoverTarget::SearchBox => IDC_IBEAM,
            _ => IDC_ARROW,
        }
    }

    fn handle_mouse_move(&mut self, x: i32, y: i32) {
        self.mouse_pos = POINT { x, y };

        if !self.tracking_mouse_leave {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: TrackMouseEvent com struct válida para receber WM_MOUSELEAVE.
            if unsafe { TrackMouseEvent(&raw mut tme) } != 0 {
                self.tracking_mouse_leave = true;
            }
        }

        if self.dragging_scroll {
            let track_h = (self.hit.scroll_track.bottom - self.hit.scroll_track.top).max(1);
            let thumb_h = (self.hit.scroll_thumb.bottom - self.hit.scroll_thumb.top).max(1);
            let travel = (track_h - thumb_h).max(1);
            let vis = self.visible_row_count().max(1);
            let max_scroll = self.filtered_indices.len().saturating_sub(vis);
            let rel_y =
                (y - self.hit.scroll_track.top - self.drag_scroll_offset_y).clamp(0, travel);
            let next_scroll =
                ((rel_y as f64 / travel as f64) * max_scroll as f64).round() as usize;
            if next_scroll != self.scroll_offset {
                self.scroll_offset = next_scroll;
                self.update_scroll_thumb();
                self.invalidate();
            }
            return;
        }

        let new_hover = self.compute_hover_target(x, y);
        let mut menu_changed = false;
        if let Some(ref mut menu) = self.context_menu {
            let next_idx = match new_hover {
                HoverTarget::ContextItem(i) => Some(i),
                _ => None,
            };
            if menu.hover_idx != next_idx {
                menu.hover_idx = next_idx;
                menu_changed = true;
            }
        }

        if new_hover != self.hover_target || menu_changed {
            self.hover_target = new_hover;
            self.invalidate();
        }
    }

    fn handle_mouse_leave(&mut self) {
        self.tracking_mouse_leave = false;
        self.mouse_pos = POINT { x: -1, y: -1 };
        let mut changed = self.hover_target != HoverTarget::None;
        self.hover_target = HoverTarget::None;
        if let Some(ref mut menu) = self.context_menu
            && menu.hover_idx.is_some()
        {
            menu.hover_idx = None;
            changed = true;
        }
        if changed {
            self.invalidate();
        }
    }

    fn handle_left_down(&mut self, x: i32, y: i32) {
        // Menu de contexto aberto: clique em separador/desabilitado mantém aberto;
        // clique fora apenas dispensa o menu (sem click-through!).
        if self.context_menu.is_some() {
            let in_menu = self
                .context_menu
                .as_ref()
                .is_some_and(|m| pt_in(m.rect, x, y));
            if in_menu {
                let hit = self
                    .context_menu
                    .as_ref()
                    .and_then(|m| hit_test_context_menu(m, x, y));
                if let Some(idx) = hit {
                    let menu = self.context_menu.take().unwrap();
                    self.queue_search_visibility();
                    if let Some(act) = menu.items[idx].action
                        && menu.items[idx].enabled
                    {
                        self.execute_context_action(&menu, act);
                    }
                    self.hover_target = self.compute_hover_target(x, y);
                    self.invalidate();
                }
                return;
            }
            self.close_context_menu();
            return;
        }

        // Devolve o foco à janela principal ao clicar fora da caixa de busca
        if !pt_in(self.hit.search_box, x, y) && self.is_search_focused() {
            self.pending_ops.push(UiOp::SetFocus(self.hwnd));
        }

        // Top Bar
        if pt_in(self.hit.tab_processes, x, y) {
            self.switch_tab(Tab::Processes);
            return;
        }
        if pt_in(self.hit.tab_performance, x, y) {
            self.switch_tab(Tab::Performance);
            return;
        }
        if pt_in(self.hit.badge_cpu, x, y) {
            self.active_perf = PerfMetric::Cpu;
            self.switch_tab(Tab::Performance);
            self.invalidate();
            return;
        }
        if pt_in(self.hit.badge_ram, x, y) {
            self.active_perf = PerfMetric::Memory;
            self.switch_tab(Tab::Performance);
            self.invalidate();
            return;
        }
        if pt_in(self.hit.badge_gpu, x, y) {
            self.active_perf = PerfMetric::Gpu;
            self.switch_tab(Tab::Performance);
            self.invalidate();
            return;
        }
        if pt_in(self.hit.btn_pause, x, y) {
            self.toggle_pause();
            return;
        }
        if !self.elevated && pt_in(self.hit.btn_admin, x, y) {
            self.pending_ops.push(UiOp::RelaunchAdmin(self.hwnd));
            return;
        }

        match self.active_tab {
            Tab::Processes => self.handle_processes_click(x, y),
            Tab::Performance => {
                for (metric, rect) in self.hit.perf_cards {
                    if pt_in(rect, x, y) {
                        self.active_perf = metric;
                        self.invalidate();
                        return;
                    }
                }
            }
        }
    }

    fn handle_processes_click(&mut self, x: i32, y: i32) {
        if !self.search_text.is_empty() && pt_in(self.hit.btn_clear_search, x, y) {
            self.clear_search();
            return;
        }
        if pt_in(self.hit.search_box, x, y) {
            self.focus_search();
            return;
        }
        if pt_in(self.hit.btn_end_task, x, y) {
            if self
                .selected_process()
                .is_some_and(|p| self.can_kill_process(p))
            {
                self.end_selected_process(false);
            }
            return;
        }
        if pt_in(self.hit.btn_open_loc, x, y) {
            if self
                .selected_process()
                .is_some_and(|p| !p.path.is_empty())
            {
                self.open_selected_location();
            }
            return;
        }

        // Cabeçalhos ordenáveis
        for (col, rect) in self.hit.header_cols {
            if pt_in(rect, x, y) {
                if self.sort_col == col {
                    self.sort_desc = !self.sort_desc;
                } else {
                    self.sort_col = col;
                    self.sort_desc = !matches!(col, SortColumn::Name | SortColumn::Pid);
                }
                self.scroll_offset = 0;
                self.rebuild_filtered_processes();
                self.update_scroll_thumb();
                self.invalidate();
                return;
            }
        }

        // Scrollbar customizada (agarra o thumb em toda a largura do trilho)
        if pt_in(self.hit.scroll_track, x, y) {
            let vis = self.visible_row_count().max(1);
            let total_rows = self.filtered_indices.len();
            if total_rows <= vis {
                return;
            }
            if self.hit.scroll_thumb.bottom > self.hit.scroll_thumb.top
                && y >= self.hit.scroll_thumb.top
                && y < self.hit.scroll_thumb.bottom
            {
                self.dragging_scroll = true;
                self.drag_scroll_offset_y = y - self.hit.scroll_thumb.top;
                // SAFETY: captura mouse durante arraste do scrollbar.
                unsafe {
                    SetCapture(self.hwnd);
                }
                self.invalidate();
                return;
            }
            if y < self.hit.scroll_thumb.top {
                self.scroll_offset = self.scroll_offset.saturating_sub(vis);
            } else if y >= self.hit.scroll_thumb.bottom {
                let max_scroll = total_rows.saturating_sub(vis);
                self.scroll_offset = (self.scroll_offset + vis).min(max_scroll);
            }
            self.update_scroll_thumb();
            self.invalidate();
            return;
        }

        // Clique em linha da tabela
        if pt_in(self.hit.table_body, x, y) {
            let row = ((y - self.hit.table_body.top) / self.row_height()) as usize;
            let idx = self.scroll_offset + row;
            if let Some(&proc_idx) = self.filtered_indices.get(idx) {
                let p = &self.collector.snapshot().processes[proc_idx];
                let (pid, ct) = (p.pid, p.creation_time);
                self.select_proc(pid, ct);
                self.invalidate();
            }
        }
    }

    fn handle_double_click(&mut self, x: i32, y: i32) {
        if self.context_menu.is_some() {
            self.close_context_menu();
            return;
        }
        if self.active_tab != Tab::Processes || !pt_in(self.hit.table_body, x, y) {
            return;
        }
        let row = ((y - self.hit.table_body.top) / self.row_height()) as usize;
        let idx = self.scroll_offset + row;
        if let Some(&proc_idx) = self.filtered_indices.get(idx) {
            let p = &self.collector.snapshot().processes[proc_idx];
            let (pid, ct) = (p.pid, p.creation_time);
            self.select_proc(pid, ct);
            self.open_selected_location();
        }
    }

    fn handle_right_down(&mut self, x: i32, y: i32) {
        if self.active_tab != Tab::Processes {
            self.close_context_menu();
            return;
        }
        if pt_in(self.hit.table_body, x, y) {
            let row = ((y - self.hit.table_body.top) / self.row_height()) as usize;
            let idx = self.scroll_offset + row;
            if let Some(&proc_idx) = self.filtered_indices.get(idx) {
                let p = &self.collector.snapshot().processes[proc_idx];
                let (pid, ct) = (p.pid, p.creation_time);
                self.select_proc(pid, ct);
                self.open_context_menu(x, y, pid);
                return;
            }
        }
        self.close_context_menu();
    }

    fn handle_wheel(&mut self, delta: i16) {
        if self.active_tab != Tab::Processes {
            return;
        }
        self.close_context_menu();
        let lines = 3usize;
        let vis = self.visible_row_count().max(1);
        let max_scroll = self.filtered_indices.len().saturating_sub(vis);
        let next = if delta > 0 {
            self.scroll_offset.saturating_sub(lines)
        } else if delta < 0 {
            (self.scroll_offset + lines).min(max_scroll)
        } else {
            self.scroll_offset
        };
        if next != self.scroll_offset {
            self.scroll_offset = next;
            self.update_scroll_thumb();
            self.hover_target = self.compute_hover_target(self.mouse_pos.x, self.mouse_pos.y);
            self.invalidate();
        }
    }

    fn handle_keydown(&mut self, vk: u16) -> bool {
        let ctrl_raw = is_key_down(VK_CONTROL as i32);
        let alt = is_key_down(VK_MENU as i32);
        let shift = is_key_down(VK_SHIFT as i32);
        // Exclui AltGr (Ctrl+Alt em teclados PT-BR ABNT2)!
        let ctrl = ctrl_raw && !alt;
        let search_focused = self.is_search_focused();

        // Navegação por teclado quando o menu de contexto está aberto
        if self.context_menu.is_some() {
            if vk == VK_ESCAPE {
                self.close_context_menu();
                return true;
            }
            if vk == VK_DOWN || vk == VK_UP {
                if let Some(ref mut menu) = self.context_menu {
                    let enabled_indices: Vec<usize> = menu
                        .items
                        .iter()
                        .enumerate()
                        .filter_map(|(i, it)| (it.action.is_some() && it.enabled).then_some(i))
                        .collect();
                    if !enabled_indices.is_empty() {
                        let next = match menu
                            .hover_idx
                            .and_then(|cur| enabled_indices.iter().position(|&x| x == cur))
                        {
                            Some(pos) if vk == VK_DOWN => {
                                enabled_indices[(pos + 1) % enabled_indices.len()]
                            }
                            Some(pos) => {
                                enabled_indices[(pos + enabled_indices.len() - 1)
                                    % enabled_indices.len()]
                            }
                            None if vk == VK_DOWN => enabled_indices[0],
                            None => *enabled_indices.last().unwrap(),
                        };
                        menu.hover_idx = Some(next);
                        self.invalidate();
                    }
                }
                return true;
            }
            if vk == VK_RETURN {
                if let Some(menu) = self.context_menu.take() {
                    self.queue_search_visibility();
                    if let Some(idx) = menu.hover_idx
                        && let Some(act) = menu.items[idx].action
                        && menu.items[idx].enabled
                    {
                        self.execute_context_action(&menu, act);
                    }
                    self.invalidate();
                }
                return true;
            }
            // Qualquer outra tecla fecha o menu em vez de agir nos controles por trás
            self.close_context_menu();
            return true;
        }

        if ctrl && !shift {
            match vk {
                0x46 => {
                    // Ctrl+F
                    self.switch_tab(Tab::Processes);
                    self.focus_search();
                    return true;
                }
                0x31 => {
                    // Ctrl+1
                    self.switch_tab(Tab::Performance);
                    return true;
                }
                0x32 => {
                    // Ctrl+2
                    self.switch_tab(Tab::Processes);
                    return true;
                }
                0x41 if search_focused => {
                    // Ctrl+A no campo de busca seleciona tudo (sem beep)
                    self.pending_ops
                        .push(UiOp::SelectAllEdit(self.search_hwnd));
                    return true;
                }
                _ => {}
            }
        }

        if vk == VK_F5 && !ctrl && !alt {
            self.refresh_now();
            return true;
        }

        if vk == VK_ESCAPE {
            if self.active_tab == Tab::Processes
                && (search_focused || !self.search_text.is_empty())
            {
                if search_focused {
                    self.pending_ops.push(UiOp::SetFocus(self.hwnd));
                }
                self.clear_search();
                return true;
            }
            return false;
        }

        if search_focused {
            if vk == VK_RETURN {
                // Enter no campo de busca devolve foco à lista e seleciona o primeiro resultado (sem beep)
                self.pending_ops.push(UiOp::SetFocus(self.hwnd));
                if self.selected_process().is_none() && !self.filtered_indices.is_empty() {
                    self.select_filtered_pos(0);
                }
                self.invalidate();
                return true;
            }
            return false;
        }

        if vk == VK_SPACE && !ctrl && !alt && !shift {
            self.toggle_pause();
            return true;
        }

        if self.active_tab == Tab::Processes {
            if ctrl || alt {
                return false;
            }
            let vis = self.visible_row_count().max(1) as isize;
            match vk {
                x if x == VK_DOWN => {
                    self.move_selection(1);
                    return true;
                }
                x if x == VK_UP => {
                    self.move_selection(-1);
                    return true;
                }
                x if x == VK_NEXT => {
                    self.move_selection(vis);
                    return true;
                }
                x if x == VK_PRIOR => {
                    self.move_selection(-vis);
                    return true;
                }
                x if x == VK_HOME => {
                    self.select_filtered_pos(0);
                    return true;
                }
                x if x == VK_END => {
                    let last = self.filtered_indices.len().saturating_sub(1);
                    self.select_filtered_pos(last);
                    return true;
                }
                x if x == VK_DELETE => {
                    self.end_selected_process(shift);
                    return true;
                }
                _ => {}
            }
        } else {
            if ctrl || alt {
                return false;
            }
            // Navegação nos cards da aba Desempenho (↑ / ↓ / PgUp / PgDn / Home / End)
            let order = [
                PerfMetric::Cpu,
                PerfMetric::Memory,
                PerfMetric::Disk,
                PerfMetric::Gpu,
                PerfMetric::Network,
            ];
            let idx = order.iter().position(|&m| m == self.active_perf).unwrap_or(0);
            let next_idx = match vk {
                x if x == VK_DOWN || x == VK_NEXT => (idx + 1).min(order.len() - 1),
                x if x == VK_UP || x == VK_PRIOR => idx.saturating_sub(1),
                x if x == VK_HOME => 0,
                x if x == VK_END => order.len() - 1,
                _ => return false,
            };
            if next_idx != idx {
                self.active_perf = order[next_idx];
                self.invalidate();
            }
            return true;
        }

        false
    }

    fn paint(&mut self) {
        let mut ps: PAINTSTRUCT = unsafe {
            // SAFETY: PAINTSTRUCT é POD.
            std::mem::zeroed()
        };
        // SAFETY: par BeginPaint / EndPaint no WM_PAINT.
        let screen_dc = unsafe { BeginPaint(self.hwnd, &raw mut ps) };
        if screen_dc.is_null() {
            return;
        }

        let rc = client_rect(self.hwnd);
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);
        let Some(dc) = self.backbuffer.ensure(screen_dc, w, h) else {
            // SAFETY: encerra BeginPaint mesmo se falhar alocação do backbuffer.
            unsafe {
                EndPaint(self.hwnd, &raw const ps);
            }
            return;
        };

        // SAFETY: configura fundo transparente para texto.
        unsafe {
            SetBkMode(dc, TRANSPARENT as i32);
        }

        fill_rect_color(
            dc,
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            colors::BG_BASE,
        );

        // Limpa status expirado
        if self
            .status_msg
            .as_ref()
            .is_some_and(|msg| Instant::now() >= msg.expires_at)
        {
            self.status_msg = None;
        }

        let dpi = self.dpi;
        let top_h = s(48, dpi);
        let footer_h = s(28, dpi);

        self.paint_top_bar(dc, w, top_h);

        let content_rect = RECT {
            left: 0,
            top: top_h,
            right: w,
            bottom: (h - footer_h).max(top_h),
        };

        match self.active_tab {
            Tab::Processes => self.paint_processes_tab(dc, content_rect),
            Tab::Performance => self.paint_performance_tab(dc, content_rect),
        }

        self.paint_footer(
            dc,
            RECT {
                left: 0,
                top: (h - footer_h).max(top_h),
                right: w,
                bottom: h,
            },
        );

        if let Some(ref menu) = self.context_menu {
            paint_context_menu(dc, menu, &self.theme, dpi);
        }

        // SAFETY: copia o backbuffer completo para a janela em um único BitBlt (zero flicker).
        unsafe {
            BitBlt(screen_dc, 0, 0, w, h, dc, 0, 0, SRCCOPY);
            EndPaint(self.hwnd, &raw const ps);
        }
    }

    fn paint_top_bar(&self, dc: HDC, w: i32, top_h: i32) {
        let dpi = self.dpi;
        let bar_rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: top_h,
        };
        fill_rect_color(dc, bar_rect, colors::BG_SURFACE);
        draw_hline(dc, 0, w, top_h - 1, colors::BORDER);

        // Marca sutil à esquerda
        let brand_rect = RECT {
            left: s(14, dpi),
            top: 0,
            right: s(94, dpi),
            bottom: top_h,
        };
        draw_text(
            dc,
            "WinTask",
            brand_rect,
            self.theme.font_ui_bold,
            colors::TEXT_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        // Separador vertical fino
        draw_vline(dc, s(96, dpi), s(13, dpi), top_h - s(13, dpi), colors::BORDER);

        let menu_open = self.context_menu.is_some();

        draw_tab_button(
            dc,
            self.hit.tab_performance,
            "Desempenho",
            self.active_tab == Tab::Performance,
            !menu_open && self.hover_target == HoverTarget::TabPerformance,
            &self.theme,
            dpi,
        );
        draw_tab_button(
            dc,
            self.hit.tab_processes,
            "Processos",
            self.active_tab == Tab::Processes,
            !menu_open && self.hover_target == HoverTarget::TabProcesses,
            &self.theme,
            dpi,
        );

        // Botão/Badge Admin
        let admin_rect = self.hit.btn_admin;
        if self.elevated {
            draw_rounded_box(
                dc,
                admin_rect,
                s(6, dpi),
                blend_color(colors::BG_SURFACE, colors::SUCCESS, 0.14),
                blend_color(colors::BG_SURFACE, colors::SUCCESS, 0.45),
            );
            draw_text_center(
                dc,
                "Admin ✓",
                admin_rect,
                self.theme.font_small,
                colors::SUCCESS,
            );
        } else {
            let hover = !menu_open && self.hover_target == HoverTarget::BtnAdmin;
            draw_rounded_box(
                dc,
                admin_rect,
                s(6, dpi),
                if hover {
                    colors::BG_HOVER
                } else {
                    colors::BG_ELEVATED
                },
                colors::BORDER_STRONG,
            );
            draw_text_center(
                dc,
                "Admin ↑",
                admin_rect,
                self.theme.font_small,
                if hover {
                    colors::TEXT_PRIMARY
                } else {
                    colors::TEXT_SECONDARY
                },
            );
        }

        // Botão Pausar/Retomar
        let pause_rect = self.hit.btn_pause;
        let pause_hover = !menu_open && self.hover_target == HoverTarget::BtnPause;
        let pause_bg = if self.paused {
            blend_color(colors::BG_SURFACE, colors::WARNING, 0.18)
        } else if pause_hover {
            colors::BG_HOVER
        } else {
            colors::BG_ELEVATED
        };
        let pause_border = if self.paused {
            colors::WARNING
        } else {
            colors::BORDER_STRONG
        };
        draw_rounded_box(dc, pause_rect, s(6, dpi), pause_bg, pause_border);
        draw_text_center(
            dc,
            if self.paused { "Retomar" } else { "Pausar" },
            pause_rect,
            self.theme.font_small,
            if self.paused {
                colors::WARNING
            } else {
                colors::TEXT_PRIMARY
            },
        );

        // Badges de resumo (CPU / RAM / GPU) se visíveis no layout
        if self.hit.badge_cpu.right > self.hit.badge_cpu.left {
            let snap = self.collector.snapshot();
            draw_metric_pill(
                dc,
                self.hit.badge_cpu,
                "CPU",
                &fmt_percent_int(snap.cpu_percent),
                colors::ACCENT_CPU,
                !menu_open && self.hover_target == HoverTarget::BadgeCpu,
                &self.theme,
                dpi,
            );
            draw_metric_pill(
                dc,
                self.hit.badge_ram,
                "RAM",
                &fmt_percent_int(snap.mem_percent),
                colors::ACCENT_RAM,
                !menu_open && self.hover_target == HoverTarget::BadgeRam,
                &self.theme,
                dpi,
            );
            let gpu_val = if snap.gpu_available {
                fmt_percent_int(snap.gpu_percent)
            } else {
                "—".to_string()
            };
            draw_metric_pill(
                dc,
                self.hit.badge_gpu,
                "GPU",
                &gpu_val,
                colors::ACCENT_GPU,
                !menu_open && self.hover_target == HoverTarget::BadgeGpu,
                &self.theme,
                dpi,
            );
        }
    }

    fn paint_processes_tab(&self, dc: HDC, area: RECT) {
        let dpi = self.dpi;
        let toolbar_h = s(46, dpi);
        let menu_open = self.context_menu.is_some();

        let tb_rect = RECT {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.top + toolbar_h,
        };
        fill_rect_color(dc, tb_rect, colors::BG_BASE);

        // Caixa arredondada ao redor do campo de busca EDIT
        let search_focused = self.is_search_focused();
        draw_rounded_box(
            dc,
            self.hit.search_box,
            s(6, dpi),
            colors::BG_INPUT,
            if search_focused {
                colors::BORDER_FOCUS
            } else {
                colors::BORDER_STRONG
            },
        );

        // Placeholder quando vazio e sem foco (ou texto quando EDIT oculto pelo menu)
        if self.search_text.is_empty() && !search_focused {
            let ph_rect = RECT {
                left: self.hit.search_box.left + s(10, dpi),
                top: self.hit.search_box.top,
                right: self.hit.search_box.right - s(10, dpi),
                bottom: self.hit.search_box.bottom,
            };
            draw_text(
                dc,
                "Filtrar por nome, PID ou caminho (Ctrl+F)",
                ph_rect,
                self.theme.font_ui,
                colors::TEXT_MUTED,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        } else if !self.search_text.is_empty() && self.menu_overlaps_search() {
            let txt_rect = RECT {
                left: self.hit.search_box.left + s(10, dpi),
                top: self.hit.search_box.top,
                right: self.hit.search_box.right - s(24, dpi),
                bottom: self.hit.search_box.bottom,
            };
            draw_text(
                dc,
                &self.search_text,
                txt_rect,
                self.theme.font_ui,
                colors::TEXT_PRIMARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        // Botão × para limpar busca
        if !self.search_text.is_empty() && self.hit.btn_clear_search.right > self.hit.btn_clear_search.left {
            let hover = !menu_open && self.hover_target == HoverTarget::BtnClearSearch;
            draw_text_center(
                dc,
                "×",
                self.hit.btn_clear_search,
                self.theme.font_ui_bold,
                if hover {
                    colors::TEXT_PRIMARY
                } else {
                    colors::TEXT_SECONDARY
                },
            );
        }

        // Botões à direita da toolbar
        let sel = self.selected_process();
        let can_kill = sel.is_some_and(|p| self.can_kill_process(p));
        let has_path = sel.is_some_and(|p| !p.path.is_empty());
        let loc_rect = self.hit.btn_open_loc;
        let end_rect = self.hit.btn_end_task;

        // Contador de processos (limitado antes de `loc_rect` para nunca sobrepor)
        let total = self.collector.snapshot().processes.len();
        let shown = self.filtered_indices.len();
        let count_text = if self.search_text.trim().is_empty() {
            if total == 1 {
                "1 processo".to_string()
            } else {
                format!("{total} processos")
            }
        } else {
            format!("{shown} de {total}")
        };
        let count_right = (self.hit.search_box.right + s(150, dpi)).min(loc_rect.left - s(8, dpi));
        if count_right > self.hit.search_box.right + s(24, dpi) {
            let count_rect = RECT {
                left: self.hit.search_box.right + s(12, dpi),
                top: tb_rect.top,
                right: count_right,
                bottom: tb_rect.bottom,
            };
            draw_text(
                dc,
                &count_text,
                count_rect,
                self.theme.font_small,
                colors::TEXT_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        // Botão Abrir local
        let loc_hover = !menu_open && has_path && self.hover_target == HoverTarget::BtnOpenLoc;
        draw_rounded_box(
            dc,
            loc_rect,
            s(6, dpi),
            if loc_hover {
                colors::BG_HOVER
            } else {
                colors::BG_ELEVATED
            },
            if has_path {
                colors::BORDER_STRONG
            } else {
                colors::BORDER
            },
        );
        draw_text_center(
            dc,
            "Abrir local",
            loc_rect,
            self.theme.font_small,
            if has_path {
                colors::TEXT_PRIMARY
            } else {
                colors::TEXT_MUTED
            },
        );

        // Botão Encerrar tarefa
        let end_hover = !menu_open && can_kill && self.hover_target == HoverTarget::BtnEndTask;
        let end_bg = if !can_kill {
            colors::BG_SURFACE
        } else if end_hover {
            colors::DANGER_BG_HOVER
        } else {
            colors::DANGER_BG
        };
        let end_border = if can_kill {
            blend_color(colors::DANGER_BG, colors::DANGER, 0.75)
        } else {
            colors::BORDER
        };
        draw_rounded_box(dc, end_rect, s(6, dpi), end_bg, end_border);
        draw_text_center(
            dc,
            "Encerrar tarefa",
            end_rect,
            self.theme.font_ui_med,
            if can_kill {
                colors::TEXT_PRIMARY
            } else {
                colors::TEXT_MUTED
            },
        );

        // Cabeçalho da tabela
        let table_body = self.hit.table_body;
        let header_top = self.hit.header_cols[0].1.top;
        let header_bottom = self.hit.header_cols[0].1.bottom;
        fill_rect_color(
            dc,
            RECT {
                left: area.left,
                top: header_top,
                right: area.right,
                bottom: header_bottom,
            },
            colors::BG_SURFACE,
        );
        draw_hline(dc, area.left, area.right, header_top, colors::BORDER);
        draw_hline(dc, area.left, area.right, header_bottom - 1, colors::BORDER);

        let col_labels = [
            ("Nome", false),
            ("PID", true),
            ("CPU", true),
            ("Memória", true),
            ("E/S", true),
            ("Threads", true),
        ];
        for (i, ((col, r), (label, right_align))) in
            self.hit.header_cols.iter().zip(col_labels.iter()).enumerate()
        {
            let hover = !menu_open && self.hover_target == HoverTarget::HeaderCol(i);
            if hover {
                fill_rect_color(dc, *r, colors::BG_HOVER);
            }
            let title = if self.sort_col == *col {
                if self.sort_desc {
                    format!("{label} ▾")
                } else {
                    format!("{label} ▴")
                }
            } else {
                (*label).to_string()
            };
            let text_r = RECT {
                left: r.left + s(10, dpi),
                top: r.top,
                right: r.right - s(8, dpi),
                bottom: r.bottom,
            };
            draw_text(
                dc,
                &title,
                text_r,
                self.theme.font_small,
                if self.sort_col == *col {
                    colors::TEXT_PRIMARY
                } else {
                    colors::TEXT_SECONDARY
                },
                (if *right_align { DT_RIGHT } else { DT_LEFT })
                    | DT_VCENTER
                    | DT_SINGLELINE
                    | DT_END_ELLIPSIS,
            );
        }

        // Corpo da tabela virtualizada com recorte GDI estrito em `table_body`
        let row_h = self.row_height();
        let vis = self.visible_row_count().max(1);
        let total_rows = self.filtered_indices.len();
        let procs = &self.collector.snapshot().processes;
        let total_mem = self.collector.snapshot().mem_total.max(1);

        let x0 = self.hit.header_cols[0].1.left;
        let x1 = self.hit.header_cols[0].1.right;
        let x2 = self.hit.header_cols[1].1.right;
        let x3 = self.hit.header_cols[2].1.right;
        let x4 = self.hit.header_cols[3].1.right;
        let x5 = self.hit.header_cols[4].1.right;
        let x6 = self.hit.header_cols[5].1.right;

        // SAFETY: SaveDC / IntersectClipRect garantem que a última linha parcial nunca vaze.
        let saved = unsafe { SaveDC(dc) };
        // SAFETY: `dc` é o HDC válido do backbuffer; o recorte é restaurado via RestoreDC abaixo.
        unsafe {
            IntersectClipRect(
                dc,
                table_body.left,
                table_body.top,
                table_body.right,
                table_body.bottom,
            );
        }

        for row_i in 0..=vis {
            let list_idx = self.scroll_offset + row_i;
            if list_idx >= total_rows {
                break;
            }
            let top = table_body.top + (row_i as i32) * row_h;
            if top >= table_body.bottom {
                break;
            }
            let bottom = top + row_h;
            let row_rect = RECT {
                left: table_body.left,
                top,
                right: table_body.right,
                bottom,
            };

            let proc_info = &procs[self.filtered_indices[list_idx]];
            let selected = self.selected_pid == Some(proc_info.pid);
            let hovered = !menu_open && self.hover_target == HoverTarget::TableRow(list_idx);

            let bg = if selected {
                colors::BG_SELECTED
            } else if hovered {
                colors::BG_HOVER
            } else if list_idx % 2 == 1 {
                colors::BG_STRIPE
            } else {
                colors::BG_BASE
            };
            fill_rect_color(dc, row_rect, bg);

            if selected {
                fill_rect_color(
                    dc,
                    RECT {
                        left: table_body.left,
                        top,
                        right: table_body.left + s(3, dpi),
                        bottom,
                    },
                    colors::ACCENT_CPU,
                );
            }

            // Mapa de calor suave em célula inteira + barra fina de 2px na base (nunca corta texto)
            if proc_info.cpu_percent >= 1.5 {
                let frac = (proc_info.cpu_percent / 100.0).clamp(0.06, 1.0);
                let tint = blend_color(bg, colors::ACCENT_CPU, 0.08 + frac * 0.22);
                fill_rect_color(
                    dc,
                    RECT {
                        left: x2 + s(2, dpi),
                        top: top + s(1, dpi),
                        right: x3 - s(2, dpi),
                        bottom: bottom - s(1, dpi),
                    },
                    tint,
                );
                let meter_full = (x3 - x2 - s(12, dpi)).max(0);
                let meter_w = (meter_full as f32 * frac).round() as i32;
                if meter_w > 0 {
                    fill_rect_color(
                        dc,
                        RECT {
                            left: x3 - s(6, dpi) - meter_w,
                            top: bottom - s(3, dpi),
                            right: x3 - s(6, dpi),
                            bottom: bottom - s(1, dpi),
                        },
                        blend_color(bg, colors::ACCENT_CPU, 0.70),
                    );
                }
            }

            if proc_info.memory_bytes >= 64 * 1024 * 1024 {
                let frac = ((proc_info.memory_bytes as f64 / total_mem as f64) * 3.0)
                    .clamp(0.06, 1.0) as f32;
                let tint = blend_color(bg, colors::ACCENT_RAM, 0.07 + frac * 0.20);
                fill_rect_color(
                    dc,
                    RECT {
                        left: x3 + s(2, dpi),
                        top: top + s(1, dpi),
                        right: x4 - s(2, dpi),
                        bottom: bottom - s(1, dpi),
                    },
                    tint,
                );
                let meter_full = (x4 - x3 - s(12, dpi)).max(0);
                let meter_w = (meter_full as f32 * frac).round() as i32;
                if meter_w > 0 {
                    fill_rect_color(
                        dc,
                        RECT {
                            left: x4 - s(6, dpi) - meter_w,
                            top: bottom - s(3, dpi),
                            right: x4 - s(6, dpi),
                            bottom: bottom - s(1, dpi),
                        },
                        blend_color(bg, colors::ACCENT_RAM, 0.65),
                    );
                }
            }

            let muted_col = if selected {
                colors::TEXT_SECONDARY
            } else {
                colors::TEXT_MUTED
            };

            draw_text(
                dc,
                &proc_info.name,
                RECT {
                    left: x0 + s(12, dpi),
                    top,
                    right: x1 - s(8, dpi),
                    bottom,
                },
                if selected {
                    self.theme.font_ui_med
                } else {
                    self.theme.font_ui
                },
                colors::TEXT_PRIMARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            draw_text(
                dc,
                &proc_info.pid.to_string(),
                RECT {
                    left: x1 + s(4, dpi),
                    top,
                    right: x2 - s(8, dpi),
                    bottom,
                },
                self.theme.font_mono,
                colors::TEXT_SECONDARY,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            let cpu_color = if proc_info.cpu_percent >= 25.0 {
                colors::ACCENT_CPU
            } else if proc_info.cpu_percent >= 0.1 {
                colors::TEXT_PRIMARY
            } else {
                muted_col
            };
            draw_text(
                dc,
                &fmt_percent(proc_info.cpu_percent),
                RECT {
                    left: x2 + s(4, dpi),
                    top,
                    right: x3 - s(8, dpi),
                    bottom,
                },
                self.theme.font_mono,
                cpu_color,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            draw_text(
                dc,
                &fmt_mem_proc(proc_info.memory_bytes),
                RECT {
                    left: x3 + s(4, dpi),
                    top,
                    right: x4 - s(8, dpi),
                    bottom,
                },
                self.theme.font_mono,
                if proc_info.memory_bytes > 0 {
                    colors::TEXT_PRIMARY
                } else {
                    muted_col
                },
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            let disk_str = fmt_bytes_per_sec(proc_info.disk_bytes_per_sec);
            draw_text(
                dc,
                &disk_str,
                RECT {
                    left: x4 + s(4, dpi),
                    top,
                    right: x5 - s(8, dpi),
                    bottom,
                },
                self.theme.font_mono,
                if proc_info.disk_bytes_per_sec >= 512.0 {
                    colors::ACCENT_DISK
                } else {
                    muted_col
                },
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            draw_text(
                dc,
                &proc_info.threads.to_string(),
                RECT {
                    left: x5 + s(4, dpi),
                    top,
                    right: x6 - s(8, dpi),
                    bottom,
                },
                self.theme.font_mono,
                colors::TEXT_SECONDARY,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        if saved != 0 {
            // SAFETY: restaura clip original salvo por SaveDC no mesmo HDC.
            unsafe {
                RestoreDC(dc, saved);
            }
        }

        // Scrollbar vertical dark
        let track = self.hit.scroll_track;
        fill_rect_color(dc, track, colors::SCROLL_TRACK);

        let thumb = self.hit.scroll_thumb;
        if thumb.bottom > thumb.top {
            let thumb_hover =
                self.dragging_scroll || (!menu_open && self.hover_target == HoverTarget::ScrollThumb);
            let thumb_color = if thumb_hover {
                colors::SCROLL_THUMB_HOVER
            } else {
                colors::SCROLL_THUMB
            };
            draw_rounded_box(dc, thumb, s(4, dpi), thumb_color, thumb_color);
        }
    }

    fn paint_performance_tab(&self, dc: HDC, area: RECT) {
        let dpi = self.dpi;
        let sidebar_w = s(228, dpi).min((area.right - area.left) / 3);
        let sidebar = RECT {
            left: area.left,
            top: area.top,
            right: area.left + sidebar_w,
            bottom: area.bottom,
        };
        let detail = RECT {
            left: sidebar.right,
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        };

        fill_rect_color(dc, sidebar, colors::BG_SURFACE);
        draw_vline(dc, sidebar.right - 1, sidebar.top, sidebar.bottom, colors::BORDER);

        let snap = self.collector.snapshot();
        let menu_open = self.context_menu.is_some();
        let dpi_scale = dpi as f32 / 96.0;

        let disk_sub = format!(
            "L {} · E {}",
            fmt_bytes_per_sec(snap.disk_read_bps),
            fmt_bytes_per_sec(snap.disk_write_bps)
        );
        let gpu_sub = if snap.gpu_available && snap.gpu_core_mhz > 0 {
            if let Some(t) = snap.gpu_temp_c {
                format!("{} · {} °C", fmt_gpu_clock(snap.gpu_core_mhz), t)
            } else {
                fmt_gpu_clock(snap.gpu_core_mhz)
            }
        } else if snap.gpu_available && snap.gpu_vram_total > 0 {
            format!(
                "{} / {}",
                fmt_bytes(snap.gpu_vram_used),
                fmt_bytes(snap.gpu_vram_total)
            )
        } else if snap.gpu_available && snap.gpu_shared_total > 0 {
            format!(
                "{} / {}",
                fmt_bytes(snap.gpu_shared_used),
                fmt_bytes(snap.gpu_shared_total)
            )
        } else if snap.gpu_available {
            snap.gpu_name.clone()
        } else {
            "Indisponível".to_string()
        };

        let net_max = nice_scale(
            snap.net_rx_history
                .max_value(1.0)
                .max(snap.net_tx_history.max_value(1.0)),
        );

        struct PerfCardData<'a> {
            metric: PerfMetric,
            title: &'a str,
            val: String,
            sub: String,
            color: u32,
            hist: Vec<f32>,
            hist2: Option<(Vec<f32>, u32)>,
            max_v: f32,
        }

        let cards_meta = [
            PerfCardData {
                metric: PerfMetric::Cpu,
                title: "CPU",
                val: fmt_percent_int(snap.cpu_percent),
                sub: fmt_mhz(snap.cpu_current_mhz),
                color: colors::ACCENT_CPU,
                hist: snap.cpu_history.as_vec(),
                hist2: None,
                max_v: 100.0,
            },
            PerfCardData {
                metric: PerfMetric::Memory,
                title: "Memória",
                val: fmt_percent_int(snap.mem_percent),
                sub: format!("{} / {}", fmt_bytes(snap.mem_used), fmt_bytes(snap.mem_total)),
                color: colors::ACCENT_RAM,
                hist: snap.mem_history.as_vec(),
                hist2: None,
                max_v: 100.0,
            },
            PerfCardData {
                metric: PerfMetric::Disk,
                title: "Disco",
                val: fmt_percent_int(snap.disk_active_percent),
                sub: disk_sub,
                color: colors::ACCENT_DISK,
                hist: snap.disk_active_history.as_vec(),
                hist2: None,
                max_v: 100.0,
            },
            PerfCardData {
                metric: PerfMetric::Gpu,
                title: "GPU",
                val: if snap.gpu_available {
                    fmt_percent_int(snap.gpu_percent)
                } else {
                    "—".to_string()
                },
                sub: gpu_sub,
                color: colors::ACCENT_GPU,
                hist: snap.gpu_history.as_vec(),
                hist2: None,
                max_v: 100.0,
            },
            PerfCardData {
                metric: PerfMetric::Network,
                title: "Rede",
                val: format!("↓ {}", fmt_net_bps(snap.net_rx_bps)),
                sub: format!("↑ {}", fmt_net_bps(snap.net_tx_bps)),
                color: colors::ACCENT_NET_RX,
                hist: snap.net_rx_history.as_vec(),
                hist2: Some((snap.net_tx_history.as_vec(), colors::ACCENT_NET_TX)),
                max_v: net_max,
            },
        ];

        for (i, card) in cards_meta.iter().enumerate() {
            let r = self.hit.perf_cards[i].1;
            let card_h = (r.bottom - r.top).max(1);
            let active = self.active_perf == card.metric;
            let hover = !menu_open && self.hover_target == HoverTarget::PerfCard(i);

            let bg = if active {
                colors::BG_SELECTED
            } else if hover {
                colors::BG_HOVER
            } else {
                colors::BG_ELEVATED
            };
            let border = if active { card.color } else { colors::BORDER };
            draw_rounded_box(dc, r, s(8, dpi), bg, border);

            if active {
                fill_rect_color(
                    dc,
                    RECT {
                        left: r.left,
                        top: r.top + s(8, dpi),
                        right: r.left + s(3, dpi),
                        bottom: r.bottom - s(8, dpi),
                    },
                    card.color,
                );
            }

            // Mini-sparkline à esquerda
            let spark_w = s(54, dpi);
            let spark_h = s(40, dpi).min(card_h - s(12, dpi)).max(s(22, dpi));
            let spark_x = r.left + s(10, dpi);
            let spark_y = r.top + (card_h - spark_h) / 2;
            let mut mini = Canvas32::new(spark_w, spark_h, colors::BG_BASE);
            let mut series_vec = vec![GraphSeries {
                values: &card.hist,
                color: card.color,
                fill_alpha: 0.26,
            }];
            if let Some((ref h2, c2)) = card.hist2 {
                series_vec.push(GraphSeries {
                    values: h2,
                    color: c2,
                    fill_alpha: 0.18,
                });
            }
            mini.render_graph(
                &series_vec,
                &GraphOptions {
                    grid_color: colors::BORDER,
                    border_color: colors::BORDER,
                    max_value: card.max_v,
                    show_grid: false,
                    line_thickness: 1.4 * dpi_scale,
                },
            );
            mini.blit_to_dc(dc, spark_x, spark_y);

            // Textos do card à direita (proporcionais a `card_h`)
            let tx = spark_x + spark_w + s(10, dpi);
            let tr = r.right - s(8, dpi);
            let inner_top = r.top + s(5, dpi);
            let inner_h = (card_h - s(10, dpi)).max(s(30, dpi));
            let row1_b = inner_top + inner_h / 3;
            let row2_b = inner_top + (inner_h * 2) / 3;

            draw_text(
                dc,
                card.title,
                RECT {
                    left: tx,
                    top: inner_top,
                    right: tr,
                    bottom: row1_b,
                },
                self.theme.font_ui_bold,
                colors::TEXT_PRIMARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            draw_text(
                dc,
                &card.val,
                RECT {
                    left: tx,
                    top: row1_b,
                    right: tr,
                    bottom: row2_b,
                },
                self.theme.font_ui_med,
                card.color,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            draw_text(
                dc,
                &card.sub,
                RECT {
                    left: tx,
                    top: row2_b,
                    right: tr,
                    bottom: r.bottom - s(4, dpi),
                },
                self.theme.font_small,
                colors::TEXT_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        // Painel de detalhe sem clonar SystemSnapshot
        self.paint_performance_detail(dc, detail, snap);
    }

    fn paint_performance_detail(&self, dc: HDC, area: RECT, snap: &SystemSnapshot) {
        let dpi = self.dpi;
        let dpi_scale = dpi as f32 / 96.0;
        let pad = s(20, dpi);
        let left = area.left + pad;
        let right = area.right - pad;
        let top = area.top + s(14, dpi);
        let avail_w = right - left;
        if avail_w < s(60, dpi) || area.bottom - top < s(80, dpi) {
            return;
        }

        let (title, hardware, scale_label, legend) = match self.active_perf {
            PerfMetric::Cpu => ("CPU", snap.cpu_name.clone(), "100%".to_string(), None),
            PerfMetric::Memory => (
                "Memória",
                format!("{} RAM física", fmt_bytes(snap.mem_total)),
                "100%".to_string(),
                None,
            ),
            PerfMetric::Disk => {
                let max_mb = snap
                    .disk_read_history
                    .max_value(1.0)
                    .max(snap.disk_write_history.max_value(1.0));
                let ceil = nice_scale(max_mb);
                let vol_txt = if snap.volumes.len() == 1 {
                    "1 volume montado".to_string()
                } else {
                    format!("{} volumes montados", snap.volumes.len())
                };
                (
                    "Disco",
                    vol_txt,
                    fmt_disk_scale(ceil),
                    Some(("Leitura", colors::ACCENT_DISK, "Escrita", colors::ACCENT_DISK_WRITE)),
                )
            }
            PerfMetric::Gpu => ("GPU", snap.gpu_name.clone(), "100%".to_string(), None),
            PerfMetric::Network => {
                let max_mbps = snap
                    .net_rx_history
                    .max_value(1.0)
                    .max(snap.net_tx_history.max_value(1.0));
                let ceil = nice_scale(max_mbps);
                (
                    "Rede",
                    snap.net_adapter_name.clone(),
                    fmt_net_scale(ceil),
                    Some(("Download", colors::ACCENT_NET_RX, "Upload", colors::ACCENT_NET_TX)),
                )
            }
        };

        // Cabeçalho do painel (sem sobreposição entre título e hardware)
        let title_w = s(128, dpi).min(avail_w / 3);
        draw_text(
            dc,
            title,
            RECT {
                left,
                top,
                right: left + title_w,
                bottom: top + s(28, dpi),
            },
            self.theme.font_title,
            colors::TEXT_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        draw_text(
            dc,
            &hardware,
            RECT {
                left: left + title_w + s(8, dpi),
                top: top + s(4, dpi),
                right,
                bottom: top + s(28, dpi),
            },
            self.theme.font_ui,
            colors::TEXT_SECONDARY,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        // Linha de subtítulo / legenda + escala acima do gráfico
        let sub_top = top + s(30, dpi);
        let sub_h = s(18, dpi);
        let scale_left = (right - s(100, dpi)).max(left + avail_w / 2);
        let legend_limit = scale_left - s(8, dpi);

        if let Some((l1, c1, l2, c2)) = legend {
            let mut lx = left;
            fill_rect_color(
                dc,
                RECT {
                    left: lx,
                    top: sub_top + s(5, dpi),
                    right: lx + s(8, dpi),
                    bottom: sub_top + s(13, dpi),
                },
                c1,
            );
            lx += s(12, dpi);
            let l1_r = (lx + s(72, dpi)).min(legend_limit);
            draw_text(
                dc,
                l1,
                RECT {
                    left: lx,
                    top: sub_top,
                    right: l1_r,
                    bottom: sub_top + sub_h,
                },
                self.theme.font_small,
                colors::TEXT_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            lx = l1_r + s(10, dpi);
            if lx + s(24, dpi) < legend_limit {
                fill_rect_color(
                    dc,
                    RECT {
                        left: lx,
                        top: sub_top + s(5, dpi),
                        right: lx + s(8, dpi),
                        bottom: sub_top + s(13, dpi),
                    },
                    c2,
                );
                lx += s(12, dpi);
                draw_text(
                    dc,
                    l2,
                    RECT {
                        left: lx,
                        top: sub_top,
                        right: legend_limit,
                        bottom: sub_top + sub_h,
                    },
                    self.theme.font_small,
                    colors::TEXT_SECONDARY,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            }
        } else {
            draw_text(
                dc,
                "% de utilização",
                RECT {
                    left,
                    top: sub_top,
                    right: legend_limit,
                    bottom: sub_top + sub_h,
                },
                self.theme.font_small,
                colors::TEXT_MUTED,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
        draw_text(
            dc,
            &scale_label,
            RECT {
                left: scale_left,
                top: sub_top,
                right,
                bottom: sub_top + sub_h,
            },
            self.theme.font_small,
            colors::TEXT_MUTED,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        // Monta estatísticas antes de calcular altura do gráfico para garantir que todos os cards caibam
        let stats: Vec<(&str, String, bool)> = match self.active_perf {
            PerfMetric::Cpu => vec![
                ("Utilização", fmt_percent(snap.cpu_percent), false),
                ("Velocidade", fmt_mhz(snap.cpu_current_mhz), false),
                (
                    "Núcleos",
                    format!("{} físicos · {} lógicos", snap.physical_cores, snap.logical_cores),
                    false,
                ),
                ("Processos", fmt_count(snap.process_count), false),
                ("Threads", fmt_count(snap.thread_count), false),
                ("Handles", fmt_count(snap.handle_count), false),
                ("Tempo de atividade", fmt_uptime(snap.uptime_secs), false),
            ],
            PerfMetric::Memory => vec![
                (
                    "Em uso",
                    format!("{} ({})", fmt_bytes(snap.mem_used), fmt_percent(snap.mem_percent)),
                    false,
                ),
                ("Disponível", fmt_bytes(snap.mem_avail), false),
                (
                    "Confirmada",
                    format!(
                        "{} / {}",
                        fmt_bytes(snap.mem_commit_used),
                        fmt_bytes(snap.mem_commit_limit)
                    ),
                    false,
                ),
                ("Em cache", fmt_bytes(snap.mem_cached), false),
                ("Pool paginado", fmt_bytes(snap.mem_paged_pool), false),
                ("Pool não paginado", fmt_bytes(snap.mem_nonpaged_pool), false),
            ],
            PerfMetric::Disk => vec![
                ("Tempo ativo", fmt_percent(snap.disk_active_percent), false),
                ("Taxa de leitura", fmt_bytes_per_sec(snap.disk_read_bps), false),
                ("Taxa de escrita", fmt_bytes_per_sec(snap.disk_write_bps), false),
            ],
            PerfMetric::Gpu => vec![
                (
                    "Utilização",
                    if snap.gpu_available {
                        fmt_percent(snap.gpu_percent)
                    } else {
                        "Indisponível".to_string()
                    },
                    false,
                ),
                ("Clock GPU", fmt_gpu_clock(snap.gpu_core_mhz), false),
                ("Clock memória", fmt_gpu_clock(snap.gpu_mem_mhz), false),
                (
                    "VRAM dedicada",
                    if snap.gpu_vram_total > 0 {
                        format!(
                            "{} / {}",
                            fmt_bytes(snap.gpu_vram_used),
                            fmt_bytes(snap.gpu_vram_total)
                        )
                    } else {
                        "—".to_string()
                    },
                    false,
                ),
                (
                    "Memória compartilhada",
                    if snap.gpu_shared_total > 0 {
                        format!(
                            "{} / {}",
                            fmt_bytes(snap.gpu_shared_used),
                            fmt_bytes(snap.gpu_shared_total)
                        )
                    } else {
                        "—".to_string()
                    },
                    false,
                ),
                ("Temperatura", fmt_temp_c(snap.gpu_temp_c), false),
            ],
            PerfMetric::Network => vec![
                ("Download", fmt_net_bps(snap.net_rx_bps), false),
                ("Upload", fmt_net_bps(snap.net_tx_bps), false),
                ("Velocidade do link", fmt_link_speed(snap.net_link_speed), false),
                ("Adaptador", snap.net_adapter_name.clone(), true),
            ],
        };

        let cols = if avail_w >= s(540, dpi) { 3 } else { 2 };
        let cell_gap = s(8, dpi);
        let cell_h = s(52, dpi);
        let stat_rows = (stats.len() as i32 + cols - 1) / cols;
        let show_cores =
            self.active_perf == PerfMetric::Cpu && !snap.per_core_percent.is_empty();
        let core_rows = if snap.per_core_percent.len() > 32 {
            ((snap.per_core_percent.len() as i32) + 15) / 16
        } else if snap.per_core_percent.len() > 16 {
            2
        } else {
            1
        }
        .min(4);
        let cores_h = if show_cores {
            s(24, dpi) * core_rows + s(16, dpi)
        } else {
            0
        };
        let cores_block_h = if show_cores { cores_h + s(10, dpi) } else { 0 };
        let stats_block_h = stat_rows * cell_h + (stat_rows - 1).max(0) * cell_gap;
        let vols_block_h = if self.active_perf == PerfMetric::Disk && !snap.volumes.is_empty() {
            let shown_vols = snap.volumes.len().min(3) as i32;
            s(12, dpi) + shown_vols * (s(32, dpi) + s(6, dpi))
        } else {
            0
        };

        let graph_top = sub_top + sub_h + s(4, dpi);
        let axis_block_h = s(22, dpi);
        let total_below_graph = axis_block_h + cores_block_h + stats_block_h + vols_block_h + s(12, dpi);
        let avail_total_h = (area.bottom - graph_top).max(s(80, dpi));
        let ideal_graph_h = (avail_total_h - total_below_graph).min(s(240, dpi));
        let graph_h = ideal_graph_h.clamp(s(96, dpi), s(240, dpi)).min((avail_total_h - s(36, dpi)).max(s(40, dpi)));

        let mut canvas = Canvas32::new(avail_w, graph_h, colors::BG_SURFACE);
        match self.active_perf {
            PerfMetric::Cpu => {
                let v = snap.cpu_history.as_vec();
                canvas.render_graph(
                    &[GraphSeries {
                        values: &v,
                        color: colors::ACCENT_CPU,
                        fill_alpha: 0.26,
                    }],
                    &GraphOptions {
                        grid_color: colors::BORDER,
                        border_color: colors::BORDER_STRONG,
                        max_value: 100.0,
                        show_grid: true,
                        line_thickness: 2.0 * dpi_scale,
                    },
                );
            }
            PerfMetric::Memory => {
                let v = snap.mem_history.as_vec();
                canvas.render_graph(
                    &[GraphSeries {
                        values: &v,
                        color: colors::ACCENT_RAM,
                        fill_alpha: 0.26,
                    }],
                    &GraphOptions {
                        grid_color: colors::BORDER,
                        border_color: colors::BORDER_STRONG,
                        max_value: 100.0,
                        show_grid: true,
                        line_thickness: 2.0 * dpi_scale,
                    },
                );
            }
            PerfMetric::Disk => {
                let r = snap.disk_read_history.as_vec();
                let w = snap.disk_write_history.as_vec();
                let max_v = nice_scale(
                    snap.disk_read_history
                        .max_value(1.0)
                        .max(snap.disk_write_history.max_value(1.0)),
                );
                canvas.render_graph(
                    &[
                        GraphSeries {
                            values: &r,
                            color: colors::ACCENT_DISK,
                            fill_alpha: 0.22,
                        },
                        GraphSeries {
                            values: &w,
                            color: colors::ACCENT_DISK_WRITE,
                            fill_alpha: 0.16,
                        },
                    ],
                    &GraphOptions {
                        grid_color: colors::BORDER,
                        border_color: colors::BORDER_STRONG,
                        max_value: max_v,
                        show_grid: true,
                        line_thickness: 1.9 * dpi_scale,
                    },
                );
            }
            PerfMetric::Gpu => {
                let v = snap.gpu_history.as_vec();
                canvas.render_graph(
                    &[GraphSeries {
                        values: &v,
                        color: colors::ACCENT_GPU,
                        fill_alpha: 0.26,
                    }],
                    &GraphOptions {
                        grid_color: colors::BORDER,
                        border_color: colors::BORDER_STRONG,
                        max_value: 100.0,
                        show_grid: true,
                        line_thickness: 2.0 * dpi_scale,
                    },
                );
            }
            PerfMetric::Network => {
                let rx = snap.net_rx_history.as_vec();
                let tx = snap.net_tx_history.as_vec();
                let max_v = nice_scale(
                    snap.net_rx_history
                        .max_value(1.0)
                        .max(snap.net_tx_history.max_value(1.0)),
                );
                canvas.render_graph(
                    &[
                        GraphSeries {
                            values: &rx,
                            color: colors::ACCENT_NET_RX,
                            fill_alpha: 0.22,
                        },
                        GraphSeries {
                            values: &tx,
                            color: colors::ACCENT_NET_TX,
                            fill_alpha: 0.16,
                        },
                    ],
                    &GraphOptions {
                        grid_color: colors::BORDER,
                        border_color: colors::BORDER_STRONG,
                        max_value: max_v,
                        show_grid: true,
                        line_thickness: 1.9 * dpi_scale,
                    },
                );
            }
        }
        canvas.blit_to_dc(dc, left, graph_top);

        // Eixo de tempo
        let axis_top = graph_top + graph_h + s(3, dpi);
        draw_text(
            dc,
            "60 segundos",
            RECT {
                left,
                top: axis_top,
                right: left + s(120, dpi),
                bottom: axis_top + s(16, dpi),
            },
            self.theme.font_small,
            colors::TEXT_MUTED,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        draw_text(
            dc,
            "0",
            RECT {
                left: right - s(40, dpi),
                top: axis_top,
                right,
                bottom: axis_top + s(16, dpi),
            },
            self.theme.font_small,
            colors::TEXT_MUTED,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
        );

        let mut stats_top = axis_top + s(20, dpi);

        // Mini-barras por núcleo lógico na aba CPU (suporta qualquer contagem, em múltiplas linhas se necessário)
        if show_cores && stats_top + cores_h < area.bottom - s(12, dpi) {
            let box_r = RECT {
                left,
                top: stats_top,
                right,
                bottom: stats_top + cores_h,
            };
            draw_rounded_box(dc, box_r, s(8, dpi), colors::BG_SURFACE, colors::BORDER);
            draw_text(
                dc,
                "Núcleos",
                RECT {
                    left: box_r.left + s(10, dpi),
                    top: box_r.top,
                    right: box_r.left + s(68, dpi),
                    bottom: box_r.bottom,
                },
                self.theme.font_small,
                colors::TEXT_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            let bars_left = box_r.left + s(70, dpi);
            let bars_right = box_r.right - s(10, dpi);
            let span_w = (bars_right - bars_left).max(1);
            let n_total = snap.per_core_percent.len();
            let per_row = n_total.div_ceil(core_rows as usize);
            let row_gap = s(4, dpi);
            let bar_gap = if per_row > 16 { s(2, dpi) } else { s(4, dpi) };
            let inner_top = box_r.top + s(8, dpi);
            let inner_h = (box_r.bottom - s(8, dpi) - inner_top).max(s(8, dpi));
            let single_row_h = ((inner_h - row_gap * (core_rows - 1)) / core_rows).max(s(6, dpi));

            for (i, &pct) in snap.per_core_percent.iter().enumerate() {
                let r_idx = (i / per_row) as i32;
                let c_idx = (i % per_row) as i32;
                let items_in_row = per_row.min(n_total - (r_idx as usize) * per_row) as i32;
                let bx0 = bars_left + (c_idx * span_w) / items_in_row;
                let bx1 = (bars_left + ((c_idx + 1) * span_w) / items_in_row - bar_gap)
                    .max(bx0 + s(2, dpi))
                    .min(bars_right);
                let by0 = inner_top + r_idx * (single_row_h + row_gap);
                let by1 = (by0 + single_row_h).min(box_r.bottom - s(6, dpi));

                fill_rect_color(
                    dc,
                    RECT {
                        left: bx0,
                        top: by0,
                        right: bx1,
                        bottom: by1,
                    },
                    colors::BG_ELEVATED,
                );
                let bar_h = (by1 - by0).max(1);
                let fill_h = ((pct.clamp(0.0, 100.0) / 100.0) * bar_h as f32).round() as i32;
                if fill_h > 0 {
                    fill_rect_color(
                        dc,
                        RECT {
                            left: bx0,
                            top: by1 - fill_h,
                            right: bx1,
                            bottom: by1,
                        },
                        colors::ACCENT_CPU,
                    );
                }
            }
            stats_top += cores_h + s(10, dpi);
        }

        // Grade de estatísticas detalhadas
        let cell_w = (avail_w - cell_gap * (cols - 1)) / cols;
        let mut drawn_rows = 0i32;

        for (i, (label, val, span_wide)) in stats.iter().enumerate() {
            let col = (i as i32) % cols;
            let row = (i as i32) / cols;
            let cx = left + col * (cell_w + cell_gap);
            let cy = stats_top + row * (cell_h + cell_gap);
            if cy + cell_h > area.bottom - s(4, dpi) {
                break;
            }
            drawn_rows = drawn_rows.max(row + 1);
            let card_right = if *span_wide && col == 0 {
                right
            } else {
                cx + cell_w
            };
            let r = RECT {
                left: cx,
                top: cy,
                right: card_right,
                bottom: cy + cell_h,
            };
            draw_rounded_box(dc, r, s(8, dpi), colors::BG_SURFACE, colors::BORDER);
            draw_text(
                dc,
                label,
                RECT {
                    left: r.left + s(12, dpi),
                    top: r.top + s(7, dpi),
                    right: r.right - s(10, dpi),
                    bottom: r.top + s(23, dpi),
                },
                self.theme.font_small,
                colors::TEXT_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            draw_text(
                dc,
                val,
                RECT {
                    left: r.left + s(12, dpi),
                    top: r.top + s(23, dpi),
                    right: r.right - s(10, dpi),
                    bottom: r.bottom - s(6, dpi),
                },
                self.theme.font_ui_bold,
                colors::TEXT_PRIMARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        // Lista de volumes com barra de uso na aba Disco (usa `drawn_rows` real, nunca sobrepõe!)
        if self.active_perf == PerfMetric::Disk && !snap.volumes.is_empty() {
            let used_rows = drawn_rows.max(1);
            let vol_top =
                stats_top + used_rows * cell_h + (used_rows - 1) * cell_gap + s(12, dpi);
            let vol_h = s(32, dpi);
            for (idx, vol) in snap.volumes.iter().enumerate() {
                let vy = vol_top + (idx as i32) * (vol_h + s(6, dpi));
                if vy + vol_h > area.bottom - s(6, dpi) {
                    break;
                }
                let r = RECT {
                    left,
                    top: vy,
                    right,
                    bottom: vy + vol_h,
                };
                draw_rounded_box(dc, r, s(6, dpi), colors::BG_SURFACE, colors::BORDER);
                let pct = if vol.total_bytes > 0 {
                    (vol.used_bytes as f64 / vol.total_bytes as f64) as f32
                } else {
                    0.0
                };
                draw_text(
                    dc,
                    &vol.label,
                    RECT {
                        left: r.left + s(12, dpi),
                        top: r.top,
                        right: r.left + s(56, dpi),
                        bottom: r.bottom,
                    },
                    self.theme.font_ui_bold,
                    colors::TEXT_PRIMARY,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );

                let bar_l = r.left + s(60, dpi);
                let bar_r = r.right - s(160, dpi);
                if bar_r > bar_l + s(40, dpi) {
                    let bar_y = r.top + (vol_h - s(8, dpi)) / 2;
                    let bar_bg = RECT {
                        left: bar_l,
                        top: bar_y,
                        right: bar_r,
                        bottom: bar_y + s(8, dpi),
                    };
                    fill_rect_color(dc, bar_bg, colors::BG_ELEVATED);
                    let fill_w = ((bar_r - bar_l) as f32 * pct.clamp(0.0, 1.0)).round() as i32;
                    let bar_color = if pct >= 0.90 {
                        colors::DANGER
                    } else if pct >= 0.75 {
                        colors::WARNING
                    } else {
                        colors::ACCENT_DISK
                    };
                    fill_rect_color(
                        dc,
                        RECT {
                            left: bar_l,
                            top: bar_y,
                            right: bar_l + fill_w,
                            bottom: bar_y + s(8, dpi),
                        },
                        bar_color,
                    );
                }

                let cap_str = format!(
                    "{} / {}",
                    fmt_bytes(vol.used_bytes),
                    fmt_bytes(vol.total_bytes)
                );
                draw_text(
                    dc,
                    &cap_str,
                    RECT {
                        left: r.right - s(152, dpi),
                        top: r.top,
                        right: r.right - s(12, dpi),
                        bottom: r.bottom,
                    },
                    self.theme.font_small,
                    colors::TEXT_SECONDARY,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            }
        }
    }

    fn paint_footer(&self, dc: HDC, area: RECT) {
        let dpi = self.dpi;
        fill_rect_color(dc, area, colors::BG_SURFACE);
        draw_hline(dc, area.left, area.right, area.top, colors::BORDER);

        let hint_w = s(258, dpi).min((area.right - area.left) / 2);
        let split_x = (area.right - hint_w).max(area.left + s(120, dpi));

        let left_rect = RECT {
            left: area.left + s(14, dpi),
            top: area.top,
            right: split_x - s(8, dpi),
            bottom: area.bottom,
        };

        if let Some(ref msg) = self.status_msg {
            let color = match msg.tone {
                StatusTone::Normal => colors::TEXT_PRIMARY,
                StatusTone::Success => colors::SUCCESS,
                StatusTone::Error => colors::DANGER,
            };
            draw_text(
                dc,
                &msg.text,
                left_rect,
                self.theme.font_small,
                color,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        } else {
            let snap = self.collector.snapshot();
            let info = format!(
                "Processos: {}  ·  Threads: {}  ·  Handles: {}  ·  Ativo: {}",
                fmt_count(snap.process_count),
                fmt_count(snap.thread_count),
                fmt_count(snap.handle_count),
                fmt_uptime(snap.uptime_secs)
            );
            draw_text(
                dc,
                &info,
                left_rect,
                self.theme.font_small,
                colors::TEXT_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        let hint = if self.active_tab == Tab::Processes {
            "Ctrl+F buscar · Del encerrar · F5 atualizar"
        } else {
            "Ctrl+1/2 abas · Espaço pausar · F5 atualizar"
        };
        draw_text(
            dc,
            hint,
            RECT {
                left: split_x,
                top: area.top,
                right: area.right - s(14, dpi),
                bottom: area.bottom,
            },
            self.theme.font_small,
            colors::TEXT_MUTED,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }
}

fn compute_table_columns(table_left: i32, table_right: i32, dpi: u32) -> [i32; 7] {
    let total_w = (table_right - table_left).max(s(240, dpi));
    let mut w_pid = s(74, dpi);
    let mut w_cpu = s(92, dpi);
    let mut w_mem = s(114, dpi);
    let mut w_disk = s(104, dpi);
    let mut w_threads = s(76, dpi);
    let fixed = w_pid + w_cpu + w_mem + w_disk + w_threads;
    let min_name = s(160, dpi);

    let w_name = if total_w >= fixed + min_name {
        total_w - fixed
    } else {
        // Encolhe proporcionalmente quando a janela está estreita para não esconder `Threads`
        let scale = total_w as f64 / (fixed + min_name) as f64;
        w_pid = ((w_pid as f64 * scale).round() as i32).max(s(48, dpi));
        w_cpu = ((w_cpu as f64 * scale).round() as i32).max(s(58, dpi));
        w_mem = ((w_mem as f64 * scale).round() as i32).max(s(76, dpi));
        w_disk = ((w_disk as f64 * scale).round() as i32).max(s(72, dpi));
        w_threads = ((w_threads as f64 * scale).round() as i32).max(s(52, dpi));
        (total_w - (w_pid + w_cpu + w_mem + w_disk + w_threads)).max(s(80, dpi))
    };

    let x0 = table_left;
    let x1 = x0 + w_name;
    let x2 = x1 + w_pid;
    let x3 = x2 + w_cpu;
    let x4 = x3 + w_mem;
    let x5 = x4 + w_disk;
    let x6 = table_right.max(x5 + s(40, dpi));
    [x0, x1, x2, x3, x4, x5, x6]
}

fn prio_item(level: PriorityLevel, current: Option<PriorityLevel>, enabled: bool) -> ContextMenuItem {
    ContextMenuItem {
        label: format!("Prioridade: {}", level.label()),
        shortcut: "",
        action: Some(ContextAction::SetPriority(level)),
        danger: false,
        checked: current == Some(level),
        enabled,
    }
}

fn hit_test_context_menu(menu: &ContextMenuState, x: i32, y: i32) -> Option<usize> {
    if !pt_in(menu.rect, x, y) {
        return None;
    }
    let mut cy = menu.rect.top + menu.pad_v;
    for (idx, item) in menu.items.iter().enumerate() {
        let h = if item.action.is_some() {
            menu.item_h
        } else {
            menu.sep_h
        };
        if y >= cy && y < cy + h {
            return if item.action.is_some() && item.enabled {
                Some(idx)
            } else {
                None
            };
        }
        cy += h;
    }
    None
}

fn paint_context_menu(dc: HDC, menu: &ContextMenuState, theme: &ThemeResources, dpi: u32) {
    // Sombra sutil ao redor do menu
    let shadow = RECT {
        left: menu.rect.left + s(2, dpi),
        top: menu.rect.top + s(3, dpi),
        right: menu.rect.right + s(3, dpi),
        bottom: menu.rect.bottom + s(4, dpi),
    };
    draw_rounded_box(dc, shadow, s(8, dpi), colors::BG_BASE, colors::BG_BASE);
    draw_rounded_box(dc, menu.rect, s(8, dpi), colors::BG_POPUP, colors::BORDER_STRONG);

    let mut cy = menu.rect.top + menu.pad_v;
    let check_col_w = s(20, dpi);

    for (idx, item) in menu.items.iter().enumerate() {
        if item.action.is_none() {
            let line_y = cy + menu.sep_h / 2;
            draw_hline(
                dc,
                menu.rect.left + s(10, dpi),
                menu.rect.right - s(10, dpi),
                line_y,
                colors::BORDER,
            );
            cy += menu.sep_h;
            continue;
        }

        let r = RECT {
            left: menu.rect.left + s(4, dpi),
            top: cy,
            right: menu.rect.right - s(4, dpi),
            bottom: cy + menu.item_h,
        };
        let hovered = menu.hover_idx == Some(idx) && item.enabled;
        if hovered {
            let hover_bg = if item.danger {
                colors::DANGER_BG_HOVER
            } else {
                colors::BG_SELECTED
            };
            draw_rounded_box(dc, r, s(5, dpi), hover_bg, hover_bg);
        }

        let fg = if !item.enabled {
            colors::TEXT_MUTED
        } else if item.danger {
            if hovered {
                colors::DANGER_TEXT_HOVER
            } else {
                colors::DANGER
            }
        } else {
            colors::TEXT_PRIMARY
        };

        // Coluna fixa à esquerda para o indicador `●` (alinhamento vertical perfeito)
        if item.checked {
            draw_text_center(
                dc,
                "●",
                RECT {
                    left: r.left + s(4, dpi),
                    top: r.top,
                    right: r.left + check_col_w,
                    bottom: r.bottom,
                },
                theme.font_small,
                if item.enabled {
                    colors::ACCENT_CPU
                } else {
                    colors::TEXT_SECONDARY
                },
            );
        }

        let label_right = if item.shortcut.is_empty() {
            r.right - s(10, dpi)
        } else {
            r.right - s(76, dpi)
        };
        draw_text(
            dc,
            &item.label,
            RECT {
                left: r.left + check_col_w + s(2, dpi),
                top: r.top,
                right: label_right,
                bottom: r.bottom,
            },
            theme.font_ui,
            fg,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        if !item.shortcut.is_empty() {
            draw_text(
                dc,
                item.shortcut,
                RECT {
                    left: r.right - s(72, dpi),
                    top: r.top,
                    right: r.right - s(10, dpi),
                    bottom: r.bottom,
                },
                theme.font_small,
                if hovered && item.danger {
                    colors::DANGER_TEXT_HOVER
                } else {
                    colors::TEXT_MUTED
                },
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
            );
        }

        cy += menu.item_h;
    }
}

fn draw_tab_button(
    dc: HDC,
    rect: RECT,
    label: &str,
    active: bool,
    hover: bool,
    theme: &ThemeResources,
    dpi: u32,
) {
    let bg = if active {
        colors::BG_ELEVATED
    } else if hover {
        colors::BG_HOVER
    } else {
        colors::BG_SURFACE
    };
    let border = if active { colors::BORDER_STRONG } else { bg };
    draw_rounded_box(dc, rect, s(6, dpi), bg, border);

    draw_text_center(
        dc,
        label,
        rect,
        if active {
            theme.font_ui_bold
        } else {
            theme.font_ui
        },
        if active {
            colors::TEXT_PRIMARY
        } else {
            colors::TEXT_SECONDARY
        },
    );

    if active {
        fill_rect_color(
            dc,
            RECT {
                left: rect.left + s(16, dpi),
                top: rect.bottom - s(2, dpi),
                right: rect.right - s(16, dpi),
                bottom: rect.bottom,
            },
            colors::ACCENT_CPU,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_metric_pill(
    dc: HDC,
    rect: RECT,
    label: &str,
    value: &str,
    accent: u32,
    hover: bool,
    theme: &ThemeResources,
    dpi: u32,
) {
    let h = (rect.bottom - rect.top).max(s(16, dpi));
    let radius = (h / 4).max(s(4, dpi));
    draw_rounded_box(
        dc,
        rect,
        radius,
        if hover {
            colors::BG_HOVER
        } else {
            colors::BG_BASE
        },
        colors::BORDER,
    );
    let dot_s = s(6, dpi).max(4);
    let dot_x = rect.left + s(8, dpi);
    let dot_y = rect.top + (h - dot_s) / 2;
    fill_rect_color(
        dc,
        RECT {
            left: dot_x,
            top: dot_y,
            right: dot_x + dot_s,
            bottom: dot_y + dot_s,
        },
        accent,
    );
    let label_left = dot_x + dot_s + s(5, dpi);
    let mid_x = rect.left + ((rect.right - rect.left) * 56) / 100;
    draw_text(
        dc,
        label,
        RECT {
            left: label_left,
            top: rect.top,
            right: mid_x,
            bottom: rect.bottom,
        },
        theme.font_small,
        colors::TEXT_SECONDARY,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_text(
        dc,
        value,
        RECT {
            left: mid_x,
            top: rect.top,
            right: rect.right - s(7, dpi),
            bottom: rect.bottom,
        },
        theme.font_small,
        colors::TEXT_PRIMARY,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
    );
}

fn nice_scale(v: f32) -> f32 {
    let steps = [
        1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0,
    ];
    for &s in &steps {
        if v <= s {
            return s;
        }
    }
    (v * 1.2).ceil()
}

/// Preenchimento rápido com `DC_BRUSH` (zero alocações de `HBRUSH` por chamada).
fn fill_rect_color(dc: HDC, rect: RECT, color: COLORREF) {
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    // SAFETY: usa stock object `DC_BRUSH` sem criar nem destruir handles GDI.
    unsafe {
        let brush = GetStockObject(DC_BRUSH) as HBRUSH;
        SetDCBrushColor(dc, color);
        FillRect(dc, &raw const rect, brush);
    }
}

/// Retângulo arredondado com `DC_BRUSH`/`DC_PEN` (zero alocações GDI por chamada).
fn draw_rounded_box(dc: HDC, rect: RECT, radius: i32, fill: COLORREF, border: COLORREF) {
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    // SAFETY: seleciona stock objects DC_BRUSH/DC_PEN, desenha RoundRect e restaura originais.
    unsafe {
        let old_b = SelectObject(dc, GetStockObject(DC_BRUSH));
        let old_p = SelectObject(dc, GetStockObject(DC_PEN));
        SetDCBrushColor(dc, fill);
        SetDCPenColor(dc, border);
        RoundRect(
            dc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius,
            radius,
        );
        SelectObject(dc, old_b);
        SelectObject(dc, old_p);
    }
}

fn draw_hline(dc: HDC, x0: i32, x1: i32, y: i32, color: COLORREF) {
    // SAFETY: usa stock object DC_PEN e restaura o pen anterior.
    unsafe {
        let old = SelectObject(dc, GetStockObject(DC_PEN));
        SetDCPenColor(dc, color);
        MoveToEx(dc, x0, y, null_mut());
        LineTo(dc, x1, y);
        SelectObject(dc, old);
    }
}

fn draw_vline(dc: HDC, x: i32, y0: i32, y1: i32, color: COLORREF) {
    // SAFETY: usa stock object DC_PEN e restaura o pen anterior.
    unsafe {
        let old = SelectObject(dc, GetStockObject(DC_PEN));
        SetDCPenColor(dc, color);
        MoveToEx(dc, x, y0, null_mut());
        LineTo(dc, x, y1);
        SelectObject(dc, old);
    }
}

fn draw_text(dc: HDC, text: &str, mut rect: RECT, font: HFONT, color: COLORREF, flags: u32) {
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: seleciona fonte, desenha texto com comprimento explícito e restaura a fonte anterior.
    unsafe {
        let old_font = SelectObject(dc, font);
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            wide.as_ptr(),
            wide.len() as i32,
            &raw mut rect,
            flags | DT_NOPREFIX,
        );
        SelectObject(dc, old_font);
    }
}

fn draw_text_center(dc: HDC, text: &str, rect: RECT, font: HFONT, color: COLORREF) {
    draw_text(
        dc,
        text,
        rect,
        font,
        color,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
}

fn measure_font_height(hwnd: HWND, font: HFONT) -> Option<i32> {
    if hwnd.is_null() || font.is_null() {
        return None;
    }
    // SAFETY: obtém DC da janela, mede `tmHeight` da fonte e libera o DC.
    unsafe {
        let dc = windows_sys::Win32::Graphics::Gdi::GetDC(hwnd);
        if dc.is_null() {
            return None;
        }
        let old = SelectObject(dc, font);
        let mut tm: TEXTMETRICW = std::mem::zeroed();
        let ok = GetTextMetricsW(dc, &raw mut tm) != 0;
        SelectObject(dc, old);
        windows_sys::Win32::Graphics::Gdi::ReleaseDC(hwnd, dc);
        ok.then_some(tm.tmHeight)
    }
}

#[inline]
fn pt_in(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

#[inline]
fn rects_intersect(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

#[inline]
fn zero_rect() -> RECT {
    RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    }
}

fn client_rect(hwnd: HWND) -> RECT {
    let mut rc = zero_rect();
    // SAFETY: `hwnd` válido.
    unsafe {
        GetClientRect(hwnd, &raw mut rc);
    }
    rc
}

fn is_key_down(vk: i32) -> bool {
    // Usa GetKeyState (sincronizado com a fila de mensagens) em vez de GetAsyncKeyState.
    // SAFETY: GetKeyState não possui pré-condições.
    unsafe { (GetKeyState(vk) as u16 & 0x8000) != 0 }
}

fn get_x_lparam(lp: LPARAM) -> i32 {
    (lp as u32 & 0xFFFF) as i16 as i32
}

fn get_y_lparam(lp: LPARAM) -> i32 {
    ((lp as u32 >> 16) & 0xFFFF) as i16 as i32
}

/// Consulta área de trabalho (`rcWork`) e DPI do monitor sob o cursor (ou monitor primário).
fn initial_monitor_work_and_dpi() -> (RECT, u32) {
    // SAFETY: consulta posição do cursor e informações do monitor correspondente.
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&raw mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);

        let mut work = RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN).max(800),
            bottom: GetSystemMetrics(SM_CYSCREEN).max(600),
        };
        if !hmon.is_null() {
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &raw mut mi) != 0 {
                work = mi.rcWork;
            }
        }

        // Tenta GetDpiForMonitor via shcore.dll (Windows 8.1+)
        let mut dpi = 0u32;
        if !hmon.is_null() {
            let shcore = to_wide("shcore.dll");
            let m = LoadLibraryW(shcore.as_ptr());
            if !m.is_null() {
                if let Some(proc) = GetProcAddress(m, c"GetDpiForMonitor".as_ptr().cast::<u8>()) {
                    type GetDpiForMonFn = unsafe extern "system" fn(
                        *mut std::ffi::c_void,
                        i32,
                        *mut u32,
                        *mut u32,
                    ) -> i32;
                    let func: GetDpiForMonFn = std::mem::transmute(proc);
                    let mut dpi_x = 0u32;
                    let mut dpi_y = 0u32;
                    if func(hmon, 0, &raw mut dpi_x, &raw mut dpi_y) == 0 && dpi_x >= 96 {
                        dpi = dpi_x;
                    }
                }
                windows_sys::Win32::Foundation::FreeLibrary(m);
            }
        }
        if dpi < 96 {
            let u32_dll = to_wide("user32.dll");
            let m = GetModuleHandleW(u32_dll.as_ptr());
            if !m.is_null()
                && let Some(proc) = GetProcAddress(m, c"GetDpiForSystem".as_ptr().cast::<u8>())
            {
                let func: unsafe extern "system" fn() -> u32 = std::mem::transmute(proc);
                dpi = func();
            }
        }
        (work, dpi.max(96))
    }
}

/// Executa operações Win32 enfileiradas em `pending_ops` FORA do empréstimo de `RefCell<AppState>`.
fn drain_ui_ops(cell: &RefCell<AppState>) {
    loop {
        let ops = {
            let Ok(mut st) = cell.try_borrow_mut() else {
                return;
            };
            if st.pending_ops.is_empty() {
                return;
            }
            std::mem::take(&mut st.pending_ops)
        };

        for op in ops {
            match op {
                UiOp::SetFocus(target) => {
                    if !target.is_null() {
                        // SAFETY: foco seguro fora de qualquer empréstimo de `AppState`.
                        unsafe {
                            SetFocus(target);
                        }
                    }
                }
                UiOp::ShowEdit { hwnd, show } => {
                    if !hwnd.is_null() {
                        // SAFETY: exibe/oculta controle filho EDIT fora do empréstimo.
                        unsafe {
                            ShowWindow(hwnd, if show { SW_SHOW } else { SW_HIDE });
                        }
                    }
                }
                UiOp::MoveEdit { hwnd, x, y, w, h } => {
                    if !hwnd.is_null() {
                        // SAFETY: reposiciona controle filho EDIT fora do empréstimo.
                        unsafe {
                            MoveWindow(hwnd, x, y, w, h, 1);
                        }
                    }
                }
                UiOp::ClearEditText(hwnd) => {
                    if !hwnd.is_null() {
                        let empty = to_wide("");
                        // SAFETY: limpa texto do EDIT (pode disparar EN_CHANGE sincronamente).
                        unsafe {
                            SetWindowTextW(hwnd, empty.as_ptr());
                        }
                    }
                }
                UiOp::FocusAndSelectEdit(hwnd) => {
                    if !hwnd.is_null() {
                        // SAFETY: exibe, foca e seleciona todo o texto do campo de busca.
                        unsafe {
                            ShowWindow(hwnd, SW_SHOW);
                            SetFocus(hwnd);
                            SendMessageW(hwnd, EM_SETSEL, 0, -1);
                        }
                    }
                }
                UiOp::SelectAllEdit(hwnd) => {
                    if !hwnd.is_null() {
                        // SAFETY: seleciona todo o texto do EDIT.
                        unsafe {
                            SendMessageW(hwnd, EM_SETSEL, 0, -1);
                        }
                    }
                }
                UiOp::ReleaseCapture => {
                    // SAFETY: libera captura de mouse (dispara WM_CAPTURECHANGED fora do empréstimo).
                    unsafe {
                        ReleaseCapture();
                    }
                }
                UiOp::RelaunchAdmin(hwnd) => match relaunch_as_admin(hwnd) {
                    ElevationResult::Launched => {
                        // SAFETY: encerra esta instância limpa via WM_CLOSE assíncrono.
                        unsafe {
                            PostMessageW(hwnd, WM_CLOSE, 0, 0);
                        }
                    }
                    ElevationResult::Cancelled => {
                        if let Ok(mut st) = cell.try_borrow_mut() {
                            st.set_status("Elevação cancelada pelo usuário.", StatusTone::Normal);
                            st.invalidate();
                        }
                    }
                    ElevationResult::Failed(msg) => {
                        if let Ok(mut st) = cell.try_borrow_mut() {
                            st.set_status(msg, StatusTone::Error);
                            st.invalidate();
                        }
                    }
                },
                UiOp::OpenLocation { hwnd, name, path } => {
                    let res = open_file_location(hwnd, &path);
                    if let Ok(mut st) = cell.try_borrow_mut() {
                        match res {
                            Ok(()) => st.set_status(
                                format!("Local de {name} aberto."),
                                StatusTone::Normal,
                            ),
                            Err(e) => st.set_status(e, StatusTone::Error),
                        }
                        st.invalidate();
                    }
                }
                UiOp::ConfirmAndEndTree {
                    hwnd,
                    pid,
                    creation_time,
                    name,
                } => {
                    let title = to_wide("WinTask - Confirmar encerramento");
                    let body = to_wide(&format!(
                        "Deseja encerrar a árvore de processos de \"{name}\" (PID {pid}) e todos os seus processos filhos?\n\nDados não salvos nesses processos serão perdidos."
                    ));
                    // SAFETY: diálogo modal executado fora do empréstimo de `AppState`.
                    let choice = unsafe {
                        MessageBoxW(
                            hwnd,
                            body.as_ptr(),
                            title.as_ptr(),
                            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                        )
                    };
                    if choice == IDYES
                        && let Ok(mut st) = cell.try_borrow_mut()
                    {
                        st.execute_end_tree_confirmed(pid, creation_time, &name);
                    }
                }
            }
        }
    }
}

/// Traz para frente uma instância já aberta do WinTask, se existir.
fn focus_existing_window(class_name: &[u16]) -> bool {
    // SAFETY: `class_name` é UTF-16 terminado em NUL.
    let existing = unsafe { FindWindowW(class_name.as_ptr(), null()) };
    if existing.is_null() {
        return false;
    }
    // SAFETY: `existing` é um HWND retornado por FindWindowW.
    unsafe {
        if IsIconic(existing) != 0 {
            ShowWindow(existing, SW_RESTORE);
        } else {
            ShowWindow(existing, SW_SHOW);
        }
        SetForegroundWindow(existing);
    }
    true
}

/// Carrega o ícone embutido no executável (recurso ID `1`) na resolução ideal do sistema.
fn load_app_icon(hinstance: HINSTANCE, small: bool) -> HICON {
    const APP_ICON_RESOURCE_ID: usize = 1;
    // SAFETY: GetSystemMetrics e LoadImageW com LR_SHARED são seguras; o handle compartilhado
    // é gerenciado pelo Windows durante a vida do processo.
    unsafe {
        let cx = GetSystemMetrics(if small { SM_CXSMICON } else { SM_CXICON });
        let cy = GetSystemMetrics(if small { SM_CYSMICON } else { SM_CYICON });
        LoadImageW(
            hinstance,
            APP_ICON_RESOURCE_ID as *const u16,
            IMAGE_ICON,
            cx,
            cy,
            LR_DEFAULTCOLOR | LR_SHARED,
        ) as HICON
    }
}

/// Abre e executa a janela principal do WinTask até o encerramento.
pub fn run(allow_existing_focus: bool) -> Result<(), String> {
    // SAFETY: GetModuleHandleW(null) retorna o HINSTANCE do próprio executável.
    let hinstance: HINSTANCE = unsafe { GetModuleHandleW(null()) };
    let class_name = to_wide("WinTaskMainWindow");
    if allow_existing_focus && focus_existing_window(&class_name) {
        return Ok(());
    }
    let window_title = to_wide("WinTask");

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: load_app_icon(hinstance, false),
        hCursor: unsafe {
            // SAFETY: carrega cursor padrão.
            LoadCursorW(null_mut(), IDC_ARROW)
        },
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: load_app_icon(hinstance, true),
    };

    // SAFETY: `wc` está completamente inicializado e `class_name` permanece vivo.
    if unsafe { RegisterClassExW(&raw const wc) } == 0 {
        return Err("Falha ao registrar classe da janela WinTask.".to_string());
    }

    // Escala tamanho inicial pelo DPI do monitor alvo e centraliza dentro de `rcWork`
    let (work, init_dpi) = initial_monitor_work_and_dpi();
    let work_w = (work.right - work.left).max(s(MIN_WIN_W, init_dpi));
    let work_h = (work.bottom - work.top).max(s(MIN_WIN_H, init_dpi));
    let init_w = s(1040, init_dpi).min((work_w - s(24, init_dpi)).max(s(MIN_WIN_W, init_dpi)));
    let init_h = s(680, init_dpi).min((work_h - s(24, init_dpi)).max(s(MIN_WIN_H, init_dpi)));
    let x = work.left + ((work_w - init_w) / 2).max(0);
    let y = work.top + ((work_h - init_h) / 2).max(0);

    // SAFETY: cria a janela principal; o estado é alocado em WM_CREATE e liberado em WM_DESTROY.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x,
            y,
            init_w,
            init_h,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err("Falha ao criar janela principal do WinTask.".to_string());
    }

    // SAFETY: exibe e inicia o loop de mensagens padrão Win32.
    unsafe {
        ShowWindow(hwnd, SW_SHOWNORMAL);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&raw mut msg, null_mut(), 0, 0) > 0 {
            let mut handled = false;
            if msg.message == WM_KEYDOWN {
                let cell_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<AppState>;
                if !cell_ptr.is_null() {
                    let cell = &*cell_ptr;
                    let belongs = cell
                        .try_borrow()
                        .is_ok_and(|st| msg.hwnd == hwnd || msg.hwnd == st.search_hwnd);
                    if belongs {
                        if let Ok(mut st) = cell.try_borrow_mut() {
                            handled = st.handle_keydown(msg.wParam as u16);
                        }
                        drain_ui_ops(cell);
                    }
                }
            }
            if !handled {
                TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
        }
    }

    Ok(())
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        enable_dark_titlebar(hwnd);
        // SAFETY: obtém DPI atual da janela (Windows 10 1607+).
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let mut state = AppState::new(hwnd, dpi);

        // Cria o campo de busca EDIT nativo (estilizado em dark via WM_CTLCOLOREDIT + DarkMode_Explorer)
        let edit_class = to_wide("EDIT");
        let empty = to_wide("");
        // SAFETY: cria controle filho EDIT vinculado à janela principal.
        let search_hwnd = unsafe {
            let hinst = GetModuleHandleW(null());
            let edit = CreateWindowExW(
                0,
                edit_class.as_ptr(),
                empty.as_ptr(),
                WS_CHILD | (ES_AUTOHSCROLL as u32),
                0,
                0,
                100,
                20,
                hwnd,
                IDC_SEARCH_EDIT as _,
                hinst,
                null(),
            );
            if !edit.is_null() {
                enable_dark_control_theme(edit);
                SendMessageW(edit, WM_SETFONT, state.theme.font_ui as WPARAM, 1);
            }
            edit
        };
        state.search_hwnd = search_hwnd;
        state.compute_layout();

        let cell = Box::new(RefCell::new(state));
        let raw = Box::into_raw(cell);
        // SAFETY: armazena ponteiro do RefCell<AppState> em GWLP_USERDATA e inicia timer de 1s.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
            SetTimer(hwnd, TIMER_REFRESH_ID, REFRESH_INTERVAL_MS, None);
            drain_ui_ops(&*raw);
        }
        return 0;
    }

    // SAFETY: recupera RefCell<AppState> associado a `hwnd`.
    let cell_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<AppState> };
    if cell_ptr.is_null() {
        // SAFETY: encaminha mensagens antes de WM_CREATE ou após WM_DESTROY.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: `cell_ptr` permanece válido entre WM_CREATE e WM_DESTROY.
    let cell = unsafe { &*cell_ptr };

    match msg {
        WM_ERASEBKGND => 1,

        WM_GETMINMAXINFO => {
            if let Ok(st) = cell.try_borrow() {
                // SAFETY: lparam aponta para MINMAXINFO em WM_GETMINMAXINFO.
                let mmi = unsafe { &mut *(lparam as *mut MINMAXINFO) };
                mmi.ptMinTrackSize.x = s(MIN_WIN_W, st.dpi);
                mmi.ptMinTrackSize.y = s(MIN_WIN_H, st.dpi);
            }
            0
        }

        WM_SIZE => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.context_menu = None;
                st.compute_layout();
                st.queue_search_visibility();
                st.invalidate();
            }
            drain_ui_ops(cell);
            0
        }

        WM_DPICHANGED => {
            let new_dpi = ((wparam & 0xFFFF) as u32).max(96);
            // Cria novo ThemeResources, mantém o antigo vivo até WM_SETFONT trocar a fonte do EDIT!
            let (old_theme, search_hwnd, new_font) = {
                let Ok(mut st) = cell.try_borrow_mut() else {
                    return 0;
                };
                st.context_menu = None;
                st.dpi = new_dpi;
                let new_theme = ThemeResources::new(new_dpi);
                let new_font = new_theme.font_ui;
                let old_theme = std::mem::replace(&mut st.theme, new_theme);
                (old_theme, st.search_hwnd, new_font)
            };

            if !search_hwnd.is_null() {
                // SAFETY: atualiza fonte do EDIT ANTES de dropar `old_theme` (zero UAF GDI).
                unsafe {
                    SendMessageW(search_hwnd, WM_SETFONT, new_font as WPARAM, 1);
                }
            }
            drop(old_theme);

            // SAFETY: lparam aponta para RECT sugerido pelo Windows em WM_DPICHANGED.
            let suggested = unsafe { &*(lparam as *const RECT) };
            // SAFETY: reposiciona janela fora do empréstimo de `AppState` (evita reentrância de WM_SIZE).
            unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.compute_layout();
                st.queue_search_visibility();
                st.invalidate();
            }
            drain_ui_ops(cell);
            0
        }

        WM_TIMER => {
            if wparam == TIMER_REFRESH_ID {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    if !st.paused {
                        st.refresh_now();
                    } else if st
                        .status_msg
                        .as_ref()
                        .is_some_and(|m| Instant::now() >= m.expires_at)
                    {
                        st.status_msg = None;
                        st.invalidate();
                    }
                }
                drain_ui_ops(cell);
            }
            0
        }

        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            if let Ok(st) = cell.try_borrow() {
                // SAFETY: configura cores dark no EDIT de busca.
                unsafe {
                    SetTextColor(hdc, colors::TEXT_PRIMARY);
                    SetBkColor(hdc, colors::BG_INPUT);
                }
                return st.theme.brush_input as LRESULT;
            }
            // SAFETY: fallback seguro caso haja empréstimo ativo.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as isize;
            let notif = ((wparam >> 16) & 0xFFFF) as u32;
            if id == IDC_SEARCH_EDIT {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    if notif == EN_CHANGE {
                        st.sync_search_from_edit();
                    } else if notif == EN_SETFOCUS {
                        st.close_context_menu();
                        st.invalidate();
                    } else if notif == EN_KILLFOCUS {
                        st.queue_search_visibility();
                        st.invalidate();
                    }
                }
                drain_ui_ops(cell);
            }
            0
        }

        WM_SETCURSOR => {
            let hit_code = (lparam & 0xFFFF) as u32;
            if hit_code == HTCLIENT
                && let Ok(st) = cell.try_borrow()
            {
                let cursor_id = st.desired_cursor();
                // SAFETY: aplica cursor adequado sem flicker de DefWindowProcW.
                unsafe {
                    SetCursor(LoadCursorW(null_mut(), cursor_id));
                }
                return 1;
            }
            // SAFETY: preserva cursores de borda/resize via DefWindowProcW.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_MOUSEMOVE => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.handle_mouse_move(get_x_lparam(lparam), get_y_lparam(lparam));
            }
            0
        }

        WM_MOUSELEAVE => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.handle_mouse_leave();
            }
            0
        }

        WM_LBUTTONDOWN => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.handle_left_down(get_x_lparam(lparam), get_y_lparam(lparam));
            }
            drain_ui_ops(cell);
            0
        }

        WM_LBUTTONUP => {
            let mut release = false;
            if let Ok(mut st) = cell.try_borrow_mut()
                && st.dragging_scroll
            {
                st.dragging_scroll = false;
                st.invalidate();
                release = true;
            }
            if release {
                // SAFETY: libera captura fora do empréstimo (evita reentrância de WM_CAPTURECHANGED).
                unsafe {
                    ReleaseCapture();
                }
            }
            0
        }

        WM_CAPTURECHANGED | WM_CANCELMODE => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                if st.dragging_scroll {
                    st.dragging_scroll = false;
                    st.invalidate();
                }
                st.close_context_menu();
            }
            drain_ui_ops(cell);
            0
        }

        WM_LBUTTONDBLCLK => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.handle_double_click(get_x_lparam(lparam), get_y_lparam(lparam));
            }
            drain_ui_ops(cell);
            0
        }

        WM_RBUTTONDOWN => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.handle_right_down(get_x_lparam(lparam), get_y_lparam(lparam));
            }
            drain_ui_ops(cell);
            0
        }

        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16;
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.handle_wheel(delta);
            }
            drain_ui_ops(cell);
            0
        }

        WM_NCLBUTTONDOWN | WM_ENTERSIZEMOVE => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.close_context_menu();
            }
            drain_ui_ops(cell);
            // SAFETY: mantém comportamento padrão de arraste/barra de título.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_ACTIVATE => {
            if (wparam & 0xFFFF) as u32 == WA_INACTIVE {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    st.close_context_menu();
                }
                drain_ui_ops(cell);
            }
            // SAFETY: encaminha WM_ACTIVATE ao DefWindowProcW.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_KILLFOCUS => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.close_context_menu();
            }
            drain_ui_ops(cell);
            0
        }

        WM_CHAR => 0,

        WM_PAINT => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.paint();
            }
            0
        }

        WM_DESTROY => {
            // Desvincula a fonte do controle filho EDIT antes de destruir ThemeResources!
            let search_hwnd = cell
                .try_borrow()
                .map(|st| st.search_hwnd)
                .unwrap_or(null_mut());
            // SAFETY: para timer, desvincula fonte do EDIT, limpa GWLP_USERDATA, libera estado e sai.
            unsafe {
                KillTimer(hwnd, TIMER_REFRESH_ID);
                if !search_hwnd.is_null() {
                    SendMessageW(search_hwnd, WM_SETFONT, 0, 0);
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(cell_ptr));
                PostQuitMessage(0);
            }
            0
        }

        _ => {
            // SAFETY: encaminha demais mensagens ao DefWindowProcW.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
