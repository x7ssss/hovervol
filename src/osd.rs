// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 hovervol contributors

use std::sync::mpsc::Receiver;
use std::sync::Mutex;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::audio::VolumeUpdate;

pub const WM_APP_OSD_UPDATE: u32 = WM_USER + 101;
const TIMER_OSD_HIDE: usize = 1002;
const OSD_WIDTH: i32 = 340;
const OSD_HEIGHT: i32 = 64;

static OSD_RECEIVER: Mutex<Option<Receiver<VolumeUpdate>>> = Mutex::new(None);

#[inline(always)]
const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

pub struct OsdWindow {
    pub hwnd: HWND,
    mem_dc: HDC,
    hbitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits_ptr: *mut u32,
    width: i32,
    height: i32,
    font_title: HFONT,
    font_percent: HFONT,
    duration_ms: u32,
}

// Signed distance field for rounded box
#[inline(always)]
fn sd_rounded_box(px: f32, py: f32, rx0: f32, ry0: f32, rx1: f32, ry1: f32, radius: f32) -> f32 {
    let cx = (rx0 + rx1) * 0.5;
    let cy = (ry0 + ry1) * 0.5;
    let half_w = (rx1 - rx0) * 0.5 - radius;
    let half_h = (ry1 - ry0) * 0.5 - radius;

    let qx = (px - cx).abs() - half_w;
    let qy = (py - cy).abs() - half_h;

    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    let out_dist = (ox * ox + oy * oy).sqrt();
    let in_dist = (qx.max(qy)).min(0.0);

    out_dist + in_dist - radius
}

impl OsdWindow {
    /// Create and initialize the layered OSD window
    pub fn new(duration_ms: u64, rx: Receiver<VolumeUpdate>) -> Result<Self> {
        {
            let mut guard = OSD_RECEIVER.lock().unwrap();
            *guard = Some(rx);
        }

        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class_name = w!("HovervolOsdWindow");

            let wnd_class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(osd_wnd_proc),
                hInstance: instance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };

            let _ = RegisterClassExW(&wnd_class);

            let width = OSD_WIDTH;
            let height = OSD_HEIGHT;

            // Compute bottom-center screen coordinates
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let x = (screen_w - width) / 2;
            let y = screen_h - 130;

            // Create layered borderless click-through window
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class_name,
                w!("hovervol_osd"),
                WS_POPUP,
                x,
                y,
                width,
                height,
                None,
                None,
                Some(instance.into()),
                None,
            )?;

            // Allocate 32-bit DIB memory DC
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let _ = ReleaseDC(None, screen_dc);

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
            let hbitmap = CreateDIBSection(
                Some(mem_dc),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                None,
                0,
            )?;
            let old_bitmap = SelectObject(mem_dc, hbitmap.into());

            // Create crisp Segoe UI modern UI fonts
            let font_title = CreateFontW(
                -16,
                0,
                0,
                0,
                600, // SemiBold
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            );

            let font_percent = CreateFontW(
                -16,
                0,
                0,
                0,
                700, // Bold
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            );

            let osd = OsdWindow {
                hwnd,
                mem_dc,
                hbitmap,
                old_bitmap,
                bits_ptr: bits_ptr as *mut u32,
                width,
                height,
                font_title,
                font_percent,
                duration_ms: duration_ms as u32,
            };

            // Associate raw pointer to window userdata
            let boxed = Box::new(osd);
            let raw_ptr = Box::into_raw(boxed);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ptr as isize);

            // Reconstruct Self reference for caller
            let osd_ref = &*(raw_ptr);
            Ok(OsdWindow {
                hwnd: osd_ref.hwnd,
                mem_dc: osd_ref.mem_dc,
                hbitmap: osd_ref.hbitmap,
                old_bitmap: osd_ref.old_bitmap,
                bits_ptr: osd_ref.bits_ptr,
                width: osd_ref.width,
                height: osd_ref.height,
                font_title: osd_ref.font_title,
                font_percent: osd_ref.font_percent,
                duration_ms: osd_ref.duration_ms,
            })
        }
    }

    /// Render volume pill HUD into 32-bit ARGB DIB and update the layered window
    pub unsafe fn update_and_show(&mut self, app_name: &str, volume: f32) {
        let width = self.width;
        let height = self.height;
        let pixels = std::slice::from_raw_parts_mut(self.bits_ptr, (width * height) as usize);

        // 1. SDF background pill (anti-aliased rounded rectangle, radius 22px)
        let pill_radius = 22.0f32;
        let bg_r = 20.0f32;
        let bg_g = 22.0f32;
        let bg_b = 28.0f32;
        let bg_alpha = 225.0f32;

        for y in 0..height {
            let py = y as f32 + 0.5;
            for x in 0..width {
                let px = x as f32 + 0.5;
                let d = sd_rounded_box(
                    px,
                    py,
                    1.0,
                    1.0,
                    (width - 1) as f32,
                    (height - 1) as f32,
                    pill_radius,
                );

                if d > 1.0 {
                    pixels[(y * width + x) as usize] = 0;
                    continue;
                }

                let coverage = (0.5 - d).clamp(0.0, 1.0);
                let alpha = coverage * bg_alpha;

                // Subtle 1px white border highlight
                let border_factor = (1.0 - d.abs()).clamp(0.0, 1.0);
                let border_alpha = 38.0f32;

                let r_pre = ((bg_r * (1.0 - border_factor * 0.2)
                    + 255.0 * border_factor * (border_alpha / 255.0))
                    * (alpha / 255.0))
                    .round() as u32;
                let g_pre = ((bg_g * (1.0 - border_factor * 0.2)
                    + 255.0 * border_factor * (border_alpha / 255.0))
                    * (alpha / 255.0))
                    .round() as u32;
                let b_pre = ((bg_b * (1.0 - border_factor * 0.2)
                    + 255.0 * border_factor * (border_alpha / 255.0))
                    * (alpha / 255.0))
                    .round() as u32;

                let a = alpha.round() as u32;
                pixels[(y * width + x) as usize] = (a << 24)
                    | (r_pre.min(a) << 16)
                    | (g_pre.min(a) << 8)
                    | b_pre.min(a);
            }
        }

        // 2. Progress bar track (dark recessed pill at y=38..48, x=24..316)
        let bar_x0 = 24.0f32;
        let bar_x1 = 316.0f32;
        let bar_y0 = 38.0f32;
        let bar_y1 = 48.0f32;
        let bar_radius = 5.0f32;
        let track_alpha = 190.0f32;
        let track_r = 45.0f32;
        let track_g = 48.0f32;
        let track_b = 56.0f32;

        let fill_w = ((bar_x1 - bar_x0) * volume.clamp(0.0, 1.0)).round();

        for y in 36..50 {
            let py = y as f32 + 0.5;
            for x in 22..318 {
                let px = x as f32 + 0.5;

                // Track distance
                let d_track = sd_rounded_box(px, py, bar_x0, bar_y0, bar_x1, bar_y1, bar_radius);
                if d_track > 1.0 {
                    continue;
                }

                let track_cov = (0.5 - d_track).clamp(0.0, 1.0);
                let mut src_a = track_cov * track_alpha;
                let mut src_r = track_r;
                let mut src_g = track_g;
                let mut src_b = track_b;

                // Active volume fill (vibrant cyan/electric-blue accent)
                if fill_w > 0.0 {
                    let d_fill = sd_rounded_box(
                        px,
                        py,
                        bar_x0,
                        bar_y0,
                        bar_x0 + fill_w,
                        bar_y1,
                        bar_radius,
                    );
                    if d_fill <= 0.5 {
                        let fill_cov = (0.5 - d_fill).clamp(0.0, 1.0);
                        // Gradient from electric blue (0, 162, 255) to bright cyan (0, 225, 255)
                        let t = ((px - bar_x0) / (bar_x1 - bar_x0)).clamp(0.0, 1.0);
                        let fill_r = 0.0f32;
                        let fill_g = 162.0 + t * 63.0;
                        let fill_b = 255.0f32;
                        let fill_a = 255.0 * fill_cov;

                        src_a = fill_a;
                        src_r = fill_r;
                        src_g = fill_g;
                        src_b = fill_b;
                    }
                }

                // Alpha blend over existing background pixel
                let idx = (y * width + x) as usize;
                let dst_pixel = pixels[idx];
                let dst_a = ((dst_pixel >> 24) & 0xFF) as f32;
                let dst_r_pre = ((dst_pixel >> 16) & 0xFF) as f32;
                let dst_g_pre = ((dst_pixel >> 8) & 0xFF) as f32;
                let dst_b_pre = (dst_pixel & 0xFF) as f32;

                let src_a_norm = src_a / 255.0;
                let out_a = src_a + dst_a * (1.0 - src_a_norm);
                let out_r_pre = (src_r * src_a_norm) + dst_r_pre * (1.0 - src_a_norm);
                let out_g_pre = (src_g * src_a_norm) + dst_g_pre * (1.0 - src_a_norm);
                let out_b_pre = (src_b * src_a_norm) + dst_b_pre * (1.0 - src_a_norm);

                let a_u32 = (out_a.round() as u32).min(255);
                let r_u32 = (out_r_pre.round() as u32).min(a_u32);
                let g_u32 = (out_g_pre.round() as u32).min(a_u32);
                let b_u32 = (out_b_pre.round() as u32).min(a_u32);

                pixels[idx] = (a_u32 << 24) | (r_u32 << 16) | (g_u32 << 8) | b_u32;
            }
        }

        // 3. Draw text with GDI
        SetBkMode(self.mem_dc, TRANSPARENT);

        // App Name on the left
        let old_font = SelectObject(self.mem_dc, self.font_title.into());
        SetTextColor(self.mem_dc, rgb(245, 245, 245));
        let mut rect_title = RECT {
            left: 24,
            top: 13,
            right: 250,
            bottom: 33,
        };
        let mut title_utf16: Vec<u16> = app_name.encode_utf16().collect();
        DrawTextW(
            self.mem_dc,
            &mut title_utf16,
            &mut rect_title,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        // Percentage on the right (bright accent cyan)
        SelectObject(self.mem_dc, self.font_percent.into());
        SetTextColor(self.mem_dc, rgb(64, 215, 255));
        let mut rect_pct = RECT {
            left: 250,
            top: 13,
            right: 316,
            bottom: 33,
        };
        let pct_str = format!("{}%", (volume * 100.0).round() as i32);
        let mut pct_utf16: Vec<u16> = pct_str.encode_utf16().collect();
        DrawTextW(
            self.mem_dc,
            &mut pct_utf16,
            &mut rect_pct,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        SelectObject(self.mem_dc, old_font);

        // 4. Fixup text pixel alpha channel
        for y in 12..35 {
            for x in 22..318 {
                let idx = (y * width + x) as usize;
                let px = pixels[idx];
                let r = (px >> 16) & 0xFF;
                let g = (px >> 8) & 0xFF;
                let b = px & 0xFF;
                let a = (px >> 24) & 0xFF;

                // GDI text writes RGB; if pixel was modified by GDI text rendering:
                if (r > 60 || g > 60 || b > 60) && a < 250 {
                    pixels[idx] = (255 << 24) | (r << 16) | (g << 8) | b;
                }
            }
        }

        // 5. Update layered window with per-pixel 32-bit ARGB
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let pt_dst = POINT {
            x: (screen_w - width) / 2,
            y: screen_h - 130,
        };
        let size_dst = SIZE {
            cx: width,
            cy: height,
        };
        let pt_src = POINT { x: 0, y: 0 };

        let _ = UpdateLayeredWindow(
            self.hwnd,
            None,
            Some(&pt_dst),
            Some(&size_dst),
            Some(self.mem_dc),
            Some(&pt_src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );

        // 6. Ensure window is visible without stealing focus
        let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);

        // 7. Reset auto-fade timer
        let _ = SetTimer(Some(self.hwnd), TIMER_OSD_HIDE, self.duration_ms, None);
    }
}

/// Window procedure for OSD layered window
unsafe extern "system" fn osd_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_OSD_UPDATE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OsdWindow;
            if !ptr.is_null() {
                let osd = &mut *ptr;
                let mut latest_update = None;

                // Drain all pending updates from channel, taking the most recent
                if let Ok(guard) = OSD_RECEIVER.lock() {
                    if let Some(ref rx) = *guard {
                        while let Ok(update) = rx.try_recv() {
                            latest_update = Some(update);
                        }
                    }
                }

                if let Some(update) = latest_update {
                    osd.update_and_show(&update.app_name, update.volume);
                }
            }
            LRESULT(0)
        }
        crate::tray::WM_APP_TRAY_NOTIFY => {
            let event = lparam.0 as u32;
            if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                crate::settings::show_settings_window();
            } else if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                crate::tray::show_tray_menu();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_OSD_HIDE {
                let _ = KillTimer(Some(hwnd), TIMER_OSD_HIDE);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OsdWindow;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                // Clean up GDI resources
                let osd = &*ptr;
                let _ = SelectObject(osd.mem_dc, osd.old_bitmap);
                let _ = DeleteObject(osd.hbitmap.into());
                let _ = DeleteObject(osd.font_title.into());
                let _ = DeleteObject(osd.font_percent.into());
                let _ = DeleteDC(osd.mem_dc);
                drop(Box::from_raw(ptr));
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
