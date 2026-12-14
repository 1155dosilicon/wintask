//! Paleta de tema escuro, fontes DPI-aware e utilitários DWM/UxTheme para Windows 10/11.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{HMODULE, HWND};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DEFAULT_PITCH, DeleteObject, FF_DONTCARE, FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD, HBRUSH, HFONT,
    OUT_DEFAULT_PRECIS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
};

fn uxtheme_module() -> HMODULE {
    static UXTHEME: OnceLock<usize> = OnceLock::new();
    let addr = *UXTHEME.get_or_init(|| {
        let dll = to_wide("uxtheme.dll");
        // SAFETY: obtém ou carrega uxtheme.dll uma única vez para a vida do processo.
        unsafe {
            let mut m = GetModuleHandleW(dll.as_ptr());
            if m.is_null() {
                m = LoadLibraryW(dll.as_ptr());
            }
            m as usize
        }
    });
    addr as HMODULE
}

use crate::format::to_wide;

/// Constrói um `COLORREF` (`0x00BBGGRR`) a partir de componentes RGB.
#[inline]
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

/// Paleta dark minimalista com contraste WCAG AA.
pub mod colors {
    use super::rgb;

    pub const BG_BASE: u32 = rgb(0x11, 0x13, 0x18);
    pub const BG_SURFACE: u32 = rgb(0x17, 0x1A, 0x22);
    pub const BG_ELEVATED: u32 = rgb(0x1E, 0x23, 0x2E);
    pub const BG_HOVER: u32 = rgb(0x23, 0x29, 0x36);
    pub const BG_SELECTED: u32 = rgb(0x24, 0x34, 0x4D);
    pub const BG_STRIPE: u32 = rgb(0x14, 0x17, 0x1E);
    pub const BG_INPUT: u32 = rgb(0x18, 0x1C, 0x25);
    pub const BG_POPUP: u32 = rgb(0x1B, 0x20, 0x2B);

    pub const BORDER: u32 = rgb(0x28, 0x2F, 0x3D);
    pub const BORDER_STRONG: u32 = rgb(0x36, 0x40, 0x54);
    pub const BORDER_FOCUS: u32 = rgb(0x4E, 0xA1, 0xFF);

    pub const TEXT_PRIMARY: u32 = rgb(0xE8, 0xEC, 0xF4);
    pub const TEXT_SECONDARY: u32 = rgb(0x9C, 0xA8, 0xBF);
    pub const TEXT_MUTED: u32 = rgb(0x82, 0x8F, 0xA8);

    pub const ACCENT_CPU: u32 = rgb(0x4E, 0xA1, 0xFF);
    pub const ACCENT_RAM: u32 = rgb(0xA7, 0x8B, 0xFA);
    pub const ACCENT_DISK: u32 = rgb(0x34, 0xD3, 0x99);
    pub const ACCENT_DISK_WRITE: u32 = rgb(0xFB, 0xBF, 0x24);
    pub const ACCENT_GPU: u32 = rgb(0xF5, 0x9E, 0x0B);
    pub const ACCENT_NET_RX: u32 = rgb(0x38, 0xBD, 0xF8);
    pub const ACCENT_NET_TX: u32 = rgb(0xF4, 0x72, 0xB6);

    pub const DANGER: u32 = rgb(0xF8, 0x71, 0x71);
    pub const DANGER_TEXT_HOVER: u32 = rgb(0xFE, 0xCA, 0xCA);
    pub const DANGER_BG: u32 = rgb(0x3A, 0x1C, 0x20);
    pub const DANGER_BG_HOVER: u32 = rgb(0x52, 0x22, 0x28);
    pub const SUCCESS: u32 = rgb(0x34, 0xD3, 0x99);
    pub const WARNING: u32 = rgb(0xF5, 0x9E, 0x0B);

    pub const SCROLL_TRACK: u32 = rgb(0x14, 0x17, 0x1E);
    pub const SCROLL_THUMB: u32 = rgb(0x3E, 0x49, 0x5E);
    pub const SCROLL_THUMB_HOVER: u32 = rgb(0x55, 0x64, 0x80);
}

/// Converte tupla `(r, g, b)` a partir de um `COLORREF`.
#[inline]
pub const fn split_rgb(c: u32) -> (u8, u8, u8) {
    ((c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8)
}

/// Mistura duas cores `COLORREF` (`alpha` de 0.0 a 1.0 aplica `fg` sobre `bg`).
pub fn blend_color(bg: u32, fg: u32, alpha: f32) -> u32 {
    let a = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (br, bgc, bb) = split_rgb(bg);
    let (fr, fgc, fb) = split_rgb(fg);
    let r = (br as f32 * (1.0 - a) + fr as f32 * a).round() as u8;
    let g = (bgc as f32 * (1.0 - a) + fgc as f32 * a).round() as u8;
    let b = (bb as f32 * (1.0 - a) + fb as f32 * a).round() as u8;
    rgb(r, g, b)
}

/// Escala pixels lógicos (em 96 DPI) para pixels físicos no DPI atual.
#[inline]
pub fn scale_dpi(px: i32, dpi: u32) -> i32 {
    let num = px as i64 * dpi as i64;
    if num >= 0 {
        ((num + 48) / 96) as i32
    } else {
        ((num - 48) / 96) as i32
    }
}

/// Escala para `i32` garantindo o cast final limpo.
#[inline]
pub fn s(px: i32, dpi: u32) -> i32 {
    scale_dpi(px, dpi)
}

/// Habilita modo escuro nativo em nível de processo via `uxtheme.dll` (Win10 1903+ / Win11),
/// deixando inclusive menus nativos de controles filhos (ex: `EDIT`) em tema escuro.
pub fn enable_dark_mode_app() {
    let module = uxtheme_module();
    if module.is_null() {
        return;
    }
    // SAFETY: invoca ordinais opcionais (135/136) do uxtheme no Windows 10/11.
    unsafe {
        // Ordinal 135 = SetPreferredAppMode(ForceDark = 2)
        if let Some(proc) = GetProcAddress(module, 135usize as *const u8) {
            let set_pref: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(proc);
            let _ = set_pref(2);
        }
        // Ordinal 136 = FlushMenuThemes()
        if let Some(proc) = GetProcAddress(module, 136usize as *const u8) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(proc);
            flush();
        }
    }
}

/// Aplica tema `DarkMode_Explorer` em controles filhos nativos (ex: campo de busca `EDIT`).
pub fn enable_dark_control_theme(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let module = uxtheme_module();
    if module.is_null() {
        return;
    }
    let theme = to_wide("DarkMode_Explorer");
    // SAFETY: SetWindowTheme é opcional e segura para qualquer HWND válido.
    unsafe {
        if let Some(proc) = GetProcAddress(module, c"SetWindowTheme".as_ptr().cast::<u8>()) {
            let set_theme: unsafe extern "system" fn(HWND, *const u16, *const u16) -> i32 =
                std::mem::transmute(proc);
            let _ = set_theme(hwnd, theme.as_ptr(), null());
        }
    }
}

/// Ativa a barra de título escura no Windows 10 (1809+/2004+) e Windows 11.
pub fn enable_dark_titlebar(hwnd: HWND) {
    let dark: i32 = 1;
    // 20 = DWMWA_USE_IMMERSIVE_DARK_MODE (Win10 2004+ e Win11)
    // 19 = atributo não documentado usado no Win10 1809/1903/1909
    // SAFETY: hwnd é uma janela válida e `dark` é um BOOL (i32) de 4 bytes.
    unsafe {
        let ux = uxtheme_module();
        if !ux.is_null()
            && let Some(proc) = GetProcAddress(ux, 133usize as *const u8)
        {
            let allow: unsafe extern "system" fn(HWND, i32) -> i32 = std::mem::transmute(proc);
            let _ = allow(hwnd, 1);
        }

        let hr = DwmSetWindowAttribute(
            hwnd,
            20,
            (&raw const dark).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        );
        if hr != 0 {
            let _ = DwmSetWindowAttribute(
                hwnd,
                19,
                (&raw const dark).cast::<c_void>(),
                std::mem::size_of::<i32>() as u32,
            );
        }
        // No Windows 11, combina a barra de título com a top bar (`BG_SURFACE`).
        let caption_color: u32 = colors::BG_SURFACE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            35, // DWMWA_CAPTION_COLOR
            (&raw const caption_color).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
        let _ = SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// Conjunto de recursos GDI (fontes e brush do input) gerenciados com RAII.
pub struct ThemeResources {
    pub font_ui: HFONT,
    pub font_ui_med: HFONT,
    pub font_ui_bold: HFONT,
    pub font_small: HFONT,
    pub font_title: HFONT,
    pub font_mono: HFONT,
    pub brush_input: HBRUSH,
}

impl ThemeResources {
    pub fn new(dpi: u32) -> Self {
        let dpi = dpi.max(96);
        let font_ui = make_font("Segoe UI", 13, dpi, FW_NORMAL as i32);
        let font_ui_med = make_font("Segoe UI", 13, dpi, FW_MEDIUM as i32);
        let font_ui_bold = make_font("Segoe UI", 13, dpi, FW_SEMIBOLD as i32);
        let font_small = make_font("Segoe UI", 11, dpi, FW_NORMAL as i32);
        let font_title = make_font("Segoe UI", 18, dpi, FW_SEMIBOLD as i32);
        let font_mono = make_font("Consolas", 12, dpi, FW_NORMAL as i32);

        // SAFETY: CreateSolidBrush retorna handle GDI válido liberado no Drop.
        let brush_input = unsafe { CreateSolidBrush(colors::BG_INPUT) };

        Self {
            font_ui,
            font_ui_med,
            font_ui_bold,
            font_small,
            font_title,
            font_mono,
            brush_input,
        }
    }
}

impl Drop for ThemeResources {
    fn drop(&mut self) {
        let objects = [
            self.font_ui,
            self.font_ui_med,
            self.font_ui_bold,
            self.font_small,
            self.font_title,
            self.font_mono,
            self.brush_input,
        ];
        for obj in objects {
            if !obj.is_null() {
                // SAFETY: cada objeto foi criado por CreateFontW/CreateSolidBrush e não está selecionado em DC.
                unsafe {
                    DeleteObject(obj);
                }
            }
        }
    }
}

fn make_font(face: &str, px_96: i32, dpi: u32, weight: i32) -> HFONT {
    let height = -s(px_96, dpi);
    let wide = to_wide(face);
    // SAFETY: `wide` é terminado em NUL e permanece vivo durante a chamada a CreateFontW.
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH | FF_DONTCARE) as u32,
            wide.as_ptr(),
        )
    }
}
