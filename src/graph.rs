//! Renderizador de gráficos anti-aliased em buffer BGRA 32-bit (zero flicker, sem GDI+).

use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HDC, SetDIBitsToDevice,
};

use crate::theme::split_rgb;

/// Série de dados para desenhar no gráfico.
pub struct GraphSeries<'a> {
    pub values: &'a [f32],
    pub color: u32,
    pub fill_alpha: f32,
}

/// Opções de aparência do gráfico.
pub struct GraphOptions {
    pub grid_color: u32,
    pub border_color: u32,
    pub max_value: f32,
    pub show_grid: bool,
    pub line_thickness: f32,
}

/// Buffer BGRA 32-bit top-down para desenho por pixel com anti-aliasing.
pub struct Canvas32 {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

impl Canvas32 {
    pub fn new(width: i32, height: i32, bg_color: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let bg = colorref_to_bgra(bg_color);
        Self {
            width: w,
            height: h,
            pixels: vec![bg; (w as usize) * (h as usize)],
        }
    }

    #[inline]
    fn blend_px(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, alpha: f32) {
        if x < 0
            || y < 0
            || x >= self.width
            || y >= self.height
            || !alpha.is_finite()
            || alpha <= 0.001
        {
            return;
        }
        let a = alpha.min(1.0);
        let idx = (y as usize) * (self.width as usize) + (x as usize);
        let dst = self.pixels[idx];
        let db = (dst & 0xFF) as f32;
        let dg = ((dst >> 8) & 0xFF) as f32;
        let dr = ((dst >> 16) & 0xFF) as f32;

        let inv = 1.0 - a;
        let ob = (db * inv + b as f32 * a).round() as u32;
        let og = (dg * inv + g as f32 * a).round() as u32;
        let or = (dr * inv + r as f32 * a).round() as u32;
        self.pixels[idx] = 0xFF00_0000 | (or << 16) | (og << 8) | ob;
    }

    fn draw_hline(&mut self, x0: i32, x1: i32, y: i32, color: u32, alpha: f32, dashed: bool) {
        if y < 0 || y >= self.height {
            return;
        }
        let (r, g, b) = split_rgb(color);
        let start = x0.max(0);
        let end = x1.min(self.width - 1);
        for x in start..=end {
            if !dashed || ((x >> 2) & 1) == 0 {
                self.blend_px(x, y, r, g, b, alpha);
            }
        }
    }

    fn draw_vline(&mut self, x: i32, y0: i32, y1: i32, color: u32, alpha: f32, dashed: bool) {
        if x < 0 || x >= self.width {
            return;
        }
        let (r, g, b) = split_rgb(color);
        let start = y0.max(0);
        let end = y1.min(self.height - 1);
        for y in start..=end {
            if !dashed || ((y >> 2) & 1) == 0 {
                self.blend_px(x, y, r, g, b, alpha);
            }
        }
    }

    /// Acumula cobertura máxima de um segmento anti-aliased no mapa de cobertura,
    /// evitando dupla/tripla mesclagem nas junções entre segmentos consecutivos.
    fn rasterize_aa_segment_coverage(
        &self,
        cov_map: &mut [f32],
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        thickness: f32,
    ) {
        let half = (thickness * 0.5).max(0.5);
        let pad = (half + 1.5).ceil() as i32;

        let min_x = (x0.min(x1).floor() as i32 - pad).max(1);
        let max_x = (x0.max(x1).ceil() as i32 + pad).min(self.width - 2);
        let min_y = (y0.min(y1).floor() as i32 - pad).max(1);
        let max_y = (y0.max(y1).ceil() as i32 + pad).min(self.height - 2);
        if min_x > max_x || min_y > max_y {
            return;
        }

        let dx = x1 - x0;
        let dy = y1 - y0;
        let len_sq = dx * dx + dy * dy;
        let w = self.width as usize;

        for py in min_y..=max_y {
            let fy = py as f32 + 0.5;
            let row_off = (py as usize) * w;
            for px in min_x..=max_x {
                let fx = px as f32 + 0.5;
                let t = if len_sq > 1e-6 {
                    (((fx - x0) * dx + (fy - y0) * dy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = x0 + t * dx;
                let cy = y0 + t * dy;
                let dist = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                let coverage = (half + 0.65 - dist).clamp(0.0, 1.0);
                if coverage > 0.01 {
                    let idx = row_off + (px as usize);
                    if coverage > cov_map[idx] {
                        cov_map[idx] = coverage;
                    }
                }
            }
        }
    }

    /// Renderiza grade, preenchimentos translúcidos (1ª passagem) e curvas AA (2ª passagem).
    pub fn render_graph(&mut self, series_list: &[GraphSeries<'_>], opts: &GraphOptions) {
        let w = self.width;
        let h = self.height;
        if w < 4 || h < 4 {
            return;
        }

        if opts.show_grid {
            // 3 linhas horizontais (25%, 50%, 75%) e 5 verticais
            for i in 1..4 {
                let y = (h * i) / 4;
                self.draw_hline(1, w - 2, y, opts.grid_color, 0.75, true);
            }
            for i in 1..6 {
                let x = (w * i) / 6;
                self.draw_vline(x, 1, h - 2, opts.grid_color, 0.45, true);
            }
        }

        let max_v = if opts.max_value.is_finite() {
            opts.max_value.max(0.001)
        } else {
            1.0
        };
        let thickness = if opts.line_thickness.is_finite() {
            opts.line_thickness.clamp(0.5, 16.0)
        } else {
            1.5
        };

        let left_x = 1.5f32;
        let inner_w = ((w - 3).max(1)) as f32;
        let top_y = 2.5f32;
        let bottom_y = (h - 3).max(2) as f32 + 0.5;
        let inner_h = (bottom_y - top_y).max(1.0);

        // Pré-calcula pontos sanitizados de cada série
        let mapped: Vec<Vec<(f32, f32)>> = series_list
            .iter()
            .map(|series| {
                let n = series.values.len();
                if n < 2 {
                    return Vec::new();
                }
                series
                    .values
                    .iter()
                    .enumerate()
                    .map(|(i, &raw_val)| {
                        let val = if raw_val.is_finite() { raw_val } else { 0.0 };
                        let x = left_x + (i as f32 / (n - 1) as f32) * inner_w;
                        let norm = (val / max_v).clamp(0.0, 1.0);
                        let y = bottom_y - norm * inner_h;
                        (x, y)
                    })
                    .collect()
            })
            .collect();

        // 1ª passagem: preenchimentos verticais com degradê (nunca lavam curvas de outras séries)
        for (series, pts) in series_list.iter().zip(mapped.iter()) {
            let n = pts.len();
            if n < 2 || !series.fill_alpha.is_finite() || series.fill_alpha <= 0.01 {
                continue;
            }
            let (r, g, b) = split_rgb(series.color);
            for px in 1..(w - 1) {
                let fx = px as f32 + 0.5;
                let pos = ((fx - left_x) / inner_w).clamp(0.0, 1.0) * (n - 1) as f32;
                let idx0 = (pos.floor() as usize).min(n - 2);
                let frac = pos - idx0 as f32;
                let curve_y = pts[idx0].1 + (pts[idx0 + 1].1 - pts[idx0].1) * frac;
                if curve_y >= bottom_y - 0.15 {
                    continue;
                }
                let start_y = (curve_y.ceil() as i32).clamp(1, h - 2);
                let span = ((h - 2) - start_y).max(1) as f32;
                for py in start_y..(h - 1) {
                    let fade = 1.0 - ((py - start_y) as f32 / span) * 0.82;
                    self.blend_px(px, py, r, g, b, series.fill_alpha * fade);
                }
            }
        }

        // 2ª passagem: curvas anti-aliased usando buffer de cobertura (espessura uniforme)
        let mut cov_map = vec![0.0f32; (w as usize) * (h as usize)];
        for (series, pts) in series_list.iter().zip(mapped.iter()) {
            if pts.len() < 2 {
                continue;
            }
            cov_map.fill(0.0);
            for pair in pts.windows(2) {
                self.rasterize_aa_segment_coverage(
                    &mut cov_map,
                    pair[0].0,
                    pair[0].1,
                    pair[1].0,
                    pair[1].1,
                    thickness,
                );
            }
            let (r, g, b) = split_rgb(series.color);
            let wu = w as usize;
            for py in 1..(h - 1) {
                let row_off = (py as usize) * wu;
                for px in 1..(w - 1) {
                    let a = cov_map[row_off + (px as usize)];
                    if a > 0.01 {
                        self.blend_px(px, py, r, g, b, a);
                    }
                }
            }
        }

        // Borda externa limpa de 1px
        self.draw_hline(0, w - 1, 0, opts.border_color, 1.0, false);
        self.draw_hline(0, w - 1, h - 1, opts.border_color, 1.0, false);
        self.draw_vline(0, 0, h - 1, opts.border_color, 1.0, false);
        self.draw_vline(w - 1, 0, h - 1, opts.border_color, 1.0, false);
    }

    /// Copia o canvas diretamente para um `HDC` de destino em `(dst_x, dst_y)` sem alocar GDI.
    pub fn blit_to_dc(&self, dst_dc: HDC, dst_x: i32, dst_y: i32) {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.width,
                biHeight: -self.height, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };

        // SAFETY: `self.pixels` tem exatamente `width * height` pixels BGRA32 compatíveis com `bmi`.
        unsafe {
            SetDIBitsToDevice(
                dst_dc,
                dst_x,
                dst_y,
                self.width as u32,
                self.height as u32,
                0,
                0,
                0,
                self.height as u32,
                self.pixels.as_ptr().cast(),
                &raw const bmi,
                DIB_RGB_COLORS,
            );
        }
    }
}

#[inline]
const fn colorref_to_bgra(c: u32) -> u32 {
    let (r, g, b) = split_rgb(c);
    0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::colors;

    #[test]
    fn renders_graph_without_panic() {
        let mut canvas = Canvas32::new(240, 120, colors::BG_SURFACE);
        let data = [10.0, 25.0, 40.0, 80.0, 55.0, 30.0, 65.0];
        let series = [GraphSeries {
            values: &data,
            color: colors::ACCENT_CPU,
            fill_alpha: 0.25,
        }];
        let opts = GraphOptions {
            grid_color: colors::BORDER,
            border_color: colors::BORDER_STRONG,
            max_value: 100.0,
            show_grid: true,
            line_thickness: 1.8,
        };
        canvas.render_graph(&series, &opts);
        assert_eq!(canvas.pixels.len(), 240 * 120);
        // A borda superior esquerda deve ter a cor da borda
        assert_eq!(canvas.pixels[0], colorref_to_bgra(colors::BORDER_STRONG));
    }

    #[test]
    fn handles_tiny_canvas_and_empty_series() {
        let mut canvas = Canvas32::new(2, 2, colors::BG_SURFACE);
        let series = [GraphSeries {
            values: &[],
            color: colors::ACCENT_RAM,
            fill_alpha: 0.2,
        }];
        let opts = GraphOptions {
            grid_color: colors::BORDER,
            border_color: colors::BORDER,
            max_value: 100.0,
            show_grid: false,
            line_thickness: 1.5,
        };
        canvas.render_graph(&series, &opts);
    }

    #[test]
    fn sanitizes_nan_and_inf_inputs() {
        let bg = colors::BG_SURFACE;
        let mut canvas = Canvas32::new(80, 40, bg);
        let data = [0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0];
        let series = [GraphSeries {
            values: &data,
            color: colors::ACCENT_CPU,
            fill_alpha: f32::NAN,
        }];
        let opts = GraphOptions {
            grid_color: colors::BORDER,
            border_color: colors::BORDER,
            max_value: f32::INFINITY,
            show_grid: false,
            line_thickness: f32::INFINITY,
        };
        canvas.render_graph(&series, &opts);
        // O centro superior não deve ser preenchido por pico falso de NaN
        let mid_top_idx = 5 * 80 + 40;
        assert_eq!(canvas.pixels[mid_top_idx], colorref_to_bgra(bg));
    }
}
