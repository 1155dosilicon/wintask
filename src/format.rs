//! Utilitários de formatação de métricas (PT-BR) e conversão UTF-16 para Win32.
//!
//! Convenção de unidades (alinhada ao Gerenciador de Tarefas do Windows):
//! - Memória, armazenamento e taxas de disco: base binária 1024 (`KB`, `MB`, `GB`, `TB`).
//! - Rede e velocidade de link: base decimal 1000 (`Kbps`, `Mbps`, `Gbps`).

/// Converte `&str` em buffer UTF-16 terminado em NUL para APIs Win32 `*W`.
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Converte slice UTF-16 terminado em NUL (ou completo) em `String`.
pub fn from_wide_nul(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Normaliza valores não finitos e evita `-0.0` após arredondamento.
#[inline]
fn sanitize_non_neg(v: f64) -> f64 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

/// Formata número decimal com vírgula (padrão PT-BR), sanitizando `NaN`/`Inf`/`-0.0`.
pub fn fmt_f64_1(v: f64) -> String {
    let safe = if v.is_finite() { v } else { 0.0 };
    let rounded = (safe * 10.0).round() / 10.0;
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{normalized:.1}").replace('.', ",")
}

/// Formata inteiro com separador de milhar PT-BR (ex: `48.464`).
pub fn fmt_count(n: u32) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let len = bytes.len();
    if len <= 3 {
        return s;
    }
    let mut out = String::with_capacity(len + (len - 1) / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(b as char);
    }
    out
}

/// Formata porcentagem (ex: `12,4%`, ou `0,0%`).
pub fn fmt_percent(v: f32) -> String {
    if !v.is_finite() {
        return "0,0%".to_string();
    }
    let clamped = v.clamp(0.0, 100.0);
    if clamped >= 99.95 {
        "100%".to_string()
    } else if clamped < 0.05 {
        "0,0%".to_string()
    } else {
        format!("{clamped:.1}%").replace('.', ",")
    }
}

/// Formata porcentagem compacta para cabeçalhos e cards (ex: `14%`).
pub fn fmt_percent_int(v: f32) -> String {
    if !v.is_finite() {
        return "0%".to_string();
    }
    format!("{}%", v.clamp(0.0, 100.0).round() as u32)
}

/// Formata bytes de memória (B / KB / MB / GB / TB) evitando `1024 KB` / `1024,0 MB`.
pub fn fmt_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= TB || (b / GB) >= 1023.95 {
        format!("{} TB", fmt_f64_1(b / TB))
    } else if b >= GB || (b / MB) >= 1023.95 {
        format!("{} GB", fmt_f64_1(b / GB))
    } else if b >= MB || (b / KB).round() >= 1024.0 {
        format!("{} MB", fmt_f64_1(b / MB))
    } else if b >= KB {
        format!("{} KB", (b / KB).round() as u64)
    } else {
        format!("{bytes} B")
    }
}

/// Formata bytes especificamente para tabela de processos (em MB/GB, evitando `1024,0 MB`).
pub fn fmt_mem_proc(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB || (b / MB) >= 1023.95 {
        format!("{} GB", fmt_f64_1(b / GB))
    } else {
        format!("{} MB", fmt_f64_1(b / MB))
    }
}

/// Formata taxa de transferência em bytes/seg (disco), consistente entre cards e tabela.
pub fn fmt_bytes_per_sec(bps: f64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    let bps = sanitize_non_neg(bps);
    if bps < 512.0 {
        "0 KB/s".to_string()
    } else if bps >= GB || (bps / MB) >= 1023.95 {
        format!("{} GB/s", fmt_f64_1(bps / GB))
    } else if bps >= MB || (bps / KB).round() >= 1024.0 {
        format!("{} MB/s", fmt_f64_1(bps / MB))
    } else {
        format!("{} KB/s", (bps / KB).round() as u64)
    }
}

/// Formata escala do eixo Y do gráfico de disco (entrada em MB/s) promovendo para GB/s.
pub fn fmt_disk_scale(mb_per_sec: f32) -> String {
    let v = sanitize_non_neg(mb_per_sec as f64);
    if v >= 1023.95 {
        format!("{} GB/s", fmt_f64_1(v / 1024.0))
    } else {
        format!("{} MB/s", fmt_f64_1(v))
    }
}

/// Formata taxa de rede em bits/seg (`Kbps` / `Mbps` / `Gbps`), evitando `1000 Kbps`.
pub fn fmt_net_bps(bytes_per_sec: f64) -> String {
    let bps = sanitize_non_neg(bytes_per_sec);
    let bits = bps * 8.0;
    if !bits.is_finite() || bits < 500.0 {
        "0 Kbps".to_string()
    } else if bits >= 1_000_000_000.0 || (bits / 1_000_000.0) >= 999.95 {
        format!("{} Gbps", fmt_f64_1(bits / 1_000_000_000.0))
    } else if bits >= 1_000_000.0 || (bits / 1_000.0).round() >= 1000.0 {
        format!("{} Mbps", fmt_f64_1(bits / 1_000_000.0))
    } else {
        format!("{} Kbps", (bits / 1_000.0).round() as u64)
    }
}

/// Formata escala do eixo Y do gráfico de rede (entrada em Mbps) promovendo para Gbps.
pub fn fmt_net_scale(mbps: f32) -> String {
    let v = sanitize_non_neg(mbps as f64);
    if v >= 999.95 {
        format!("{} Gbps", fmt_f64_1(v / 1000.0))
    } else {
        format!("{} Mbps", fmt_f64_1(v))
    }
}

/// Formata velocidade de link em bits/seg (ex: `1,0 Gbps`, `867 Mbps`, `100 Mbps`).
pub fn fmt_link_speed(bits_per_sec: u64) -> String {
    if bits_per_sec == 0 || bits_per_sec == u64::MAX {
        "—".to_string()
    } else {
        let bits = bits_per_sec as f64;
        if bits >= 1_000_000_000.0 || (bits / 1_000_000.0).round() >= 1000.0 {
            format!("{} Gbps", fmt_f64_1(bits / 1_000_000_000.0))
        } else if bits >= 1_000_000.0 || (bits / 1_000.0).round() >= 1000.0 {
            format!("{} Mbps", (bits / 1_000_000.0).round() as u64)
        } else if bits >= 1_000.0 {
            format!("{} Kbps", (bits / 1_000.0).round() as u64)
        } else {
            format!("{bits_per_sec} bps")
        }
    }
}

/// Formata tempo de atividade (`uptime`) a partir de segundos.
pub fn fmt_uptime(total_secs: u64) -> String {
    let days = total_secs / 86_400;
    let hours = (total_secs % 86_400) / 3_600;
    let mins = (total_secs % 3_600) / 60;
    let secs = total_secs % 60;
    if days > 0 {
        format!("{days}:{hours:02}:{mins:02}:{secs:02}")
    } else {
        format!("{hours:02}:{mins:02}:{secs:02}")
    }
}

/// Formata frequência MHz em GHz (ex: `3,60 GHz`).
pub fn fmt_mhz(mhz: u32) -> String {
    if mhz == 0 {
        "—".to_string()
    } else {
        format!("{:.2} GHz", mhz as f64 / 1000.0).replace('.', ",")
    }
}

/// Formata clock de GPU em `MHz` abaixo de 1 GHz e em `GHz` a partir de 1000 MHz (ex: `214 MHz`, `1,75 GHz`).
pub fn fmt_gpu_clock(mhz: u32) -> String {
    if mhz == 0 {
        "—".to_string()
    } else if mhz >= 1000 {
        format!("{:.2} GHz", mhz as f64 / 1000.0).replace('.', ",")
    } else {
        format!("{mhz} MHz")
    }
}

/// Formata temperatura em graus Celsius (ex: `38 °C`).
pub fn fmt_temp_c(temp: Option<i32>) -> String {
    match temp {
        Some(t) => format!("{t} °C"),
        None => "—".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_formatting() {
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(2048), "2 KB");
        assert_eq!(fmt_bytes(1_048_575), "1,0 MB");
        assert_eq!(fmt_bytes(10 * 1024 * 1024), "10,0 MB");
        assert_eq!(fmt_bytes(1_073_741_823), "1,0 GB");
        assert_eq!(fmt_bytes(16 * 1024 * 1024 * 1024), "16,0 GB");
        assert_eq!(fmt_mem_proc(1_073_741_823), "1,0 GB");
    }

    #[test]
    fn rate_formatting() {
        assert_eq!(fmt_bytes_per_sec(0.0), "0 KB/s");
        assert_eq!(fmt_bytes_per_sec(511.0), "0 KB/s");
        assert_eq!(fmt_bytes_per_sec(512.0), "1 KB/s");
        assert_eq!(fmt_bytes_per_sec(1_048_575.0), "1,0 MB/s");
        assert_eq!(fmt_bytes_per_sec(512.0 * 1024.0), "512 KB/s");
        assert_eq!(fmt_bytes_per_sec(2.5 * 1024.0 * 1024.0), "2,5 MB/s");
        assert_eq!(fmt_net_bps(125_000.0), "1,0 Mbps");
        assert_eq!(fmt_net_bps(124_999.9), "1,0 Mbps");
    }

    #[test]
    fn non_finite_and_negative_zero_guards() {
        assert_eq!(fmt_percent(f32::NAN), "0,0%");
        assert_eq!(fmt_percent(f32::INFINITY), "0,0%");
        assert_eq!(fmt_percent(-0.0), "0,0%");
        assert_eq!(fmt_percent_int(f32::NAN), "0%");
        assert_eq!(fmt_f64_1(-0.0), "0,0");
        assert_eq!(fmt_f64_1(-0.04), "0,0");
        assert_eq!(fmt_f64_1(f64::NAN), "0,0");
        assert_eq!(fmt_bytes_per_sec(f64::INFINITY), "0 KB/s");
        assert_eq!(fmt_bytes_per_sec(f64::NAN), "0 KB/s");
        assert_eq!(fmt_net_bps(f64::INFINITY), "0 Kbps");
        assert_eq!(fmt_net_bps(f64::MAX), "0 Kbps");
    }

    #[test]
    fn link_speed_and_scales() {
        assert_eq!(fmt_link_speed(0), "—");
        assert_eq!(fmt_link_speed(u64::MAX), "—");
        assert_eq!(fmt_link_speed(500), "500 bps");
        assert_eq!(fmt_link_speed(866_700_000), "867 Mbps");
        assert_eq!(fmt_link_speed(1_000_000_000), "1,0 Gbps");
        assert_eq!(fmt_disk_scale(1024.0), "1,0 GB/s");
        assert_eq!(fmt_net_scale(2500.0), "2,5 Gbps");
        assert_eq!(fmt_count(999), "999");
        assert_eq!(fmt_count(48_464), "48.464");
        assert_eq!(fmt_count(1_234_567), "1.234.567");
    }

    #[test]
    fn gpu_clock_and_temp_formatting() {
        assert_eq!(fmt_gpu_clock(0), "—");
        assert_eq!(fmt_gpu_clock(214), "214 MHz");
        assert_eq!(fmt_gpu_clock(999), "999 MHz");
        assert_eq!(fmt_gpu_clock(1000), "1,00 GHz");
        assert_eq!(fmt_gpu_clock(1750), "1,75 GHz");
        assert_eq!(fmt_temp_c(None), "—");
        assert_eq!(fmt_temp_c(Some(38)), "38 °C");
    }

    #[test]
    fn uptime_formatting() {
        assert_eq!(fmt_uptime(3661), "01:01:01");
        assert_eq!(fmt_uptime(90061), "1:01:01:01");
    }

    #[test]
    fn wide_roundtrip() {
        let w = to_wide("WinTask — Ação");
        assert_eq!(from_wide_nul(&w), "WinTask — Ação");
    }
}
