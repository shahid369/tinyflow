use crate::config::{OverlayConfig, OverlayPosition};
use crate::ui::OverlayState;
use anyhow::{Result, anyhow};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, GdiFlush, GetDC, ReleaseDC, SelectObject,
    SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, RegisterClassW, SM_CXSCREEN,
    SM_CYSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP,
};
use windows::core::PCWSTR;

const BAR_COUNT: usize = 16;
const PILL_H: i32 = 46;
const PILL_MIN_W: i32 = 220;
const PILL_MAX_W: i32 = 580;

pub struct PillOverlay {
    hwnd: HWND,
    cfg: OverlayConfig,
    state: OverlayState,
    levels: [f32; BAR_COUNT],
    level_cursor: usize,
    hide_at: Option<Instant>,
    started_at: Instant,
    visible: bool,
}

impl PillOverlay {
    pub fn new(cfg: OverlayConfig) -> Result<Self> {
        let hwnd = create_overlay_window()?;
        Ok(Self {
            hwnd,
            cfg,
            state: OverlayState::Hidden,
            levels: [0.08; BAR_COUNT],
            level_cursor: 0,
            hide_at: None,
            started_at: Instant::now(),
            visible: false,
        })
    }

    pub fn update_config(&mut self, cfg: OverlayConfig) {
        self.cfg = cfg;
        if !self.cfg.enabled && self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
            self.state = OverlayState::Hidden;
        }
    }

    pub fn set_state(&mut self, state: OverlayState) {
        if !self.cfg.enabled {
            return;
        }
        let now = Instant::now();
        self.hide_at = match &state {
            OverlayState::Hidden => None,
            OverlayState::Listening { .. } => {
                if !matches!(self.state, OverlayState::Listening { .. }) {
                    self.started_at = now;
                    self.levels = [0.08; BAR_COUNT];
                }
                None
            }
            OverlayState::Processing => None,
            OverlayState::Done(_) => Some(now + Duration::from_millis(450)),
            OverlayState::Cancelled => Some(now + Duration::from_millis(350)),
            OverlayState::Error(_) => Some(now + Duration::from_millis(2200)),
        };
        self.state = state;
        self.render();
    }

    pub fn push_level(&mut self, level: f32) {
        if !matches!(self.state, OverlayState::Listening { .. }) {
            return;
        }
        let clamped = level.clamp(0.06, 1.0);
        self.levels[self.level_cursor] = self.levels[self.level_cursor] * 0.35 + clamped * 0.65;
        self.level_cursor = (self.level_cursor + 1) % BAR_COUNT;
    }

    pub fn set_partial(&mut self, text: String) {
        if matches!(self.state, OverlayState::Listening { .. }) {
            self.state = OverlayState::Listening { partial: text };
        }
    }

    pub fn tick(&mut self) {
        if let Some(deadline) = self.hide_at
            && Instant::now() >= deadline
        {
            self.hide_at = None;
            self.state = OverlayState::Hidden;
        }
        if matches!(self.state, OverlayState::Hidden) {
            if self.visible {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.visible = false;
            }
            return;
        }
        self.render();
    }

    fn render(&mut self) {
        if matches!(self.state, OverlayState::Hidden) {
            if self.visible {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.visible = false;
            }
            return;
        }

        let display_text = match &self.state {
            OverlayState::Listening { partial } if self.cfg.show_partial_text && !partial.is_empty() => {
                tail_chars(partial, self.cfg.max_partial_chars)
            }
            OverlayState::Listening { .. } => "Listening...".to_string(),
            OverlayState::Processing => "Transcribing...".to_string(),
            OverlayState::Done(msg) if !msg.is_empty() => tail_chars(msg, 48),
            OverlayState::Done(_) => "Pasted".to_string(),
            OverlayState::Cancelled => "Cancelled".to_string(),
            OverlayState::Error(e) => tail_chars(e, 60),
            OverlayState::Hidden => return,
        };

        let est_w = (150 + display_text.chars().count() as i32 * 7).clamp(PILL_MIN_W, PILL_MAX_W);
        let w = est_w;
        let h = PILL_H;

        let (accent_r, accent_g, accent_b) = match &self.state {
            OverlayState::Listening { .. } => (56u8, 189u8, 248u8), // crisp cyan
            OverlayState::Processing => (250u8, 204u8, 21u8),     // amber
            OverlayState::Done(_) => (52u8, 211u8, 153u8),        // emerald
            OverlayState::Cancelled => (148u8, 163u8, 184u8),     // slate
            OverlayState::Error(_) => (248u8, 113u8, 113u8),      // coral red
            OverlayState::Hidden => (56u8, 189u8, 248u8),
        };

        let mut pixels = vec![0u32; (w * h) as usize];
        draw_pill_bg(&mut pixels, w, h, (15, 23, 42, 238), (accent_r, accent_g, accent_b, 120));

        // Pulsing status dot on the left.
        let pulse = ((self.started_at.elapsed().as_secs_f32() * 6.0).sin() * 0.5 + 0.5) * 0.35 + 0.65;
        let dot_r = if matches!(self.state, OverlayState::Listening { .. }) {
            5.0 * pulse + 1.0
        } else {
            5.2
        };
        draw_circle(&mut pixels, w, h, 24.0, (h as f32) * 0.5, dot_r, (accent_r, accent_g, accent_b, 255));

        // Live waveform bars while listening.
        let text_left = if matches!(self.state, OverlayState::Listening { .. }) {
            let start_x = 40;
            let bar_w = 3;
            let gap = 2;
            for i in 0..BAR_COUNT {
                let idx = (self.level_cursor + i) % BAR_COUNT;
                let lvl = self.levels[idx];
                let bh = (lvl * 22.0).round().clamp(3.0, 22.0) as i32;
                let bx = start_x + i as i32 * (bar_w + gap);
                let by = (h - bh) / 2;
                draw_round_rect(
                    &mut pixels,
                    w,
                    h,
                    bx,
                    by,
                    bar_w,
                    bh,
                    (accent_r, accent_g, accent_b, 220),
                );
            }
            start_x + BAR_COUNT as i32 * (bar_w + gap) + 12
        } else {
            42
        };

        unsafe {
            let screen_dc = GetDC(HWND::default());
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = ptr::null_mut();
            let hbmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
            if let Ok(bmp) = hbmp
                && !bits.is_null()
            {
                let old_bmp = SelectObject(mem_dc, bmp);
                ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());

                // Render Segoe UI text onto the DIB via GDI, then fix alpha for text pixels.
                let font_name = to_wide("Segoe UI");
                let font = CreateFontW(
                    -15,
                    0,
                    0,
                    0,
                    500,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    4, // ANTIALIASED_QUALITY
                    0,
                    PCWSTR(font_name.as_ptr()),
                );
                let old_font = SelectObject(mem_dc, font);
                SetBkMode(mem_dc, TRANSPARENT);
                SetTextColor(mem_dc, COLORREF(0x00F5F2F0)); // soft off-white (BGR)

                let mut text_rect = RECT {
                    left: text_left,
                    top: 0,
                    right: w - 18,
                    bottom: h,
                };
                let mut wide_text: Vec<u16> = OsStr::new(&display_text).encode_wide().collect();
                DrawTextW(
                    mem_dc,
                    &mut wide_text,
                    &mut text_rect,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                let _ = GdiFlush();

                // Restore alpha channel for pixels GDI touched (GDI writes alpha=0 on antialiased text).
                let out_slice = std::slice::from_raw_parts_mut(bits as *mut u32, pixels.len());
                for (px, &orig) in out_slice.iter_mut().zip(pixels.iter()) {
                    if *px != orig && (*px >> 24) == 0 {
                        *px |= 0xFF00_0000;
                    }
                }

                let screen_w = GetSystemMetrics(SM_CXSCREEN);
                let screen_h = GetSystemMetrics(SM_CYSCREEN);
                let pos_x = (screen_w - w) / 2;
                let pos_y = match self.cfg.position {
                    OverlayPosition::BottomCenter => screen_h - h - 72,
                    OverlayPosition::TopCenter => 48,
                };

                let pt_dst = POINT { x: pos_x, y: pos_y };
                let pt_src = POINT { x: 0, y: 0 };
                let sz = SIZE { cx: w, cy: h };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };

                let _ = UpdateLayeredWindow(
                    self.hwnd,
                    screen_dc,
                    Some(&pt_dst),
                    Some(&sz),
                    mem_dc,
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );

                if !self.visible {
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                    self.visible = true;
                }

                SelectObject(mem_dc, old_font);
                let _ = DeleteObject(font);
                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(bmp);
            }
            let _ = DeleteDC(mem_dc);
            ReleaseDC(HWND::default(), screen_dc);
        }
    }
}

impl Drop for PillOverlay {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let skip = count.saturating_sub(max_chars.saturating_sub(1));
    let mut out = String::from("…");
    out.extend(s.chars().skip(skip));
    out
}

fn premul(r: u8, g: u8, b: u8, a: u8) -> u32 {
    let af = a as u32;
    let pr = (r as u32 * af + 127) / 255;
    let pg = (g as u32 * af + 127) / 255;
    let pb = (b as u32 * af + 127) / 255;
    (af << 24) | (pr << 16) | (pg << 8) | pb
}

fn blend_pixel(dst: &mut u32, r: u8, g: u8, b: u8, a: u8) {
    if a == 0 {
        return;
    }
    if a == 255 {
        *dst = premul(r, g, b, 255);
        return;
    }
    let sa = a as f32 / 255.0;
    let da = ((*dst >> 24) & 0xFF) as f32 / 255.0;
    let dr = ((*dst >> 16) & 0xFF) as f32;
    let dg = ((*dst >> 8) & 0xFF) as f32;
    let db = (*dst & 0xFF) as f32;

    let out_a = sa + da * (1.0 - sa);
    let out_r = (r as f32 * sa + dr * (1.0 - sa)).clamp(0.0, 255.0) as u8;
    let out_g = (g as f32 * sa + dg * (1.0 - sa)).clamp(0.0, 255.0) as u8;
    let out_b = (b as f32 * sa + db * (1.0 - sa)).clamp(0.0, 255.0) as u8;
    *dst = ((out_a * 255.0).clamp(0.0, 255.0) as u32) << 24
        | (out_r as u32) << 16
        | (out_g as u32) << 8
        | out_b as u32;
}

fn draw_pill_bg(buf: &mut [u32], w: i32, h: i32, fill: (u8, u8, u8, u8), border: (u8, u8, u8, u8)) {
    let radius = (h as f32) * 0.5 - 1.0;
    let half_w = (w as f32) * 0.5 - radius - 1.0;
    let cx = (w as f32) * 0.5;
    let cy = (h as f32) * 0.5;

    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5 - cx;
            let py = y as f32 + 0.5 - cy;
            let qx = px.abs() - half_w;
            let dx = qx.max(0.0);
            let dist = (dx * dx + py * py).sqrt() - radius;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let fa = (fill.3 as f32 * cov) as u8;
                let slot = &mut buf[(y * w + x) as usize];
                blend_pixel(slot, fill.0, fill.1, fill.2, fa);
                if dist > -1.35 && dist < 0.35 {
                    let bcov = (1.0 - (dist + 0.5).abs() / 0.85).clamp(0.0, 1.0) * cov;
                    let ba = (border.3 as f32 * bcov) as u8;
                    blend_pixel(slot, border.0, border.1, border.2, ba);
                }
            }
        }
    }
}

fn draw_circle(buf: &mut [u32], w: i32, h: i32, cx: f32, cy: f32, r: f32, col: (u8, u8, u8, u8)) {
    let x0 = (cx - r - 2.0).floor().max(0.0) as i32;
    let x1 = (cx + r + 2.0).ceil().min(w as f32) as i32;
    let y0 = (cy - r - 2.0).floor().max(0.0) as i32;
    let y1 = (cy + r + 2.0).ceil().min(h as f32) as i32;
    for y in y0..y1 {
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt() - r;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_pixel(&mut buf[(y * w + x) as usize], col.0, col.1, col.2, (col.3 as f32 * cov) as u8);
            }
        }
    }
}

fn draw_round_rect(buf: &mut [u32], w: i32, h: i32, x0: i32, y0: i32, rw: i32, rh: i32, col: (u8, u8, u8, u8)) {
    let x1 = (x0 + rw).min(w);
    let y1 = (y0 + rh).min(h);
    let r = (rw.min(rh) as f32) * 0.5;
    let cx = x0 as f32 + rw as f32 * 0.5;
    let cy = y0 as f32 + rh as f32 * 0.5;
    let hx = (rw as f32 * 0.5 - r).max(0.0);
    let hy = (rh as f32 * 0.5 - r).max(0.0);
    for y in y0.max(0)..y1 {
        for x in x0.max(0)..x1 {
            let qx = (x as f32 + 0.5 - cx).abs() - hx;
            let qy = (y as f32 + 0.5 - cy).abs() - hy;
            let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_pixel(&mut buf[(y * w + x) as usize], col.0, col.1, col.2, (col.3 as f32 * cov) as u8);
            }
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_overlay_window() -> Result<HWND> {
    let class_name = to_wide("TinyFlowPillOverlay");
    let hinstance = unsafe { GetModuleHandleW(None) }?;
    let wc = WNDCLASSW {
        lpfnWndProc: Some(overlay_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(to_wide("TinyFlow").as_ptr()),
            WS_POPUP,
            0,
            0,
            PILL_MIN_W,
            PILL_H,
            None,
            None,
            hinstance,
            None,
        )
    }
    .map_err(|e| anyhow!("CreateWindowExW failed for pill overlay: {e}"))?;
    Ok(hwnd)
}
