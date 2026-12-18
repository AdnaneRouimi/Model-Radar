//! Win32 window, layered presentation, interactions and refresh orchestration.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use tiny_skia::Pixmap;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS, HDC, HGDIOBJ, AC_SRC_ALPHA,
    AC_SRC_OVER,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateIconIndirect, CreateWindowExW, ASFW_ANY, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetMessageW, GetShellWindow, GetSystemMetrics, GetWindowRect, IsIconic, KillTimer, LoadCursorW,
    PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW, SetCursor, SetTimer,
    SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, UpdateLayeredWindow,
    CS_DBLCLKS, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTRIGHT, HTTOP,
    HTTOPLEFT, HTTOPRIGHT, HTTRANSPARENT, HWND_BOTTOM, HWND_TOP, ICONINFO, ICON_BIG, ICON_SMALL,
    IDC_ARROW, IDC_HAND, MINMAXINFO, MSG, SC_MAXIMIZE, SC_MINIMIZE, SM_CXSCREEN, SM_CYSCREEN,
    SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOWNOACTIVATE,
    SW_MINIMIZE, ULW_ALPHA, WA_INACTIVE, WINDOWPOS, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED,
    WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_EXITSIZEMOVE, WM_GETMINMAXINFO,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCHITTEST,
    WM_SETCURSOR, WM_SETICON, WM_SIZE, WM_SYSCOMMAND, WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSEXW,
    WS_EX_APPWINDOW, WS_EX_LAYERED, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

use crate::model::{
    build_free_rows, build_prompt, compute_changes, config_rows, date_key, go_plan_count,
    parse_api, parse_config, should_refresh, stamp_text, wanted_providers, Change, ConfigData,
    ConfigRow, FreeRow, Persisted, PromptInput, Snapshot,
};
use crate::pix::Fonts;
use crate::platform;
use crate::render::{
    hit_test, layout_for, provider_at, render, render_icon, sorted_indices, window, Hit, Layout,
    UsageState, View, DEFAULT_H, DEFAULT_W, MAX_H, MAX_W, MIN_H, MIN_W, SHADOW_M, TAB_COUNT,
};
use crate::usage;

const WM_APP_RESULT: u32 = WM_APP + 1;
const WM_APP_USAGE: u32 = WM_APP + 2;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TME_LEAVE: u32 = 0x0002;
const SIZE_MINIMIZED: u32 = 1;
const TIMER_ID: usize = 1;
const TIMER_MS: u32 = 60_000;
const TIMER_COPY: usize = 2;
const COPY_FEEDBACK_SECS: u64 = 20;
const HTTP_HOST: &str = "models.dev";
const HTTP_PATH: &str = "/api.json";

static APP: AtomicPtr<App> = AtomicPtr::new(ptr::null_mut());

pub fn enable_dpi_awareness() {
    unsafe {
        SetProcessDpiAwarenessContext(-4isize as _);
    }
}

fn work_area() -> RECT {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut RECT as *mut c_void, 0);
    }
    if r.right <= r.left || r.bottom <= r.top {
        r.right = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        r.bottom = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    }
    r
}

fn shadow_px(scale: f32) -> i32 {
    (SHADOW_M * scale).round() as i32
}

fn outer_from_logical(size: (f32, f32), scale: f32) -> (u32, u32) {
    (
        (size.0 * scale).round().max(64.0) as u32,
        (size.1 * scale).round().max(64.0) as u32,
    )
}

// ---------------------------------------------------------------------------
// Layered surface (DIB section + UpdateLayeredWindow)
// ---------------------------------------------------------------------------

struct Surface {
    memdc: HDC,
    hbmp: *mut c_void,
    old: HGDIOBJ,
    bits: *mut u8,
    w: u32,
    h: u32,
}

impl Surface {
    fn new(w: u32, h: u32) -> Option<Surface> {
        unsafe {
            let memdc = CreateCompatibleDC(ptr::null_mut());
            if memdc.is_null() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0, // BI_RGB
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [windows_sys::Win32::Graphics::Gdi::RGBQUAD {
                    rgbBlue: 0,
                    rgbGreen: 0,
                    rgbRed: 0,
                    rgbReserved: 0,
                }],
            };
            let mut bits: *mut c_void = ptr::null_mut();
            let hbmp = CreateDIBSection(
                memdc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                ptr::null_mut(),
                0,
            );
            if hbmp.is_null() || bits.is_null() {
                let _ = DeleteDC(memdc);
                return None;
            }
            let old = SelectObject(memdc, hbmp);
            Some(Surface {
                memdc,
                hbmp,
                old,
                bits: bits as *mut u8,
                w,
                h,
            })
        }
    }

    fn present(&self, hwnd: HWND, pixmap: &Pixmap, x: i32, y: i32) {
        if pixmap.width() != self.w || pixmap.height() != self.h {
            return;
        }
        let src = pixmap.data();
        let dst = unsafe {
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize)
        };
        // tiny-skia gives premultiplied RGBA; GDI wants premultiplied BGRA.
        for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
        let pt_dst = POINT { x, y };
        let size = SIZE {
            cx: self.w as i32,
            cy: self.h as i32,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                ptr::null_mut(),
                &pt_dst,
                &size,
                self.memdc,
                &pt_src,
                0,
                &blend,
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.memdc, self.old);
            DeleteObject(self.hbmp);
            DeleteDC(self.memdc);
        }
    }
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

struct App {
    hwnd: HWND,
    scale: f32,
    outer_w: u32,
    outer_h: u32,
    /// Outer window size in logical units (card + shadow margin), DPI independent.
    size_log: (f32, f32),
    pos: (i32, i32),
    layout: Layout,
    persisted: Persisted,
    config: ConfigData,
    rows: Vec<ConfigRow>,
    free_rows: Vec<FreeRow>,
    tab: usize,
    /// Scroll position (first visible row) of the Config and Free lists.
    row_offset: [usize; 2],
    /// Provider key the list is currently sorted by ("" = natural order). Toggled by
    /// clicking a provider abbreviation block in the first column of a row.
    sort_provider: String,
    /// Provider keys of the rows currently on screen, per tab (Config, Free); used by
    /// hit-testing the abbreviation blocks.
    visible_providers: [Vec<String>; 2],
    /// Subscription / free-tier usage for the Usage tab.
    usage: UsageState,
    /// Live Usage rows produced by the background refresh thread.
    usage_pending: Arc<Mutex<Option<usage::LiveUsage>>>,
    usage_fetching: bool,
    usage_fetched_unix: i64,
    /// Model ids that the Go usage endpoint reports as uncapped (∞ badge).
    unlimited: Vec<String>,
    hover: Hit,
    updating: bool,
    offline: bool,
    dragging: bool,
    drag_origin: (i32, i32),
    drag_start_pos: (i32, i32),
    tracking_mouse: bool,
    active: bool,
    minimized: bool,
    ready: bool,
    fonts: Fonts,
    surface: Option<Surface>,
    pending: Arc<Mutex<Option<Result<Snapshot, String>>>>,
    cfg_raw: Option<String>,
    cfg_loaded: bool,
    state_path: PathBuf,
    config_path: PathBuf,
    /// Unix seconds when the prompt was last copied (drives the "COPIED!" feedback).
    prompt_copied_at: Option<i64>,
}

impl App {
    fn new() -> App {
        let state_path = platform::state_path();
        let persisted = Persisted::load(&state_path);
        let offline = persisted.snapshot.is_some()
            && persisted.last_attempt_unix > persisted.last_success_unix;
        let mut app = App {
            hwnd: ptr::null_mut(),
            scale: 1.0,
            outer_w: 0,
            outer_h: 0,
            size_log: (DEFAULT_W + 2.0 * SHADOW_M, DEFAULT_H + 2.0 * SHADOW_M),
            pos: (0, 0),
            layout: Layout::new(DEFAULT_W, DEFAULT_H),
            persisted,
            config: ConfigData::default(),
            rows: Vec::new(),
            free_rows: Vec::new(),
            tab: 0,
            row_offset: [0; 2],
            sort_provider: String::new(),
            visible_providers: [Vec::new(), Vec::new()],
            usage: UsageState::default(),
            usage_pending: Arc::new(Mutex::new(None)),
            usage_fetching: false,
            usage_fetched_unix: 0,
            unlimited: Vec::new(),
            hover: Hit::None,
            updating: false,
            offline,
            dragging: false,
            drag_origin: (0, 0),
            drag_start_pos: (0, 0),
            tracking_mouse: false,
            active: false,
            minimized: false,
            ready: false,
            fonts: Fonts::load(),
            surface: None,
            pending: Arc::new(Mutex::new(None)),
            cfg_raw: None,
            cfg_loaded: false,
            state_path,
            config_path: platform::config_path(),
            prompt_copied_at: None,
        };
        app.reload_config_quiet();
        app
    }

    fn card_w_px(&self) -> i32 {
        self.outer_w as i32 - 2 * shadow_px(self.scale)
    }
    fn card_h_px(&self) -> i32 {
        self.outer_h as i32 - 2 * shadow_px(self.scale)
    }

    /// Recompute physical outer size + layout from `size_log` and `scale`.
    fn apply_size_log(&mut self) {
        let (ow, oh) = outer_from_logical(self.size_log, self.scale);
        self.outer_w = ow;
        self.outer_h = oh;
        self.layout = layout_for(self.scale, ow, oh);
        self.clamp_scroll();
    }

    fn default_pos(&self) -> (i32, i32) {
        let work = work_area();
        let sp = shadow_px(self.scale);
        let margin = (12.0 * self.scale).round() as i32;
        let card_w = self.card_w_px();
        (work.right - margin - card_w - sp, work.top + margin - sp)
    }

    fn setup_geometry(&mut self) {
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        self.scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let work = work_area();
        let min_log = (MIN_W + 2.0 * SHADOW_M, MIN_H + 2.0 * SHADOW_M);
        let max_log = (MAX_W + 2.0 * SHADOW_M, MAX_H + 2.0 * SHADOW_M);
        let work_log_w = (work.right - work.left) as f32 / self.scale;
        let work_log_h = (work.bottom - work.top) as f32 / self.scale;
        let saved = self
            .persisted
            .size
            .and_then(|s| if s.len() == 2 && s[0] > 0.0 && s[1] > 0.0 { Some((s[0], s[1])) } else { None });
        let (mut ow, mut oh) = saved.unwrap_or((DEFAULT_W + 2.0 * SHADOW_M, DEFAULT_H + 2.0 * SHADOW_M));
        ow = ow.clamp(min_log.0, max_log.0).min(work_log_w.max(min_log.0));
        oh = oh.clamp(min_log.1, max_log.1).min(work_log_h.max(min_log.1));
        self.size_log = (ow, oh);
        self.apply_size_log();

        let default_pos = self.default_pos();
        let saved_pos = self
            .persisted
            .pos
            .map(|p| (p[0], p[1]))
            .filter(|p| self.pos_visible(*p, &work));
        self.pos = saved_pos.unwrap_or(default_pos);
        self.surface = Surface::new(self.outer_w, self.outer_h);
    }

    fn pos_visible(&self, p: (i32, i32), work: &RECT) -> bool {
        let sp = shadow_px(self.scale);
        let cw = self.card_w_px();
        let ch = self.card_h_px();
        let m = (60.0 * self.scale).round() as i32;
        let mx = m.min(cw - 1).min(140);
        let my = m.min(ch - 1).min(80);
        let x = p.0 + sp;
        let y = p.1 + sp;
        x + cw > work.left + mx
            && x + mx < work.right
            && y + ch > work.top + my
            && y + my < work.bottom
    }

    fn clamp_pos(&self, p: (i32, i32)) -> (i32, i32) {
        let work = work_area();
        let sp = shadow_px(self.scale);
        let cw = self.card_w_px();
        let ch = self.card_h_px();
        let _ = ch;
        let mx = (60.0 * self.scale).round() as i32;
        let min_x = work.left - cw + mx.min(cw - 1);
        let max_x = work.right - mx.min(cw - 1);
        let min_y = work.top + (4.0 * self.scale).round() as i32;
        let max_y = work.bottom - (48.0 * self.scale).round() as i32;
        let cx = (p.0 + sp).clamp(min_x, max_x.max(min_x));
        let cy = (p.1 + sp).clamp(min_y, max_y.max(min_y));
        (cx - sp, cy - sp)
    }

    fn reclassify(&mut self) {
        let snap = self.persisted.snapshot.as_ref();
        let prev = self.persisted.prev_snapshot.as_ref();
        self.rows = config_rows(&self.config, snap, prev);
        self.free_rows = match snap {
            Some(s) => build_free_rows(s, &self.persisted.changes),
            None => Vec::new(),
        };
        self.apply_unlimited();
        self.refresh_usage();
        self.clamp_scroll();
    }

    /// Marks free rows (and config rows) whose model has no monthly Go cap.
    fn apply_unlimited(&mut self) {
        let unlimited = self.unlimited.clone();
        let is_unlimited = |id: &str| unlimited.iter().any(|u| u == id);
        for row in &mut self.free_rows {
            row.is_unlimited = is_unlimited(&row.model);
        }
        for row in &mut self.rows {
            if row.alert || !is_unlimited(&row.model) {
                continue;
            }
            row.note = Some(match row.note.take() {
                Some(n) if !n.is_empty() => format!("{n} · unlimited"),
                _ => "unlimited".into(),
            });
        }
    }

    /// Total number of rows in a tab's list (tab 0 = Config, 1 = Free).
    fn filtered_total(&self, tab: usize) -> usize {
        if tab == 0 {
            self.rows.len()
        } else {
            self.free_rows.len()
        }
    }

    fn clamp_scroll(&mut self) {
        for tab in 0..2 {
            let max = self.filtered_total(tab).saturating_sub(self.layout.rows_visible(tab));
            if self.row_offset[tab] > max {
                self.row_offset[tab] = max;
            }
        }
    }

    /// Provider keys of the rows currently visible on screen for a tab, top to bottom.
    fn compute_visible_providers(&self) -> [Vec<String>; 2] {
        let mut out: [Vec<String>; 2] = [Vec::new(), Vec::new()];
        let cfg_prov: Vec<String> = self.rows.iter().map(|r| r.provider.clone()).collect();
        let cfg_order = sorted_indices(cfg_prov.len(), |i| cfg_prov[i].clone(), &self.sort_provider);
        let vis0 = self.layout.rows_visible(0);
        let (off0, cnt0) = window(cfg_order.len(), vis0, self.row_offset[0]);
        out[0] = cfg_order[off0..off0 + cnt0].iter().map(|i| cfg_prov[*i].clone()).collect();
        let free_prov: Vec<String> = self.free_rows.iter().map(|f| f.provider.clone()).collect();
        let free_order = sorted_indices(free_prov.len(), |i| free_prov[i].clone(), &self.sort_provider);
        let vis1 = self.layout.rows_visible(1);
        let (off1, cnt1) = window(free_order.len(), vis1, self.row_offset[1]);
        out[1] = free_order[off1..off1 + cnt1].iter().map(|i| free_prov[*i].clone()).collect();
        out
    }

    /// Recomputes the Usage tab model from the catalog snapshot, keeping the
    /// last live numbers from the usage endpoint.
    fn refresh_usage(&mut self) {
        let snap = self.persisted.snapshot.as_ref();
        let go = self.usage.go.clone();
        let free = self.usage.free.clone();
        let balance = self.usage.balance.clone();
        let mut u = UsageState::default();
        u.go_plan_count = go_plan_count(snap);
        // The real reset follows the billing cycle and comes from the usage
        // endpoint; without live numbers the row just says "resets monthly".
        u.go_reset_hint = String::new();
        u.free_models = self.free_rows.iter().filter(|f| f.provider == "opencode").count();
        u.go = go;
        u.free = free;
        u.balance = balance;
        self.usage = u;
    }

    /// Starts a background refresh of the Usage tab (token + Go endpoint +
    /// today's free request count), at most every five minutes.
    fn maybe_start_usage_fetch(&mut self) {
        if self.usage_fetching || self.hwnd.is_null() {
            return;
        }
        let now = platform::unix_now();
        if self.usage_fetched_unix != 0 && now - self.usage_fetched_unix < 300 {
            return;
        }
        self.usage_fetched_unix = now;
        self.usage_fetching = true;
        let free_ids: Vec<String> = self
            .free_rows
            .iter()
            .filter(|f| f.provider == "opencode")
            .map(|f| f.model.clone())
            .collect();
        let pending = self.usage_pending.clone();
        if let Ok(mut slot) = pending.lock() {
            *slot = None;
        }
        let hwnd_bits = self.hwnd as isize;
        thread::spawn(move || {
            let rows = usage::collect(free_ids);
            if let Ok(mut slot) = pending.lock() {
                *slot = Some(rows);
            }
            unsafe {
                PostMessageW(hwnd_bits as HWND, WM_APP_USAGE, 0, 0);
            }
        });
    }

    fn on_usage(&mut self) {
        self.usage_fetching = false;
        let rows = self.usage_pending.lock().ok().and_then(|mut g| g.take());
        if let Some(live) = rows {
            self.usage.go = live.go;
            self.usage.free = live.free;
            self.usage.balance = live.balance;
            self.unlimited = live.unlimited;
            // Rebuild the rows so the ∞ badge / "unlimited" note appear at once.
            self.reclassify();
            self.redraw();
        }
    }

    fn reload_config_quiet(&mut self) -> bool {
        let raw = std::fs::read_to_string(&self.config_path).ok();
        if self.cfg_loaded && raw == self.cfg_raw {
            return false;
        }
        self.cfg_loaded = true;
        let changed = raw != self.cfg_raw;
        self.cfg_raw = raw.clone();
        self.config = match raw {
            Some(text) => match parse_config(&text) {
                Ok(c) => c,
                Err(e) => ConfigData {
                    error: Some(e),
                    ..ConfigData::default()
                },
            },
            None => ConfigData {
                error: Some("opencode.json was not found".into()),
                ..ConfigData::default()
            },
        };
        self.reclassify();
        changed
    }

    fn redraw(&mut self) {
        if self.hwnd.is_null() || self.outer_w == 0 || self.minimized {
            return;
        }
        self.clamp_scroll();
        self.visible_providers = self.compute_visible_providers();
        let view = View {
            tab: self.tab,
            hover: self.hover,
            updating: self.updating,
            offline: self.offline,
            persisted: &self.persisted,
            config: &self.config,
            rows: &self.rows,
            free_rows: &self.free_rows,
            copied_ago: self.copied_ago(),
            sort_provider: &self.sort_provider,
            row_offset: self.row_offset,
            usage: &self.usage,
        };
        let pixmap = render(&view, &self.fonts, self.scale, self.outer_w, self.outer_h);
        let need_new = match &self.surface {
            Some(s) => s.w != self.outer_w || s.h != self.outer_h,
            None => true,
        };
        if need_new {
            self.surface = Surface::new(self.outer_w, self.outer_h);
        }
        if let Some(s) = &self.surface {
            s.present(self.hwnd, &pixmap, self.pos.0, self.pos.1);
        }
    }

    // ---- prompt copy ----

    fn copied_ago(&self) -> Option<u64> {
        let t = self.prompt_copied_at?;
        let elapsed = platform::unix_now() - t;
        if (0..COPY_FEEDBACK_SECS as i64).contains(&elapsed) {
            Some(elapsed as u64)
        } else {
            None
        }
    }

    /// Builds the "grill me" prompt for OpenCode and puts it on the clipboard.
    fn copy_prompt(&mut self) -> bool {
        let now = platform::local_now();
        let today = date_key(now.year, now.month, now.day);
        let path_str = self.config_path.to_string_lossy().to_string();
        let file_name = self
            .config_path
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_else(|| path_str.clone());
        let cfg = match std::fs::read_to_string(&self.config_path) {
            Ok(text) => parse_config(&text).unwrap_or_else(|e| ConfigData {
                error: Some(e),
                ..ConfigData::default()
            }),
            Err(_) => self.config.clone(),
        };
        let prompt = build_prompt(&PromptInput {
            today: &today,
            config_file: &file_name,
            config_file_path: &path_str,
            config: &cfg,
            persisted: &self.persisted,
            free_rows: &self.free_rows,
            wishlist: "",
        });
        let ok = set_clipboard_text(self.hwnd, &prompt);
        if ok {
            self.prompt_copied_at = Some(platform::unix_now());
            // Tick every second for ~20 s so the countdown updates and then clears itself.
            unsafe {
                SetTimer(self.hwnd, TIMER_COPY, 1000, None);
            }
            self.redraw();
        }
        ok
    }

    fn copy_tick(&mut self) {
        if self.copied_ago().is_none() {
            self.prompt_copied_at = None;
            unsafe {
                KillTimer(self.hwnd, TIMER_COPY);
            }
            self.redraw();
        } else {
            self.redraw();
        }
    }

    // ---- refresh ----

    fn start_fetch(&mut self) {
        if self.updating {
            return;
        }
        self.updating = true;
        let tracked: BTreeSet<String> = wanted_providers(&self.config);
        let pending = self.pending.clone();
        if let Ok(mut slot) = pending.lock() {
            *slot = None;
        }
        let hwnd_bits = self.hwnd as isize;
        thread::spawn(move || {
            let res = fetch_snapshot(&tracked);
            if let Ok(mut slot) = pending.lock() {
                *slot = Some(res);
            }
            unsafe {
                PostMessageW(hwnd_bits as HWND, WM_APP_RESULT, 0, 0);
            }
        });
        self.redraw();
    }

    fn on_result(&mut self) {
        let res = self.pending.lock().ok().and_then(|mut g| g.take());
        let Some(res) = res else {
            return;
        };
        self.updating = false;
        let now = platform::local_now();
        let now_unix = platform::unix_now();
        let today = date_key(now.year, now.month, now.day);
        self.persisted.last_attempt_unix = now_unix;
        match res {
            Ok(snap) => {
                let tracked: Vec<String> = wanted_providers(&self.config).into_iter().collect();
                let prev = self.persisted.snapshot.clone();
                let baseline = match &prev {
                    Some(p) if !p.providers.is_empty() => false,
                    _ => true,
                };
                let changes: Vec<Change> = match &prev {
                    Some(p) if !p.providers.is_empty() => compute_changes(p, &snap),
                    _ => Vec::new(),
                };
                self.persisted.prev_snapshot = prev;
                self.persisted.snapshot = Some(snap);
                self.persisted.tracked = tracked;
                self.persisted.last_fetch_date = today;
                self.persisted.last_fetch_stamp =
                    stamp_text(now.year, now.month, now.day, now.hour, now.minute);
                self.persisted.last_success_unix = now_unix;
                self.persisted.changes = changes;
                self.persisted.baseline_only = baseline;
                self.offline = false;
                self.reclassify();
                self.persisted.save(&self.state_path);
            }
            Err(_e) => {
                self.offline = true;
                self.persisted.save(&self.state_path);
            }
        }
        self.redraw();
    }

    fn tick(&mut self) {
        self.reload_config_quiet();
        self.maybe_start_usage_fetch();
        let now = platform::local_now();
        let tracked = wanted_providers(&self.config);
        let today = date_key(now.year, now.month, now.day);
        if !self.updating && should_refresh(&self.persisted, &tracked, &today, platform::unix_now()) {
            self.start_fetch();
        }
    }

    // ---- input helpers ----

    fn logical_from_client(&self, lparam: LPARAM) -> (f32, f32) {
        let px = (lparam & 0xffff) as i16 as f32;
        let py = ((lparam >> 16) & 0xffff) as i16 as f32;
        let sp = shadow_px(self.scale) as f32;
        ((px - sp) / self.scale, (py - sp) / self.scale)
    }

    fn hit_from_client(&self, lparam: LPARAM) -> Hit {
        let (lx, ly) = self.logical_from_client(lparam);
        if lx < 0.0 || ly < 0.0 || lx > self.layout.w || ly > self.layout.h {
            return Hit::None;
        }
        hit_test(&self.layout, lx, ly)
    }

    fn cursor_for(hit: Hit) -> *mut c_void {
        let id = match hit {
            Hit::Close | Hit::Minimize | Hit::Refresh | Hit::Prompt | Hit::Tab(_) => IDC_HAND,
            _ => IDC_ARROW,
        };
        unsafe { LoadCursorW(ptr::null_mut(), id) }
    }

    fn save_layout(&mut self) {
        self.persisted.pos = Some([self.pos.0, self.pos.1]);
        self.persisted.size = Some([self.size_log.0, self.size_log.1]);
        self.persisted.save(&self.state_path);
    }

    fn sync_from_window(&mut self) {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            GetWindowRect(self.hwnd, &mut r);
        }
        let ow = (r.right - r.left) as u32;
        let oh = (r.bottom - r.top) as u32;
        if ow < 32 || oh < 32 || self.scale <= 0.0 {
            return;
        }
        if (ow, oh) != (self.outer_w, self.outer_h) || (r.left, r.top) != self.pos {
            self.pos = (r.left, r.top);
            self.outer_w = ow;
            self.outer_h = oh;
            self.size_log = (ow as f32 / self.scale, oh as f32 / self.scale);
            self.layout = layout_for(self.scale, ow, oh);
            self.clamp_scroll();
            self.hover = Hit::None;
        }
    }
}

/// Puts Unicode text on the clipboard (retrying briefly if another app holds it open).
fn set_clipboard_text(hwnd: HWND, text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    unsafe {
        let mut opened = false;
        for _ in 0..8 {
            if OpenClipboard(hwnd) != 0 {
                opened = true;
                break;
            }
            thread::sleep(std::time::Duration::from_millis(15));
        }
        if !opened {
            return false;
        }
        let ok = (|| {
            if EmptyClipboard() == 0 {
                return false;
            }
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if hmem.is_null() {
                return false;
            }
            let dst = GlobalLock(hmem) as *mut u16;
            if dst.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            GlobalUnlock(hmem);
            // CF_UNICODETEXT = 13. After SetClipboardData succeeds the system owns hmem.
            SetClipboardData(13, hmem) != std::ptr::null_mut()
        })();
        CloseClipboard();
        ok
    }
}

fn fetch_snapshot(tracked: &BTreeSet<String>) -> Result<Snapshot, String> {
    let body = platform::http_get(HTTP_HOST, HTTP_PATH)?;
    let text = String::from_utf8(body).map_err(|_| "models.dev response is not UTF-8".to_string())?;
    parse_api(&text, tracked)
}

/// Builds a taskbar/titlebar icon from the pixel radar logo at `size` px.
fn make_icon(app: &App, size: u32) -> *mut c_void {
    let pix = render_icon(&app.fonts, size);
    unsafe {
        let memdc = CreateCompatibleDC(ptr::null_mut());
        if memdc.is_null() {
            return ptr::null_mut();
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                biHeight: -(size as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [windows_sys::Win32::Graphics::Gdi::RGBQUAD {
                rgbBlue: 0,
                rgbGreen: 0,
                rgbRed: 0,
                rgbReserved: 0,
            }],
        };
        let mut bits: *mut c_void = ptr::null_mut();
        let hbm_color = CreateDIBSection(
            memdc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            ptr::null_mut(),
            0,
        );
        if hbm_color.is_null() || bits.is_null() {
            DeleteDC(memdc);
            return ptr::null_mut();
        }
        let src = pix.data();
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (size * size * 4) as usize);
        // Logo pixels are fully opaque or fully transparent, so plain BGRA + alpha works.
        for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            if s[3] == 255 {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            } else {
                d[0] = 0;
                d[1] = 0;
                d[2] = 0;
                d[3] = 0;
            }
        }
        let mask_bytes = ((size as usize + 15) / 16) * 2 * size as usize;
        let mask = vec![0u8; mask_bytes];
        let hbm_mask = CreateBitmap(
            size as i32,
            size as i32,
            1,
            1,
            mask.as_ptr() as *const c_void,
        );
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = CreateIconIndirect(&info);
        DeleteObject(hbm_color);
        if !hbm_mask.is_null() {
            DeleteObject(hbm_mask);
        }
        DeleteDC(memdc);
        hicon
    }
}

// ---------------------------------------------------------------------------
// Window procedure
// ---------------------------------------------------------------------------

#[inline]
fn ht(code: u32) -> LRESULT {
    (code as i32) as LRESULT
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = APP.load(Ordering::Relaxed);
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = unsafe { &mut *ptr };

    match msg {
        WM_NCCALCSIZE => {
            if wparam != 0 {
                // Entire window rect is client area; we paint our own frame.
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_GETMINMAXINFO => {
            let mmi = unsafe { &mut *(lparam as *mut MINMAXINFO) };
            let min_w = ((MIN_W + 2.0 * SHADOW_M) * app.scale).round() as i32;
            let min_h = ((MIN_H + 2.0 * SHADOW_M) * app.scale).round() as i32;
            mmi.ptMinTrackSize.x = min_w;
            mmi.ptMinTrackSize.y = min_h;
            let work = work_area();
            let ww = (work.right - work.left).max(min_w);
            let wh = (work.bottom - work.top).max(min_h);
            mmi.ptMaxTrackSize.x = ww;
            mmi.ptMaxTrackSize.y = wh;
            mmi.ptMaxSize.x = ww;
            mmi.ptMaxSize.y = wh;
            0
        }
        WM_NCHITTEST => {
            let sx = (lparam & 0xffff) as i16 as i32;
            let sy = ((lparam >> 16) & 0xffff) as i16 as i32;
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            unsafe {
                GetWindowRect(hwnd, &mut r);
            }
            let x = sx - r.left;
            let y = sy - r.top;
            let sp = shadow_px(app.scale);
            let cw = app.outer_w as i32 - 2 * sp;
            let ch = app.outer_h as i32 - 2 * sp;
            let cx = x - sp;
            let cy = y - sp;
            if cx < 0 || cy < 0 || cx >= cw || cy >= ch {
                // Click through the transparent shadow margin.
                return HTTRANSPARENT as LRESULT;
            }
            let edge = (5.0 * app.scale).round() as i32;
            let grip = (22.0 * app.scale).round() as i32;
            if cx >= cw - grip && cy >= ch - grip {
                return ht(HTBOTTOMRIGHT);
            }
            let left = cx < edge;
            let right = cx >= cw - edge;
            let top = cy < edge;
            let bottom = cy >= ch - edge;
            let code = if top && left {
                HTTOPLEFT
            } else if top && right {
                HTTOPRIGHT
            } else if bottom && left {
                HTBOTTOMLEFT
            } else if bottom && right {
                HTBOTTOMRIGHT
            } else if left {
                HTLEFT
            } else if right {
                HTRIGHT
            } else if top {
                HTTOP
            } else if bottom {
                HTBOTTOM
            } else {
                return ht(HTCLIENT);
            };
            ht(code)
        }
        WM_WINDOWPOSCHANGING => {
            let wp = lparam as *mut WINDOWPOS;
            if !wp.is_null() {
                let wp = unsafe { &mut *wp };
                if (wp.flags & SWP_NOZORDER) == 0 {
                    wp.hwndInsertAfter = if app.active { HWND_TOP } else { HWND_BOTTOM };
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            let code = (wparam & 0xffff) as u32;
            if code == WA_INACTIVE {
                app.active = false;
                // Let any other app activate while we own the foreground; otherwise the
                // system would hand activation straight back to us when one is clicked.
                unsafe {
                    AllowSetForegroundWindow(ASFW_ANY);
                }
                if app.ready && unsafe { IsIconic(hwnd) } == 0 {
                    // Drop back to the desktop (above the shell view, below real apps).
                    let desk = unsafe { GetShellWindow() };
                    let after = if desk.is_null() { HWND_BOTTOM } else { desk };
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            after,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
            } else {
                app.active = true;
                if app.ready && unsafe { IsIconic(hwnd) } == 0 {
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            HWND_TOP,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SIZE => {
            if !app.ready {
                return 0;
            }
            if wparam as u32 == SIZE_MINIMIZED {
                app.minimized = true;
                app.hover = Hit::None;
                if app.copied_ago().is_none() {
                    app.prompt_copied_at = None;
                    unsafe {
                        KillTimer(hwnd, TIMER_COPY);
                    }
                }
                return 0;
            }
            app.minimized = false;
            app.sync_from_window();
            app.redraw();
            0
        }
        WM_EXITSIZEMOVE => {
            app.sync_from_window();
            app.save_layout();
            0
        }
        WM_SYSCOMMAND => {
            let cmd = (wparam & 0xfff0) as u32;
            if cmd == SC_MAXIMIZE {
                return 0;
            }
            if cmd == SC_MINIMIZE {
                unsafe {
                    ShowWindow(hwnd, SW_MINIMIZE);
                }
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            if app.dragging {
                let mut p = POINT { x: 0, y: 0 };
                unsafe {
                    GetCursorPos(&mut p);
                }
                let dx = p.x - app.drag_origin.0;
                let dy = p.y - app.drag_origin.1;
                let target = app.clamp_pos((app.drag_start_pos.0 + dx, app.drag_start_pos.1 + dy));
                if target != app.pos {
                    app.pos = target;
                    let after = if app.active { HWND_TOP } else { HWND_BOTTOM };
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            after,
                            target.0,
                            target.1,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
                return 0;
            }
            if !app.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    TrackMouseEvent(&mut tme);
                    SetCursor(App::cursor_for(app.hover));
                }
                app.tracking_mouse = true;
            }
            let hit = app.hit_from_client(lparam);
            if hit != app.hover {
                app.hover = hit;
                unsafe {
                    SetCursor(App::cursor_for(hit));
                }
                app.redraw();
            }
            0
        }
        WM_MOUSELEAVE => {
            app.tracking_mouse = false;
            if app.hover != Hit::None && !app.dragging {
                app.hover = Hit::None;
                app.redraw();
            }
            0
        }
        WM_SETCURSOR => {
            if (lparam & 0xffff) as u32 == HTCLIENT {
                unsafe {
                    SetCursor(App::cursor_for(app.hover));
                }
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let hit = app.hit_from_client(lparam);
            app.hover = hit;
            match hit {
                Hit::Close => {
                    unsafe {
                        DestroyWindow(hwnd);
                    }
                }
                Hit::Minimize => {
                    app.hover = Hit::None;
                    unsafe {
                        ShowWindow(hwnd, SW_MINIMIZE);
                    }
                }
                Hit::Refresh => {
                    app.reload_config_quiet();
                    if !app.updating {
                        app.start_fetch();
                    } else {
                        app.redraw();
                    }
                }
                Hit::Prompt => {
                    app.reload_config_quiet();
                    if !app.copy_prompt() {
                        app.redraw();
                    }
                }
                Hit::Tab(i) => {
                    if i < TAB_COUNT {
                        app.tab = i;
                        app.redraw();
                    }
                }
                Hit::Drag => {
                    let mut p = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut p);
                        SetCapture(hwnd);
                    }
                    app.dragging = true;
                    app.drag_origin = (p.x, p.y);
                    app.drag_start_pos = app.pos;
                    app.redraw();
                }
                Hit::Body => {
                    // Config / Free list rows: the provider abbreviation block in the first
                    // column sorts by that provider; clicking it again clears the sort.
                    if app.tab < 2 {
                        let (lx, ly) = app.logical_from_client(lparam);
                        let top = app.layout.list_top();
                        let rh = app.layout.row_h(app.tab);
                        let visible = app.visible_providers[app.tab].clone();
                        if let Some(prov) = provider_at(&app.layout, &visible, top, rh, lx, ly) {
                            if app.sort_provider == prov {
                                app.sort_provider.clear();
                            } else {
                                app.sort_provider = prov;
                            }
                            app.row_offset = [0, 0];
                            app.redraw();
                        }
                    }
                }
                _ => {}
            }
            0
        }
        WM_LBUTTONUP => {
            if app.dragging {
                app.dragging = false;
                unsafe {
                    ReleaseCapture();
                }
                app.save_layout();
                app.redraw();
            }
            0
        }
        WM_CAPTURECHANGED => {
            if app.dragging {
                app.dragging = false;
                app.save_layout();
                app.redraw();
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = (((wparam >> 16) & 0xffff) as i16 as i32) / 120;
            if delta != 0 {
                let tab = app.tab;
                if tab < 2 {
                    let total = app.filtered_total(tab);
                    let max = total.saturating_sub(app.layout.rows_visible(tab));
                    let cur = app.row_offset[tab] as i32;
                    let next = (cur - delta).clamp(0, max as i32) as usize;
                    if next != app.row_offset[tab] {
                        app.row_offset[tab] = next;
                        app.redraw();
                    }
                }
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_ID {
                app.tick();
            } else if wparam == TIMER_COPY {
                app.copy_tick();
            }
            0
        }
        WM_APP_RESULT => {
            app.on_result();
            0
        }
        WM_APP_USAGE => {
            app.on_usage();
            0
        }
        WM_DPICHANGED => {
            // Keep the card's top-left corner where it was before the DPI change.
            let old_sp = shadow_px(app.scale);
            let card_x = app.pos.0 + old_sp;
            let card_y = app.pos.1 + old_sp;
            let dpi = unsafe { GetDpiForWindow(hwnd) };
            app.scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
            app.apply_size_log();
            let new_sp = shadow_px(app.scale);
            let target = app.clamp_pos((card_x - new_sp, card_y - new_sp));
            app.pos = target;
            let after = if app.active { HWND_TOP } else { HWND_BOTTOM };
            unsafe {
                SetWindowPos(
                    hwnd,
                    after,
                    target.0,
                    target.1,
                    app.outer_w as i32,
                    app.outer_h as i32,
                    SWP_NOACTIVATE,
                );
            }
            app.sync_from_window();
            app.redraw();
            app.save_layout();
            0
        }
        WM_DISPLAYCHANGE => {
            let work = work_area();
            if !app.pos_visible(app.pos, &work) {
                app.pos = app.default_pos();
                let after = if app.active { HWND_TOP } else { HWND_BOTTOM };
                unsafe {
                    SetWindowPos(
                        hwnd,
                        after,
                        app.pos.0,
                        app.pos.1,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
                app.redraw();
            }
            0
        }
        WM_CLOSE => {
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            unsafe {
                KillTimer(hwnd, TIMER_ID);
                KillTimer(hwnd, TIMER_COPY);
                PostQuitMessage(0);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// Entry point called from main
// ---------------------------------------------------------------------------

pub fn run() {
    unsafe {
        let hinstance = GetModuleHandleW(ptr::null());
        let class_name = platform::wide("ModelRadarWidget");
        let title = platform::wide("Model Radar");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        RegisterClassExW(&wc);

        let style = WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_SYSMENU;
        let ex_style = WS_EX_LAYERED | WS_EX_APPWINDOW;
        let hwnd = CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            title.as_ptr(),
            style,
            0,
            0,
            64,
            64,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }

        let mut app = Box::new(App::new());
        app.hwnd = hwnd;
        APP.store(&mut *app as *mut App, Ordering::Relaxed);

        let small = make_icon(&app, 16);
        if !small.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, small as LPARAM);
        }
        let big = make_icon(&app, 32);
        if !big.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, big as LPARAM);
        }

        app.setup_geometry();
        SetWindowPos(
            hwnd,
            HWND_BOTTOM,
            app.pos.0,
            app.pos.1,
            app.outer_w as i32,
            app.outer_h as i32,
            SWP_NOACTIVATE,
        );
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        app.ready = true;
        SetTimer(hwnd, TIMER_ID, TIMER_MS, None);

        app.tick();
        app.redraw();
        // Keep the boxed App alive; wndproc reaches it through `APP`.
        std::mem::forget(app);

        let mut msg = MSG {
            hwnd: ptr::null_mut(),
            message: 0,
            wParam: 0,
            lParam: 0,
            time: 0,
            pt: POINT { x: 0, y: 0 },
        };
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let ptr = APP.swap(ptr::null_mut(), Ordering::Relaxed);
        if !ptr.is_null() {
            drop(Box::from_raw(ptr));
        }
    }
}
