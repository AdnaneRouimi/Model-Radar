//! Pixel-art software renderer: every shape snaps to physical pixels, text uses
//! embedded pixel fonts, and the result is handed to UpdateLayeredWindow.

use ab_glyph::{point, Font, FontArc, PxScale, ScaleFont};
use tiny_skia::Pixmap;

use crate::model::{ChangeKind, ConfigData, ConfigRow, FreeRow, Persisted, Tone};
use crate::pix::{self, Fonts};

// ---------------------------------------------------------------------------
// Geometry (logical units: 96 DPI px, scaled by the monitor DPI)
// ---------------------------------------------------------------------------

/// Invisible margin around the card that holds the hard pixel shadow.
pub const SHADOW_M: f32 = 6.0;
/// Card size in logical px.
pub const DEFAULT_W: f32 = 440.0;
pub const DEFAULT_H: f32 = 400.0;
pub const MIN_W: f32 = 340.0;
pub const MIN_H: f32 = 280.0;
pub const MAX_W: f32 = 1200.0;
pub const MAX_H: f32 = 1000.0;

pub const TAB_COUNT: usize = 3;
pub const TAB_LABELS: [&str; 3] = ["CONFIG", "FREE", "USAGE"];
pub const ROW_H: [f32; 3] = [46.0, 30.0, 42.0];

const HEADER_H: f32 = 50.0;
const TABS_Y: f32 = 52.0;
const TABS_H: f32 = 26.0;
const FOOTER_H: f32 = 28.0;
const BTN: f32 = 26.0;
const PROMPT_STRIP_H: f32 = 24.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub w: f32,
    pub h: f32,
    pub panel: Rect,
    pub content: Rect,
    pub rows_right: f32,
    pub footer_y: f32,
    pub btn_close: Rect,
    pub btn_min: Rect,
    pub btn_refresh: Rect,
    /// Copy-for-OpenCode strip between the list panel and the footer.
    pub strip: Rect,
}

impl Layout {
    pub fn new(w: f32, h: f32) -> Layout {
        let w = w.max(MIN_W);
        let h = h.max(MIN_H);
        // The prompt copy is shown in a one-line strip above the footer (between the tabs).
        let strip = PROMPT_STRIP_H;
        let footer_y = h - 4.0 - FOOTER_H;
        let panel_y = TABS_Y + TABS_H + 6.0;
        let panel_bottom = (footer_y - 4.0 - strip).max(panel_y + 20.0);
        let panel_h = (panel_bottom - panel_y).max(20.0);
        let panel = Rect::new(8.0, panel_y, w - 16.0, panel_h);
        let content = Rect::new(14.0, panel_y + 4.0, w - 35.0, (panel_h - 8.0).max(10.0));
        let rows_right = w - 21.0;
        let strip_rect = Rect::new(8.0, panel_bottom + 4.0, w - 16.0, strip);

        let close = Rect::new(w - 10.0 - BTN, 11.0, BTN, BTN);
        let min = Rect::new(close.x - 3.0 - BTN, 11.0, BTN, BTN);
        let refresh = Rect::new(min.x - 3.0 - BTN, 11.0, BTN, BTN);

        Layout {
            w,
            h,
            panel,
            content,
            rows_right,
            footer_y,
            btn_close: close,
            btn_min: min,
            btn_refresh: refresh,
            strip: strip_rect,
        }
    }

    /// Top of the row list in the Config / Free tabs (the whole content area).
    pub fn list_top(&self) -> f32 {
        self.content.y
    }

    /// Height of the row list in the Config / Free tabs.
    pub fn list_h(&self) -> f32 {
        (self.content.bottom() - self.list_top()).max(1.0)
    }

    /// Row height for the Config (0) / Free (1) tab lists: fixed, so rows never stretch
    /// when filtering or enlarging the window.
    pub fn row_h(&self, tab: usize) -> f32 {
        ROW_H[tab.min(1)]
    }

    /// Number of rows visible in the Config (0) / Free (1) tab lists.
    pub fn rows_visible(&self, tab: usize) -> usize {
        let avail = self.list_h();
        ((avail / ROW_H[tab.min(1)]).floor() as usize).max(1)
    }

    pub fn tab(&self, i: usize) -> Rect {
        let gap = 4.0;
        let total = self.w - 20.0;
        let cell_w = (total - gap * (TAB_COUNT as f32 - 1.0)) / TAB_COUNT as f32;
        Rect::new(10.0 + i as f32 * (cell_w + gap), TABS_Y, cell_w, TABS_H)
    }
}

/// Layout for a physical outer window size at the given DPI scale.
pub fn layout_for(scale: f32, outer_w: u32, outer_h: u32) -> Layout {
    let sp = (SHADOW_M * scale).round() as i32;
    let cw = (outer_w as i32 - 2 * sp).max(1) as f32 / scale;
    let ch = (outer_h as i32 - 2 * sp).max(1) as f32 / scale;
    Layout::new(cw, ch)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    None,
    Close,
    Minimize,
    Refresh,
    Prompt,
    Tab(usize),
    Drag,
    Body,
}

/// Classify a point in logical card coordinates.
pub fn hit_test(l: &Layout, lx: f32, ly: f32) -> Hit {
    if l.btn_close.contains(lx, ly) {
        return Hit::Close;
    }
    if l.strip.contains(lx, ly) {
        return Hit::Prompt;
    }
    if l.btn_min.contains(lx, ly) {
        return Hit::Minimize;
    }
    if l.btn_refresh.contains(lx, ly) {
        return Hit::Refresh;
    }
    for i in 0..TAB_COUNT {
        if l.tab(i).contains(lx, ly) {
            return Hit::Tab(i);
        }
    }
    if ly >= 4.0 && ly <= HEADER_H && lx >= 4.0 && lx <= l.btn_refresh.x - 2.0 {
        return Hit::Drag;
    }
    Hit::Body
}

// ---------------------------------------------------------------------------
// Palette (retro console: deep navy, vivid arcade tones, warm white ink)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(hex: u32) -> Rgba {
        Rgba {
            r: ((hex >> 16) & 0xff) as u8,
            g: ((hex >> 8) & 0xff) as u8,
            b: (hex & 0xff) as u8,
            a: 255,
        }
    }
}

const INK: Rgba = Rgba::rgb(0x05060F);
const BG0: Rgba = Rgba::rgb(0x0B1024);
const BG2: Rgba = Rgba::rgb(0x18224E);
const BG3: Rgba = Rgba::rgb(0x27367A);
const FRAME: Rgba = Rgba::rgb(0x3346B8);
const FRAME_HI: Rgba = Rgba::rgb(0x7490FF);
const FRAME_LO: Rgba = Rgba::rgb(0x1C2870);
const RIM: Rgba = Rgba::rgb(0x2C3A86);
const SCREEN: Rgba = Rgba::rgb(0x070B1B);
const ROW_A: Rgba = Rgba::rgb(0x0A0F22);
const ROW_B: Rgba = Rgba::rgb(0x0D132B);
const ROW_SEP: Rgba = Rgba::rgb(0x050812);

const TEXT: Rgba = Rgba::rgb(0xFFF1E8);
const TEXT_DIM: Rgba = Rgba::rgb(0xB4C0EE);
const MUTED: Rgba = Rgba::rgb(0x7F8CC8);

const GREEN: Rgba = Rgba::rgb(0x2BE07E);
const CYAN: Rgba = Rgba::rgb(0x35C8FF);
const AMBER: Rgba = Rgba::rgb(0xFFD13B);
const RED: Rgba = Rgba::rgb(0xFF4D6D);
const PINK: Rgba = Rgba::rgb(0xFF7CB8);
const VIOLET: Rgba = Rgba::rgb(0xB48CFF);
const SLATE: Rgba = Rgba::rgb(0x3E4D94);

// Logo tones: warm white + green siblings (OpenCode-inspired mark).
// 16x16 app mark (New Piskel.png), one 0xRRGGBBAA per pixel.
const LOGO_MAP: [[u32; 16]; 16] = [
    [0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF],
    [0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF],
    [0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF],
    [0x04004CFF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x04004CFF],
    [0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF],
    [0x04004CFF, 0x1EE958FF, 0x04004CFF, 0xE9381EFF, 0xE9381EFF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF],
    [0x04004CFF, 0x1EE958FF, 0x04004CFF, 0xE9381EFF, 0xE9381EFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF],
    [0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x1EE958FF, 0x04004CFF],
    [0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x1EE958FF, 0x04004CFF],
    [0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x030042FF],
    [0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x030042FF],
    [0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x030042FF, 0x04022FFF],
    [0x04004CFF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x030042FF, 0x04022FFF, 0x04022FFF],
    [0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x030042FF, 0x04022FFF, 0x04022FFF, 0x020122FF],
    [0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x1EE958FF, 0x030042FF, 0x04022FFF, 0x04022FFF, 0x020122FF, 0x020122FF],
    [0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x04004CFF, 0x030042FF, 0x030042FF, 0x04022FFF, 0x04022FFF, 0x020122FF, 0x020122FF, 0x010017FF],
];

// ---------------------------------------------------------------------------
// View model
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct UsageInfo {
    pub used: Option<f64>,
    pub limit: Option<f64>,
    pub reset: String,
    /// Optional override for the right-aligned numbers (e.g. "46 req today").
    pub right: Option<String>,
    /// Optional override for the bottom caption.
    pub caption: Option<String>,
}

impl UsageInfo {
    pub fn frac(&self) -> Option<f32> {
        match (self.used, self.limit) {
            (Some(u), Some(l)) if l > 0.0 => Some((u / l) as f32),
            _ => None,
        }
    }
    /// True when live numbers are present.
    pub fn live(&self) -> bool {
        self.used.is_some() || self.limit.is_some()
    }
}

#[derive(Clone, Debug, Default)]
pub struct UsageState {
    /// OpenCode Go subscription · monthly.
    pub go: UsageInfo,
    /// OpenCode free models · daily.
    pub free: UsageInfo,
    /// Topped-up API balance (DeepSeek).
    pub balance: UsageInfo,
    /// Paid models included in the Go subscription according to the catalog.
    pub go_plan_count: usize,
    /// When the Go monthly allowance resets (shown when no live numbers exist).
    pub go_reset_hint: String,
    /// Number of active free models right now (the free daily allowance depth).
    pub free_models: usize,
}

pub struct View<'a> {
    pub tab: usize,
    pub hover: Hit,
    pub updating: bool,
    pub offline: bool,
    pub persisted: &'a Persisted,
    pub config: &'a ConfigData,
    pub rows: &'a [ConfigRow],
    pub free_rows: &'a [FreeRow],
    /// Seconds since the prompt was last copied (None = not just now).
    pub copied_ago: Option<u64>,
    /// Active provider sort key (empty = no sort, natural order). Set by clicking the
    /// abbreviation block in the first column of a row; clicking it again clears it.
    pub sort_provider: &'a str,
    /// Number of list rows scrolled out of view above the first visible row (Config, Free).
    pub row_offset: [usize; 2],
    /// Subscription / free-tier usage for the Usage tab.
    pub usage: &'a UsageState,
}

/// Provider abbreviation shown in a row's first-column block ("OC", "GO", "DS", ...).
/// Works for any provider key, so any AI API that appears in the config gets a block.
pub fn prov_abbr(provider: &str) -> String {
    match provider {
        "opencode" => "OC".into(),
        "opencode-go" => "GO".into(),
        "deepseek" => "API".into(),
        "" => "??".into(),
        other => {
            let up: String = other
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(2)
                .collect::<String>()
                .to_ascii_uppercase();
            if up.is_empty() { "??".into() } else { up }
        }
    }
}

/// Sort indices by `sort_provider`: the sorted-by provider comes first (ranking the
/// well-known ones OC < GO < DS and the rest alphabetically), every other row keeps
/// its natural order afterwards. Empty `sort_provider` leaves natural order untouched.
pub fn sorted_indices(len: usize, provider_of: impl Fn(usize) -> String, sort_provider: &str) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..len).collect();
    if sort_provider.is_empty() {
        return idx;
    }
    let rank = |p: &str| -> u8 {
        if p == sort_provider {
            return 0;
        }
        match p {
            "opencode" => 1,
            "opencode-go" => 2,
            "deepseek" => 3,
            _ => 4,
        }
    };
    idx.sort_by_key(|i| (rank(&provider_of(*i)), *i));
    idx
}

/// Visible slice of a sorted list: first index (offset) and how many rows fit.
pub fn window(total: usize, visible: usize, scroll: usize) -> (usize, usize) {
    let offset = scroll.min(total.saturating_sub(visible));
    let count = total.saturating_sub(offset).min(visible);
    (offset, count)
}

/// Provider block rectangle in logical coordinates for a row starting at `y0`.
/// `hit_provider(layout, lx, ly)` in `window.rs` mirrors this.
pub fn provider_block_rect(l: &Layout, y0: f32, row_h: f32) -> Rect {
    Rect::new(l.content.x - 1.0, y0 + 2.0, 26.0, row_h - 4.0)
}

/// Provider key for a logical point inside the provider block column of a row list.
/// `visible` holds the provider keys of the rows on screen, top to bottom.
pub fn provider_at(l: &Layout, visible: &[String], top: f32, row_h: f32, lx: f32, ly: f32) -> Option<String> {
    if ly < top || visible.is_empty() {
        return None;
    }
    let vi = ((ly - top) / row_h).floor() as usize;
    if vi >= visible.len() {
        return None;
    }
    let rect = provider_block_rect(l, top + vi as f32 * row_h, row_h);
    if !rect.contains(lx, ly) {
        return None;
    }
    Some(visible[vi].clone())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Press,
    SilkBold,
    Vt,
}

fn face_font(fonts: &Fonts, face: Face) -> &FontArc {
    match face {
        Face::Press => &fonts.press,
        Face::SilkBold => &fonts.silk_bold,
        Face::Vt => &fonts.vt,
    }
}

// ---------------------------------------------------------------------------
// Canvas
// ---------------------------------------------------------------------------

struct Canvas<'a> {
    pix: Pixmap,
    w: i32,
    h: i32,
    /// Card origin in physical px (shadow margin).
    sp: i32,
    scale: f32,
    fonts: &'a Fonts,
    clip: (i32, i32, i32, i32),
}

impl<'a> Canvas<'a> {
    #[inline]
    fn fx(&self, lx: f32) -> i32 {
        self.sp + (lx * self.scale).round() as i32
    }
    #[inline]
    fn fy(&self, ly: f32) -> i32 {
        self.sp + (ly * self.scale).round() as i32
    }
    /// Logical thickness -> physical px (at least 1).
    #[inline]
    fn pl(&self, v: f32) -> i32 {
        (v * self.scale).round().max(1.0) as i32
    }

    fn set_clip(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        self.clip = (
            x0.max(0),
            y0.max(0),
            x1.min(self.w),
            y1.min(self.h),
        );
    }
    fn clip_all(&mut self) {
        self.clip = (0, 0, self.w, self.h);
    }

    fn fill_px(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: Rgba) {
        let (cx0, cy0, cx1, cy1) = self.clip;
        let x0 = x0.max(cx0);
        let y0 = y0.max(cy0);
        let x1 = x1.min(cx1);
        let y1 = y1.min(cy1);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let w = self.w;
        let data = self.pix.data_mut();
        let px = [color.r, color.g, color.b, 255u8];
        for y in y0..y1 {
            let mut i = ((y * w + x0) * 4) as usize;
            for _ in x0..x1 {
                data[i] = px[0];
                data[i + 1] = px[1];
                data[i + 2] = px[2];
                data[i + 3] = px[3];
                i += 4;
            }
        }
    }

    /// Draws a box outline of `b` physical px around a fill of `c` (outer bounds x0..x1, y0..y1).
    fn box_px(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, border: i32, c: Rgba) {
        if x1 - x0 <= 0 || y1 - y0 <= 0 {
            return;
        }
        self.fill_px(x0, y0, x1, y0 + border, INK);
        self.fill_px(x0, y1 - border, x1, y1, INK);
        self.fill_px(x0, y0 + border, x0 + border, y1 - border, INK);
        self.fill_px(x1 - border, y0 + border, x1, y1 - border, INK);
        self.fill_px(x0 + border, y0 + border, x1 - border, y1 - border, c);
    }

    /// Hard translucent pixel shadow (premultiplied black).
    fn shadow_px(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, alpha: u8) {
        let (cx0, cy0, cx1, cy1) = self.clip;
        let x0 = x0.max(cx0).max(0);
        let y0 = y0.max(cy0).max(0);
        let x1 = x1.min(cx1).min(self.w);
        let y1 = y1.min(cy1).min(self.h);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let w = self.w;
        let data = self.pix.data_mut();
        for y in y0..y1 {
            let mut i = ((y * w + x0) * 4) as usize;
            for _ in x0..x1 {
                data[i] = 0;
                data[i + 1] = 0;
                data[i + 2] = 0;
                data[i + 3] = alpha;
                i += 4;
            }
        }
    }

    // ---- text ----

    fn font_px(&self, size_l: f32) -> f32 {
        (size_l * self.scale).round().max(4.0)
    }

    fn text_w(&self, text: &str, face: Face, size_l: f32) -> i32 {
        let font = face_font(self.fonts, face);
        let sf = font.as_scaled(PxScale::from(self.font_px(size_l)));
        let mut w = 0.0f32;
        for ch in text.chars() {
            w += sf.h_advance(sf.glyph_id(ch));
        }
        w.round() as i32
    }

    fn baseline_for_cy(&self, face: Face, size_l: f32, cy_px: i32) -> i32 {
        let font = face_font(self.fonts, face);
        let sf = font.as_scaled(PxScale::from(self.font_px(size_l)));
        cy_px + ((sf.ascent() + sf.descent()) / 2.0).round() as i32
    }

    fn fit_px(&self, text: &str, face: Face, size_l: f32, max_px: i32) -> String {
        if max_px <= 0 {
            return String::new();
        }
        if self.text_w(text, face, size_l) <= max_px {
            return text.to_string();
        }
        let dots = "..";
        let dots_w = self.text_w(dots, face, size_l);
        if max_px <= dots_w {
            return String::new();
        }
        let font = face_font(self.fonts, face);
        let sf = font.as_scaled(PxScale::from(self.font_px(size_l)));
        let mut out = String::new();
        let mut w = 0.0f32;
        for ch in text.chars() {
            let adv = sf.h_advance(sf.glyph_id(ch));
            if w + adv + dots_w as f32 > max_px as f32 {
                break;
            }
            out.push(ch);
            w += adv;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push_str(dots);
        out
    }

    fn draw_text_px(
        &mut self,
        x_px: i32,
        baseline_px: i32,
        text: &str,
        face: Face,
        size_l: f32,
        color: Rgba,
    ) -> i32 {
        if text.is_empty() {
            return 0;
        }
        let font = face_font(self.fonts, face);
        let px = self.font_px(size_l);
        let scale = PxScale::from(px);
        let sf = font.as_scaled(scale);
        let w = self.w;
        let (cx0, cy0, cx1, cy1) = self.clip;
        let data = self.pix.data_mut();
        let mut pen_x = x_px as f32;
        for ch in text.chars() {
            let id = sf.glyph_id(ch);
            let glyph = id.with_scale_and_position(scale, point(pen_x, baseline_px as f32));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let bx = bounds.min.x as i32;
                let by = bounds.min.y as i32;
                outlined.draw(|gx, gy, cov| {
                    let x = bx + gx as i32;
                    let y = by + gy as i32;
                    if x < cx0 || x >= cx1 || y < cy0 || y >= cy1 {
                        return;
                    }
                    blend_cov(data, w, x, y, color, cov);
                });
            }
            pen_x += sf.h_advance(id);
        }
        (pen_x - x_px as f32).round() as i32
    }

    /// Left-aligned text, vertically centred on `cy_px`.
    fn t_left(&mut self, x_px: i32, cy_px: i32, text: &str, face: Face, size_l: f32, color: Rgba) -> i32 {
        let base = self.baseline_for_cy(face, size_l, cy_px);
        self.draw_text_px(x_px, base, text, face, size_l, color)
    }
    fn t_center(&mut self, cx_px: i32, cy_px: i32, text: &str, face: Face, size_l: f32, color: Rgba) -> i32 {
        let w = self.text_w(text, face, size_l);
        let base = self.baseline_for_cy(face, size_l, cy_px);
        self.draw_text_px(cx_px - w / 2, base, text, face, size_l, color)
    }
    fn t_right(&mut self, right_px: i32, cy_px: i32, text: &str, face: Face, size_l: f32, color: Rgba) -> i32 {
        let w = self.text_w(text, face, size_l);
        let base = self.baseline_for_cy(face, size_l, cy_px);
        self.draw_text_px(right_px - w, base, text, face, size_l, color)
    }

/// Styled runs on one line, clipping with ".." at max_px. Returns the width used.
    fn draw_runs(
        &mut self,
        x_px: i32,
        cy_px: i32,
        runs: &[(&str, Rgba)],
        face: Face,
        size_l: f32,
        max_px: i32,
    ) -> i32 {
        let mut x = x_px;
        let mut used = 0;
        for (text, color) in runs {
            let remaining = max_px - used;
            if remaining <= 0 {
                break;
            }
            let fitted = self.fit_px(text, face, size_l, remaining);
            if fitted.is_empty() {
                break;
            }
            let w = self.t_left(x, cy_px, &fitted, face, size_l, *color);
            x += w;
            used += w;
            if fitted.ends_with("..") || fitted != *text {
                break;
            }
        }
        used
    }

    // ---- pixel sprites ----

    fn icon_cell(&self) -> i32 {
        ((1.5 * self.scale).round() as i32).max(1)
    }

    fn draw_sprite(&mut self, x_px: i32, y_px: i32, map: &[&str], cell: i32, color: Rgba) {
        for (gy, row) in map.iter().enumerate() {
            for (gx, ch) in row.bytes().enumerate() {
                if ch == b'X' {
                    let x = x_px + gx as i32 * cell;
                    let y = y_px + gy as i32 * cell;
                    self.fill_px(x, y, x + cell, y + cell, color);
                }
            }
        }
    }

    /// Solid pixel pill, left-aligned at x_px, vertically centred on cy_px.
    fn pill(&mut self, x_px: i32, cy_px: i32, text: &str, fg: Rgba, bg: Rgba, size_l: f32) -> i32 {
        let pad = self.pl(5.0);
        let tw = self.text_w(text, Face::SilkBold, size_l);
        let w = tw + 2 * pad;
        let h = self.pl(16.0);
        let y = cy_px - h / 2;
        self.box_px(x_px, y, x_px + w, y + h, self.pl(1.0), bg);
        // top highlight + bottom shade for a chunky cartridge look
        self.fill_px(x_px + pad / 2, y + self.pl(1.0), x_px + w - pad / 2, y + self.pl(1.0) + 1, lighten(bg));
        self.t_center(x_px + w / 2, cy_px, text, Face::SilkBold, size_l, fg);
        w
    }

    /// Pixel ∞ pill (Silkscreen has no ∞ glyph), same cartridge look as `pill`.
    fn pill_inf(&mut self, x_px: i32, cy_px: i32, fg: Rgba, bg: Rgba) -> i32 {
        let pad = self.pl(5.0);
        let cell = self.icon_cell();
        let w = 9 * cell + 2 * pad;
        let h = self.pl(16.0);
        let y = cy_px - h / 2;
        self.box_px(x_px, y, x_px + w, y + h, self.pl(1.0), bg);
        self.fill_px(x_px + pad / 2, y + self.pl(1.0), x_px + w - pad / 2, y + self.pl(1.0) + 1, lighten(bg));
        self.draw_sprite(x_px + pad, cy_px - (5 * cell) / 2, &pix::INFINITY, cell, fg);
        w
    }
}

fn lighten(c: Rgba) -> Rgba {
    Rgba {
        r: c.r.saturating_add(56),
        g: c.g.saturating_add(56),
        b: c.b.saturating_add(56),
        a: 255,
    }
}
fn darken(c: Rgba) -> Rgba {
    Rgba {
        r: c.r.saturating_sub(60),
        g: c.g.saturating_sub(60),
        b: c.b.saturating_sub(60),
        a: 255,
    }
}

#[inline]
fn blend_cov(data: &mut [u8], w: i32, x: i32, y: i32, color: Rgba, cov: f32) {
    let cov = cov.clamp(0.0, 1.0);
    if cov <= 0.0 {
        return;
    }
    let i = ((y * w + x) * 4) as usize;
    if cov >= 0.995 {
        data[i] = color.r;
        data[i + 1] = color.g;
        data[i + 2] = color.b;
        data[i + 3] = 255;
        return;
    }
    let inv = 1.0 - cov;
    data[i] = (color.r as f32 * cov + data[i] as f32 * inv).round() as u8;
    data[i + 1] = (color.g as f32 * cov + data[i + 1] as f32 * inv).round() as u8;
    data[i + 2] = (color.b as f32 * cov + data[i + 2] as f32 * inv).round() as u8;
    data[i + 3] = 255;
}

// ---------------------------------------------------------------------------
// Pixel icons & logo
// ---------------------------------------------------------------------------

impl<'a> Canvas<'a> {
    fn icon_close(&mut self, cx: i32, cy_px: i32, cell: i32, color: Rgba) {
        let g = 12 * cell;
        self.draw_sprite(cx - g / 2, cy_px - g / 2, pix::CLOSE, cell, color);
    }

    fn icon_check(&mut self, cx: i32, cy_px: i32, cell: i32, color: Rgba) {
        let g = 12 * cell;
        let x0 = cx - g / 2;
        let y0 = cy_px - g / 2;
        const CHECK: [&str; 12] = [
            "............",
            "............",
            "............",
            ".........XXX",
            "........XXX.",
            ".......XXX..",
            "XXX...XXX...",
            ".XXX.XXX....",
            "..XXXXX.....",
            "...XXX......",
            "....X.......",
            "............",
        ];
        self.draw_sprite(x0, y0, &CHECK, cell, color);
    }

    fn icon_minimize(&mut self, cx: i32, cy_px: i32, cell: i32, color: Rgba) {
        let g = 12 * cell;
        let x = cx - g / 2 + 2 * cell;
        let y = cy_px - g / 2 + 5 * cell;
        self.fill_px(x, y, x + 8 * cell, y + 2 * cell, color);
    }

    /// Circular pixel arrow with an arrowhead in the upper-right gap.
    fn icon_refresh(&mut self, cx: i32, cy_px: i32, cell: i32, color: Rgba) {
        let g = 12 * cell;
        let x0 = cx - g / 2;
        let y0 = cy_px - g / 2;
        let mut cells = [[false; 12]; 12];
        let c = 5.5f32;
        for gy in 0..12 {
            for gx in 0..12 {
                let dx = gx as f32 + 0.5 - c;
                let dy = gy as f32 + 0.5 - c;
                let r = (dx * dx + dy * dy).sqrt();
                let ang = dy.atan2(dx).to_degrees();
                let gap = ang > -52.0 && ang < -4.0;
                if !gap && r >= 3.2 && r <= 4.8 {
                    cells[gy][gx] = true;
                }
            }
        }
        // arrowhead at the top end of the arc, pointing clockwise (right/down)
        let a = (-52.0f32).to_radians();
        let r = 4.0;
        let ex = c + r * a.cos();
        let ey = c + r * a.sin();
        let tx = -a.sin();
        let ty = a.cos();
        let nx = -ty;
        let ny = tx;
        let tip = (ex + tx * 2.4, ey + ty * 2.4);
        let b1 = (ex - tx * 0.4 + nx * 1.9, ey - ty * 0.4 + ny * 1.9);
        let b2 = (ex - tx * 0.4 - nx * 1.9, ey - ty * 0.4 - ny * 1.9);
        for gy in 0..12 {
            for gx in 0..12 {
                let px = gx as f32 + 0.5;
                let py = gy as f32 + 0.5;
                if in_tri(px, py, tip, b1, b2) {
                    cells[gy][gx] = true;
                }
            }
        }
        for gy in 0..12 {
            for gx in 0..12 {
                if cells[gy][gx] {
                    let x = x0 + gx as i32 * cell;
                    let y = y0 + gy as i32 * cell;
                    self.fill_px(x, y, x + cell, y + cell, color);
                }
            }
        }
    }

    /// The app mark: a 16x16 pixel radar (New Piskel.png), one map pixel per cell.
    fn draw_logo(&mut self, x: i32, y: i32, cell: i32) {
        for (gy, row) in LOGO_MAP.iter().enumerate() {
            for (gx, &px) in row.iter().enumerate() {
                let a = (px & 0xFF) as u8;
                if a == 0 {
                    continue;
                }
                let color = Rgba {
                    r: (px >> 24) as u8,
                    g: (px >> 16) as u8,
                    b: (px >> 8) as u8,
                    a,
                };
                let cx = x + gx as i32 * cell;
                let cy = y + gy as i32 * cell;
                self.fill_px(cx, cy, cx + cell, cy + cell, color);
            }
        }
    }
}

fn in_tri(px: f32, py: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let d1 = (px - b.0) * (a.1 - b.1) - (a.0 - b.0) * (py - b.1);
    let d2 = (px - c.0) * (b.1 - c.1) - (b.0 - c.0) * (py - c.1);
    let d3 = (px - a.0) * (c.1 - a.1) - (c.0 - a.0) * (py - a.1);
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

// ---------------------------------------------------------------------------
// Card, header, tabs
// ---------------------------------------------------------------------------

fn draw_card(c: &mut Canvas, l: &Layout) {
    // Hard pixel shadow, offset a few logical px.
    let off = (4.0 * c.scale).round() as i32;
    let x0 = c.fx(0.0);
    let y0 = c.fy(0.0);
    let x1 = c.fx(l.w);
    let y1 = c.fy(l.h);
    c.clip_all();
    c.shadow_px(x0 + off, y0 + off, x1 + off, y1 + off, 135);

    // Outer ink border, bevelled blue frame, dark screen.
    c.fill_px(x0, y0, x1, y1, INK);
    let b1 = c.fx(2.0);
    let b2 = c.fx(4.0);
    let b1y = c.fy(2.0);
    let b2y = c.fy(4.0);
    c.fill_px(b1, b1y, c.fx(l.w - 2.0), c.fy(l.h - 2.0), FRAME);
    // bevel
    let hi2 = c.fx(3.0);
    let hi2y = c.fy(3.0);
    c.fill_px(b1, b1y, c.fx(l.w - 2.0), hi2y, FRAME_HI);
    c.fill_px(b1, b1y, hi2, c.fy(l.h - 2.0), FRAME_HI);
    c.fill_px(b1, c.fy(l.h - 3.0), c.fx(l.w - 2.0), c.fy(l.h - 2.0), FRAME_LO);
    c.fill_px(c.fx(l.w - 3.0), b1y, c.fx(l.w - 2.0), c.fy(l.h - 2.0), FRAME_LO);
    // inner panel background
    c.fill_px(b2, b2y, c.fx(l.w - 4.0), c.fy(l.h - 4.0), BG0);
}

fn draw_button(c: &mut Canvas, rect: Rect, hover: bool, hover_bg: Rgba, kind: BtnIcon, view: &View) {
    let x0 = c.fx(rect.x);
    let y0 = c.fy(rect.y);
    let x1 = c.fx(rect.x + rect.w);
    let y1 = c.fy(rect.y + rect.h);
    let b = c.pl(1.0);
    let fill = if hover { hover_bg } else { BG2 };
    let fg = if hover { INK } else { TEXT_DIM };
    c.fill_px(x0, y0, x1, y1, INK);
    c.fill_px(x0 + b, y0 + b, x1 - b, y1 - b, fill);
    // bevel lines
    let line = c.pl(1.0);
    let hi = if hover { lighten(fill) } else { BG3 };
    let lo = if hover { darken(fill) } else { Rgba::rgb(0x0C1330) };
    c.fill_px(x0 + b, y0 + b, x1 - b, y0 + b + line, hi);
    c.fill_px(x0 + b, y1 - b - line, x1 - b, y1 - b, lo);
    if !hover {
        c.fill_px(x0 + b, y0 + b, x0 + b + line, y1 - b, hi);
        c.fill_px(x1 - b - line, y0 + b, x1 - b, y1 - b, lo);
    }
    let cx = (x0 + x1) / 2;
    let cy = (y0 + y1) / 2;
    let cell = c.icon_cell();
    match kind {
        BtnIcon::Close => c.icon_close(cx, cy, cell, fg),
        BtnIcon::Minimize => c.icon_minimize(cx, cy, cell, fg),
        BtnIcon::Refresh => c.icon_refresh(cx, cy, cell, if hover { INK } else if view.updating { CYAN } else { TEXT_DIM }),
    }
}

#[derive(Clone, Copy)]
enum BtnIcon {
    Close,
    Minimize,
    Refresh,
}

fn draw_header(c: &mut Canvas, l: &Layout, view: &View) {
    let cell = c.pl(1.75);
    let logo_x = c.fx(11.0);
    let logo_y = c.fy(11.0);
    c.draw_logo(logo_x, logo_y, cell);

    let title_x = c.fx(46.0);
    let title_cy = c.fy(24.0);
    c.t_left(title_x, title_cy, "MODEL RADAR", Face::Press, 12.0, TEXT);
    let cursor_x = title_x + c.text_w("MODEL RADAR", Face::Press, 12.0) + c.pl(3.0);
    let cursor_w = c.pl(6.0);
    let cursor_h = c.pl(9.0);
    c.fill_px(cursor_x, title_cy - cursor_h / 2, cursor_x + cursor_w, title_cy + cursor_h / 2, GREEN);
    draw_button(c, l.btn_refresh, view.hover == Hit::Refresh, CYAN, BtnIcon::Refresh, view);
    draw_button(c, l.btn_min, view.hover == Hit::Minimize, AMBER, BtnIcon::Minimize, view);
    draw_button(c, l.btn_close, view.hover == Hit::Close, RED, BtnIcon::Close, view);
}

fn draw_tabs(c: &mut Canvas, l: &Layout, view: &View) {
    let issues = view.rows.iter().filter(|r| r.alert).count();
    let free_n = view.free_rows.len();
    let changes = &view.persisted.changes;

    let b = c.pl(1.0);
    let line = c.pl(1.0);
    for i in 0..TAB_COUNT {
        let r = l.tab(i);
        let x0 = c.fx(r.x);
        let y0 = c.fy(r.y);
        let x1 = c.fx(r.x + r.w);
        let y1 = c.fy(r.y + r.h);
        let active = view.tab == i;
        let hovered = view.hover == Hit::Tab(i);
        let fill = if active {
            AMBER
        } else if hovered {
            BG3
        } else {
            BG2
        };
        c.fill_px(x0, y0, x1, y1, INK);
        c.fill_px(x0 + b, y0 + b, x1 - b, y1 - b, fill);
        let hi = if active { Rgba::rgb(0xFFF0A0) } else if hovered { FRAME } else { Rgba::rgb(0x2F3F92) };
        let lo = if active { Rgba::rgb(0xC7921A) } else { Rgba::rgb(0x0B1230) };
        c.fill_px(x0 + b, y0 + b, x1 - b, y0 + b + line, hi);
        c.fill_px(x0 + b, y1 - b - line, x1 - b, y1 - b, lo);

        let label = TAB_LABELS[i];
        let fg = if active { INK } else if hovered { TEXT } else { TEXT_DIM };
        let badge: Option<(String, Rgba)> = match i {
            0 => (issues > 0).then(|| (issues.to_string(), RED)),
            1 => Some((free_n.to_string(), CYAN)),
            // Usage tab: a red dot when there are unread catalog changes, else none.
            _ => (!changes.is_empty()).then(|| {
                (
                    changes.len().to_string(),
                    if changes
                        .iter()
                        .any(|ch| !matches!(ch.kind, ChangeKind::NewFree))
                    {
                        RED
                    } else {
                        GREEN
                    },
                )
            }),
        };
        let lw = c.text_w(label, Face::SilkBold, 9.5);
        let pad = c.pl(4.0);
        let bw = badge
            .as_ref()
            .map(|(t, _)| c.text_w(t, Face::SilkBold, 9.0) + 2 * pad)
            .unwrap_or(0);
        let gap = if badge.is_some() { c.pl(5.0) } else { 0 };
        let total = lw + gap + bw;
        let start = (x0 + x1) / 2 - total / 2;
        let cy = (y0 + y1) / 2;
        c.t_left(start, cy, label, Face::SilkBold, 9.5, fg);
        if let Some((text, col)) = badge {
            let bx = start + lw + gap;
            let bh = c.pl(15.0);
            let by = cy - bh / 2;
            c.box_px(bx, by, bx + bw, by + bh, b, INK);
            c.t_center(bx + bw / 2, cy, &text, Face::SilkBold, 9.0, col);
        }
    }
}

// ---------------------------------------------------------------------------
// Content
// ---------------------------------------------------------------------------

fn tone_colors(tone: Tone) -> (Rgba, Rgba) {
    // (text on dark bg, solid fill with ink text)
    match tone {
        Tone::Good => (GREEN, GREEN),
        Tone::Warn => (AMBER, AMBER),
        Tone::Alert => (RED, RED),
        Tone::Info => (TEXT_DIM, SLATE),
    }
}

fn provider_colors(provider: &str) -> (Rgba, Rgba) {
    match provider {
        "opencode" => (INK, GREEN),
        "opencode-go" => (INK, CYAN),
        "deepseek" => (INK, VIOLET),
        _ => (INK, Rgba::rgb(0x9AA8E0)),
    }
}

fn draw_panel(c: &mut Canvas, l: &Layout) {
    let p = l.panel;
    let b = c.pl(1.0);
    let x0 = c.fx(p.x - 2.0);
    let y0 = c.fy(p.y - 2.0);
    let x1 = c.fx(p.right() + 2.0);
    let y1 = c.fy(p.bottom() + 2.0);
    c.fill_px(x0, y0, x1, y1, INK);
    c.fill_px(x0 + b, y0 + b, x1 - b, y1 - b, RIM);
    let ix0 = c.fx(p.x);
    let iy0 = c.fy(p.y);
    let ix1 = c.fx(p.right());
    let iy1 = c.fy(p.bottom());
    c.fill_px(ix0, iy0, ix1, iy1, SCREEN);
    // inset top/left shade for a recessed CRT look
    c.fill_px(ix0, iy0, ix1, iy0 + b, INK);
    c.fill_px(ix0, iy0 + b, ix0 + b, iy1, INK);
}

fn draw_content(c: &mut Canvas, l: &Layout, view: &View) {
    draw_panel(c, l);
    c.set_clip(
        c.fx(l.panel.x - 1.0),
        c.fy(l.panel.y - 1.0),
        c.fx(l.panel.right() + 1.0),
        c.fy(l.panel.bottom() + 1.0),
    );
    match view.tab {
        0 => draw_config_tab(c, l, view),
        1 => draw_free_tab(c, l, view),
        _ => draw_alerts_tab(c, l, view),
    }
}

/// Left edge of the model text: just right of the provider abbreviation block.
fn provider_x(c: &Canvas, l: &Layout) -> i32 {
    c.fx(l.content.x) + c.fx(26.0) + c.pl(7.0)
}

fn draw_row_bg(c: &mut Canvas, l: &Layout, vi: usize, y0: i32, y1: i32, last: bool) {
    let x0 = c.fx(l.content.x - 2.0);
    let x1 = c.fx(l.rows_right);
    let bg = if vi % 2 == 0 { ROW_A } else { ROW_B };
    c.fill_px(x0, y0, x1, y1, bg);
    if !last {
        c.fill_px(x0, y1 - 1, x1, y1, ROW_SEP);
    }
}

/// The provider block drawn in the first column of a row: an abbreviated pill that is
/// also the sort button. Clicking it sorts the list by that provider; clicking the
/// same provider's block again clears the sort. Works for any provider key.
fn draw_provider_block(c: &mut Canvas, l: &Layout, y0: i32, row_h: i32, provider: &str, active: bool, hovered: bool) {
    let rect = provider_block_rect(l, 0.0, 1.0);
    let x0 = c.fx(rect.x);
    let w = (rect.w * c.scale).round() as i32;
    let b = c.pl(1.0);
    let cy = y0 + row_h * 32 / 100;
    let (fg, fill) = provider_colors(provider);
    let bg = if active {
        fill
    } else if hovered {
        BG3
    } else {
        BG2
    };
    let bx0 = x0;
    let bx1 = x0 + w;
    let by0 = y0 + c.pl(3.0);
    let by1 = by0 + c.pl(18.0);
    c.fill_px(bx0, by0, bx1, by1, INK);
    c.fill_px(bx0 + b, by0 + b, bx1 - b, by1 - b, bg);
    let line = c.pl(1.0);
    let hi = if active { lighten(fill) } else if hovered { FRAME } else { Rgba::rgb(0x2F3F92) };
    let lo = if active { darken(fill) } else { Rgba::rgb(0x0B1230) };
    c.fill_px(bx0 + b, by0 + b, bx1 - b, by0 + b + line, hi);
    c.fill_px(bx0 + b, by1 - b - line, bx1 - b, by1 - b, lo);
    let _ = fg;
    let text_col = if active { INK } else if hovered { TEXT } else { fill };
    c.t_center((bx0 + bx1) / 2, (by0 + by1) / 2, &prov_abbr(provider), Face::SilkBold, 9.5, text_col);
    // tiny sort chevron underneath when this provider is the active sort
    if active {
        let cx = (bx0 + bx1) / 2;
        let cy2 = y1_chevron(y0, row_h, c);
        c.fill_px(cx - c.pl(3.0), cy2, cx + c.pl(3.0), cy2 + c.pl(1.5), fill);
        c.fill_px(cx - c.pl(1.5), cy2 + c.pl(1.5), cx + c.pl(1.5), cy2 + c.pl(3.0), fill);
    }
    let _ = cy;
}

fn y1_chevron(y0: i32, row_h: i32, c: &Canvas) -> i32 {
    y0 + row_h * 32 / 100 + c.pl(9.0) + c.pl(2.0)
}

fn draw_config_tab(c: &mut Canvas, l: &Layout, view: &View) {
    c.set_clip(
        c.fx(l.panel.x),
        c.fy(l.panel.y),
        c.fx(l.panel.right()),
        c.fy(l.panel.bottom()),
    );
    let rows = view.rows;
    let list = sorted_indices(rows.len(), |i| rows[i].provider.clone(), view.sort_provider);
    if rows.is_empty() {
        let (title, l1, l2): (&str, String, String) = match &view.config.error {
            Some(err) => (
                "CONFIG UNREADABLE",
                err.clone(),
                "Check opencode.json".to_string(),
            ),
            None => (
                "NO MODELS CONFIGURED",
                "Add model or small_model entries".to_string(),
                "to opencode.json".to_string(),
            ),
        };
        draw_empty_static(c, l, title, &[l1.as_str(), l2.as_str()]);
        return;
    }
    let vis = l.rows_visible(0);
    let (offset, count) = window(list.len(), vis, view.row_offset[0]);
    let top_f = l.list_top();
    let top = c.fy(top_f);
    let bot = c.fy(l.content.bottom());
    let rh_px = c.fy(top_f + l.row_h(0)) - top;
    let x1 = c.fx(l.rows_right);
    let pad = c.pl(4.0);
    let text_x = provider_x(c, l);

    for vi in 0..count {
        let idx = list[offset + vi];
        let row = &rows[idx];
        let y0 = top + vi as i32 * rh_px;
        let y1 = (y0 + rh_px).min(bot);
        draw_row_bg(c, l, offset + vi, y0, y1, offset + vi + 1 == list.len());
        // Text baselines derived from the row height so any height looks balanced.
        let cy1 = y0 + rh_px * 30 / 100;
        let cy2 = y0 + rh_px * 71 / 100;

        let active_sort = !view.sort_provider.is_empty() && row.provider == view.sort_provider;
        draw_provider_block(c, l, y0, rh_px, &row.provider, active_sort, false);

        let (pfg_ink, pbg) = tone_colors(row.tone);
        let pill_text_px = c.text_w(&row.pill, Face::SilkBold, 9.5) + 2 * pad;
        let pill_x = x1 - c.pl(3.0) - pill_text_px;
        let max_model = pill_x - c.pl(6.0) - text_x;
        let model = c.fit_px(&row.model, Face::Vt, 19.0, max_model);
        c.t_left(text_x, cy1, &model, Face::Vt, 19.0, TEXT);
        c.pill(pill_x, cy1, &row.pill, INK, pbg, 9.5);
        let _ = pfg_ink;

        let avail = x1 - c.pl(3.0) - text_x;
        let mut left_max = avail;
        if let Some(note) = &row.note {
            let note_max = (avail * 55 / 100).max(c.pl(40.0));
            let fitted = c.fit_px(note, Face::Vt, 14.5, note_max);
            let nw = c.t_right(x1 - c.pl(3.0), cy2, &fitted, Face::Vt, 14.5, tone_colors(row.note_tone).0);
            left_max = avail - nw - c.pl(8.0);
        }
        let left = c.fit_px(&row.secondary_left, Face::Vt, 14.5, left_max);
        c.t_left(text_x, cy2, &left, Face::Vt, 14.5, TEXT_DIM);
    }
    draw_scrollbar_area(c, l, top, bot, list.len(), vis, offset);
}

fn draw_free_tab(c: &mut Canvas, l: &Layout, view: &View) {
    c.set_clip(
        c.fx(l.panel.x),
        c.fy(l.panel.y),
        c.fx(l.panel.right()),
        c.fy(l.panel.bottom()),
    );
    let rows = view.free_rows;
    let list = sorted_indices(rows.len(), |i| rows[i].provider.clone(), view.sort_provider);
    if rows.is_empty() {
        draw_empty_static(
            c,
            l,
            "NO FREE MODELS",
            &[
                "No active free models in OpenCode or",
                "OpenCode Go in the latest catalog.",
            ],
        );
        return;
    }
    let vis = l.rows_visible(1);
    let (offset, count) = window(list.len(), vis, view.row_offset[1]);
    let top_f = l.list_top();
    let top = c.fy(top_f);
    let bot = c.fy(l.content.bottom());
    let rh_px = c.fy(top_f + l.row_h(1)) - top;
    let x1 = c.fx(l.rows_right);
    let text_x = provider_x(c, l);

    for vi in 0..count {
        let idx = list[offset + vi];
        let row = &rows[idx];
        let y0 = top + vi as i32 * rh_px;
        let y1 = (y0 + rh_px).min(bot);
        draw_row_bg(c, l, offset + vi, y0, y1, offset + vi + 1 == list.len());
        let cy = (y0 + y1) / 2;

        let active_sort = !view.sort_provider.is_empty() && row.provider == view.sort_provider;
        draw_provider_block(c, l, y0, rh_px, &row.provider, active_sort, false);

        let mut badges: Vec<(&str, Rgba)> = Vec::new();
        if row.is_beta {
            badges.push(("BETA", CYAN));
        }
        if row.is_new {
            badges.push(("NEW", GREEN));
        }
        if row.is_unlimited {
            // ∞ wins the rightmost slot; BETA/NEW stay readable next to it.
            badges.push(("∞", AMBER));
        } else if row.is_promo && badges.len() < 2 {
            badges.push(("PROMO", PINK));
        }
        while badges.len() > 2 {
            badges.remove(0);
        }
        let mut right = x1 - c.pl(3.0);
        let mut max_model = right - text_x;
        if !badges.is_empty() {
            for (txt, col) in badges.iter().rev() {
                if *txt == "∞" {
                    right -= 9 * c.icon_cell() + 2 * c.pl(5.0);
                    c.pill_inf(right, cy, INK, *col);
                } else {
                    right -= c.text_w(txt, Face::SilkBold, 9.5) + 2 * c.pl(5.0);
                    c.pill(right, cy, txt, INK, *col, 9.5);
                }
                right -= c.pl(4.0);
            }
            max_model = right + c.pl(4.0) - c.pl(2.0) - text_x;
        }
        let model = c.fit_px(&row.model, Face::Vt, 19.0, max_model);
        c.t_left(text_x, cy, &model, Face::Vt, 19.0, TEXT);
    }
    draw_scrollbar_area(c, l, top, bot, list.len(), vis, offset);
}

/// The Usage tab (index 2): how much of the OpenCode Go monthly subscription and the
/// OpenCode free daily allowance is used, followed by the latest catalog change.
/// models.dev publishes no usage numbers; when OpenCode reports them locally the bar
/// fills to the real ratio, otherwise the row explains what is known (model counts and
/// reset time) with an empty hatched track.
fn draw_alerts_tab(c: &mut Canvas, l: &Layout, view: &View) {
    let u = view.usage;
    let x0 = c.fx(l.content.x);
    let x1 = c.fx(l.rows_right);
    let top = c.fy(l.content.y);
    let bot = c.fy(l.content.bottom());
    let rh_px = c.fy(l.content.y + ROW_H[2]) - top;
    let cell = c.icon_cell();
    let side = 12 * cell + 2 * c.pl(1.0);
    let bx = x0 + c.pl(2.0);
    let text_x = bx + side + c.pl(8.0);
    let right_x = x1 - c.pl(3.0);
    let max_w = right_x - text_x;

    let blocks: [(&str, &UsageInfo, &str, Rgba); 3] = [
        ("OPENCODE GO · MONTHLY", &u.go, "resets monthly", CYAN),
        ("OPENCODE FREE · DAILY", &u.free, "resets daily", GREEN),
        ("DEEPSEEK API · BALANCE", &u.balance, "", VIOLET),
    ];

    for (bi, (title, info, reset_base, accent)) in blocks.iter().enumerate() {
        let y0 = top + bi as i32 * rh_px;
        if y0 >= bot {
            break;
        }
        let y1 = (y0 + rh_px).min(bot);
        draw_row_bg(c, l, bi, y0, y1, false);
        let cy = (y0 + y1) / 2;

        // icon box on the left
        c.box_px(bx, cy - side / 2, bx + side, cy + side / 2, c.pl(1.0), *accent);
        c.draw_sprite(bx + c.pl(1.0), cy - side / 2 + c.pl(1.0), pix::COPY, cell, INK);

        // title (Silkscreen, coloured accent) + right-hand numbers
        let ty = y0 + rh_px * 26 / 100;
        c.t_left(text_x, ty, title, Face::SilkBold, 9.5, *accent);
        let pct_known = info.frac();
        let right_text: String = match &info.right {
            Some(right) => right.clone(),
            None => match (info.used, info.limit) {
                (Some(used), Some(limit)) if limit > 0.0 => {
                    let pct = (used / limit * 100.0).round() as i64;
                    format!("{used:.0} / {limit:.0} · {pct}%")
                }
                (Some(used), None) => format!("{used:.0} used"),
                _ => "NO DATA".to_string(),
            },
        };
        let col = match pct_known {
            Some(f) if f >= 0.85 => RED,
            Some(f) if f >= 0.6 => AMBER,
            Some(_) => *accent,
            None if info.used.is_some() => *accent,
            None => MUTED,
        };
        let shown = c.fit_px(&right_text, Face::Vt, 16.0, max_w * 55 / 100);
        c.t_right(right_x, ty, &shown, Face::Vt, 16.0, col);

        // usage bar across the row
        let bar_y = y0 + rh_px * 44 / 100;
        let bar_h = c.pl(9.0).max(5);
        let bar_x0 = text_x;
        let bar_x1 = right_x;
        let b = c.pl(1.0);
        c.fill_px(bar_x0, bar_y, bar_x1, bar_y + bar_h, INK);
        c.fill_px(bar_x0 + b, bar_y + b, bar_x1 - b, bar_y + bar_h - b, Rgba::rgb(0x0E1638));
        match pct_known {
            Some(f) => {
                let inner = (bar_x1 - bar_x0) - 2 * b;
                let fill = (inner as f32 * f.clamp(0.0, 1.0)).round() as i32;
                let fill = fill.max(if f > 0.0 { b } else { 0 });
                c.fill_px(bar_x0 + b, bar_y + b, bar_x0 + b + fill, bar_y + bar_h - b, col);
                if bar_h - 2 * b >= 6 && fill > 3 * b {
                    c.fill_px(bar_x0 + b, bar_y + b, bar_x0 + b + fill, bar_y + 2 * b, Rgba::rgb(0xFFFFFF));
                }
                // ticks at 25 / 50 / 75 %
                for q in [25u32, 50, 75] {
                    let tx = bar_x0 + b + (inner as u32 * q / 100) as i32;
                    c.fill_px(tx, bar_y + b, tx + b, bar_y + bar_h - b, INK);
                }
            }
            None => {
                // hatched track: no numbers to show yet
                let step = c.pl(7.0).max(3);
                let mut x = bar_x0 + b + step;
                while x + b < bar_x1 - b {
                    c.fill_px(x, bar_y + b, x + b, bar_y + bar_h - b, Rgba::rgb(0x22306A));
                    x += step * 2;
                }
            }
        }

        // bottom caption: what's known / reset time
        let by = y0 + rh_px * 78 / 100;
        let caption: String = if let Some(cap) = &info.caption {
            cap.clone()
        } else if info.live() {
            match (info.used, info.limit) {
                (Some(used), Some(limit)) if limit > 0.0 => {
                    let reset = if info.reset.is_empty() { (*reset_base).to_string() } else { info.reset.clone() };
                    format!("{:.1} left · {reset}", (limit - used).max(0.0))
                }
                _ => {
                    if info.reset.is_empty() {
                        (*reset_base).to_string()
                    } else {
                        format!("{reset_base} · {}", info.reset)
                    }
                }
            }
        } else {
            let extra = match bi {
                0 => format!("{} Go models in catalog, {reset_base}", u.go_plan_count),
                1 => format!("{} free models now, {reset_base}", u.free_models),
                _ => "no balance reported".to_string(),
            };
            if info.reset.is_empty() {
                extra
            } else {
                format!("{extra} · {}", info.reset)
            }
        };
        let cap = c.fit_px(&caption, Face::Vt, 14.5, max_w);
        c.t_left(text_x, by, &cap, Face::Vt, 14.5, TEXT_DIM);
    }

    // Fourth block: latest catalog change (so the info is not lost without the tab).
    let y0 = top + 3 * rh_px;
    if y0 + 8 < bot {
        let y1 = (y0 + rh_px * 2).min(bot);
        draw_row_bg(c, l, 3, y0, y1, true);
        let cy = (y0 + y1) / 2;
        let changes = &view.persisted.changes;
        let (icon, tone): (&[&str], Tone) = if let Some(ch) = changes.first() {
            match ch.kind {
                ChangeKind::NewFree => (pix::PLUS, Tone::Good),
                ChangeKind::BecamePaid => (pix::ARROW_UP, Tone::Alert),
                ChangeKind::Deprecated => (pix::EXCL, Tone::Warn),
                ChangeKind::Removed => (pix::CROSS, Tone::Alert),
            }
        } else {
            (pix::PLUS, Tone::Good)
        };
        let (_, fill) = tone_colors(tone);
        c.box_px(bx, cy - side / 2, bx + side, cy + side / 2, c.pl(1.0), fill);
        c.draw_sprite(bx + c.pl(1.0), cy - side / 2 + c.pl(1.0), icon, cell, INK);
        let ty = y0 + (y1 - y0) * 32 / 100;
        let by = y0 + (y1 - y0) * 70 / 100;
        let (head, col, body): (String, Rgba, String) = if let Some(ch) = changes.first() {
            let many = if changes.len() > 1 { format!(" (+{})", changes.len() - 1) } else { String::new() };
            let kind = match ch.kind {
                ChangeKind::NewFree => "NEW FREE",
                ChangeKind::BecamePaid => "NOW PAID",
                ChangeKind::Deprecated => "DEPRECATED",
                ChangeKind::Removed => "REMOVED",
            };
            (
                format!("LATEST CHANGE{many}"),
                fill,
                format!("{kind} {} · {}", ch.model, ch.detail),
            )
        } else if view.persisted.snapshot.is_none() {
            ("WAITING FOR DATA".into(), AMBER, "Fetching the model catalog...".into())
        } else if view.persisted.baseline_only {
            ("CATALOG SAVED".into(), GREEN, "Baseline set. New frees, price hikes and removals show up here.".into())
        } else {
            ("ALL QUIET".into(), GREEN, "Catalog matches your last update.".into())
        };
        c.t_left(text_x, ty, &head, Face::SilkBold, 9.5, col);
        let body_fit = c.fit_px(&body, Face::Vt, 14.5, max_w);
        c.t_left(text_x, by, &body_fit, Face::Vt, 14.5, TEXT_DIM);
    }
}

fn draw_scrollbar_area(c: &mut Canvas, l: &Layout, y0: i32, y1: i32, total: usize, visible: usize, scroll: usize) {
    if total <= visible {
        return;
    }
    let x0 = c.fx(l.w - 16.5);
    let x1 = c.fx(l.w - 12.0);
    let b = c.pl(1.0);
    c.fill_px(x0, y0, x1, y1, INK);
    c.fill_px(x0 + b, y0 + b, x1 - b, y1 - b, Rgba::rgb(0x141D45));
    let track_y0 = y0 + b;
    let track_h = (y1 - y0) - 2 * b;
    if track_h <= 0 {
        return;
    }
    let max_scroll = (total - visible) as f32;
    let thumb_h = ((track_h as f32 * visible as f32 / total as f32).round() as i32)
        .max(c.pl(14.0))
        .min(track_h);
    let free = track_h - thumb_h;
    let t = if max_scroll > 0.0 {
        (scroll as f32 / max_scroll).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ty = track_y0 + (free as f32 * t).round() as i32;
    c.fill_px(x0 + b, ty, x1 - b, ty + thumb_h, INK);
    c.fill_px(x0 + b + b, ty + b, x1 - b - b, ty + thumb_h - b, FRAME_HI);
    if thumb_h > 4 * b {
        c.fill_px(x0 + b + b, ty + b, x1 - b - b, ty + 2 * b, Rgba::rgb(0xB8C8FF));
    }
}

/// Empty state whose block is vertically centred in the list area below the chips.
fn draw_empty_static(c: &mut Canvas, l: &Layout, title: &str, lines: &[&str]) {
    draw_empty_at(c, l, title, lines, l.list_top());
}

fn draw_empty_at(c: &mut Canvas, l: &Layout, title: &str, lines: &[&str], top_f: f32) {
    let cx = c.fx((l.content.x + l.rows_right) / 2.0);
    let cy = c.fy((top_f + l.content.bottom()) / 2.0);
    let cell = c.icon_cell() * 2;
    let logo_h = 16 * cell;
    let title_h = c.pl(12.0);
    let line_h = c.pl(19.0);
    let gap1 = c.pl(12.0);
    let total = logo_h + gap1 + title_h + c.pl(6.0) + lines.len() as i32 * line_h;
    let top = cy - total / 2;
    c.draw_logo(cx - 8 * cell, top, cell);
    let mut y = top + logo_h + gap1 + title_h / 2;
    c.t_center(cx, y, title, Face::Press, 8.0, TEXT);
    y += title_h / 2 + c.pl(10.0) + line_h / 2;
    let max_w = c.fx(l.rows_right) - c.fx(l.content.x) - c.pl(18.0);
    for line in lines {
        let fitted = c.fit_px(line, Face::Vt, 15.5, max_w);
        c.t_center(cx, y, &fitted, Face::Vt, 15.5, TEXT_DIM);
        y += line_h;
    }
}

// ---------------------------------------------------------------------------
// Copy-for-OpenCode strip (between the list panel and the footer)
// ---------------------------------------------------------------------------

fn draw_prompt_strip(c: &mut Canvas, l: &Layout, view: &View) {
    let r = l.strip;
    let x0 = c.fx(r.x);
    let y0 = c.fy(r.y);
    let x1 = c.fx(r.x + r.w);
    let y1 = c.fy(r.y + r.h);
    let b = c.pl(1.0);
    let line = c.pl(1.0);
    let hovered = view.hover == Hit::Prompt;
    let base = Rgba::rgb(0x12325A);
    let fill = if hovered { CYAN } else { base };
    c.fill_px(x0, y0, x1, y1, INK);
    c.fill_px(x0 + b, y0 + b, x1 - b, y1 - b, fill);
    let hi = if hovered { Rgba::rgb(0xB8ECFF) } else { Rgba::rgb(0x2C5C9E) };
    let lo = if hovered { Rgba::rgb(0x1E9FD8) } else { Rgba::rgb(0x0A1E3C) };
    c.fill_px(x0 + b, y0 + b, x1 - b, y0 + b + line, hi);
    c.fill_px(x0 + b, y1 - b - line, x1 - b, y1 - b, lo);
    if !hovered {
        c.fill_px(x0 + b, y0 + b, x0 + b + line, y1 - b, hi);
        c.fill_px(x1 - b - line, y0 + b, x1 - b, y1 - b, lo);
    }

    let cy = (y0 + y1) / 2;
    let cell = c.pl(1.25);
    let icon_side = 12 * cell;
    let icon_x = x0 + c.pl(8.0);
    let fg = if hovered { INK } else { CYAN };
    if view.copied_ago.is_some() {
        c.icon_check(icon_x + icon_side / 2, cy, cell.max(1), if hovered { INK } else { GREEN });
    } else {
        c.draw_sprite(icon_x, cy - icon_side / 2, pix::COPY, cell, fg);
    }

    let text_x = icon_x + icon_side + c.pl(8.0);
    let right_x = x1 - c.pl(10.0);
    let max_w = right_x - text_x;

    // The prompt is also useful before the first fetch, so only an offline cache is
    // flagged ("REFRESH FIRST" still makes sense then).
    let ready = view.persisted.snapshot.is_some() && !view.offline;
    let (label, col, chip, chip_fg): (String, Rgba, &str, Rgba) = match view.copied_ago {
        Some(secs) if secs < 20 => (
            format!("COPIED! NOW PASTE IN OPENCODE ({secs}s)"),
            if hovered { INK } else { GREEN },
            "COPIED",
            if hovered { INK } else { GREEN },
        ),
        _ if !ready => (
            "COPY PROMPT FOR OPENCODE".to_string(),
            if hovered { INK } else { TEXT },
            "REFRESH FIRST",
            if hovered { INK } else { AMBER },
        ),
        _ => (
            "COPY PROMPT FOR OPENCODE".to_string(),
            if hovered { INK } else { TEXT },
            "READY",
            if hovered { INK } else { GREEN },
        ),
    };
    let chip_w = c.text_w(chip, Face::SilkBold, 8.0);
    let show_chip = chip_w + c.pl(6.0) < max_w - c.pl(60.0);
    let reserve = if show_chip { chip_w + c.pl(8.0) } else { 0 };
    let label = c.fit_px(&label, Face::SilkBold, 9.5, max_w - reserve);
    c.t_left(text_x, cy, &label, Face::SilkBold, 9.5, col);
    if show_chip {
        c.t_right(right_x, cy, chip, Face::SilkBold, 8.0, chip_fg);
    }
}

// ---------------------------------------------------------------------------
// Footer
// ---------------------------------------------------------------------------

fn draw_footer(c: &mut Canvas, l: &Layout, view: &View) {
    c.set_clip(c.fx(4.0), c.fy(4.0), c.fx(l.w - 4.0), c.fy(l.h - 4.0));
    // divider
    let dy = c.fy(l.footer_y);
    c.fill_px(c.fx(10.0), dy, c.fx(l.w - 10.0), dy + c.pl(1.0), RIM);
    c.fill_px(c.fx(10.0), dy + c.pl(1.0), c.fx(l.w - 10.0), dy + c.pl(2.0), INK);

    let cy = c.fy(l.footer_y + 4.0 + (FOOTER_H - 4.0) / 2.0);
    let p = view.persisted;
    let stamp = p.last_fetch_stamp.replace('\u{b7}', "|");
    let (dot, left): (Rgba, String) = if view.updating {
        (CYAN, "Updating models...".to_string())
    } else if view.offline {
        if p.snapshot.is_some() && !stamp.is_empty() {
            (AMBER, format!("Offline | cached {stamp}"))
        } else {
            (AMBER, "Offline | retrying soon".to_string())
        }
    } else if stamp.is_empty() {
        (MUTED, "Not updated yet".to_string())
    } else {
        (GREEN, format!("Updated {stamp}"))
    };

    // status pixel
    let s = c.pl(8.0);
    let sx = c.fx(14.0);
    let sy = cy - s / 2;
    let b = c.pl(1.0);
    c.fill_px(sx, sy, sx + s, sy + s, INK);
    c.fill_px(sx + b, sy + b, sx + s - b, sy + s - b, dot);
    if s >= 8 {
        let q = (s - 2 * b) / 3;
        c.fill_px(sx + b + q / 2, sy + b + q / 2, sx + b + q / 2 + q, sy + b + q / 2 + q, lighten(dot));
    }
    let left_x = sx + s + c.pl(6.0);

    // right summary: "N free / M issues"
    let free_n = view.free_rows.len();
    let issues = view.rows.iter().filter(|r| r.alert).count();
    let free_s = format!("{free_n} free");
    let (issue_s, issue_col) = if issues > 0 {
        (
            format!("{issues} issue{}", if issues == 1 { "" } else { "s" }),
            RED,
        )
    } else {
        ("no issues".to_string(), GREEN)
    };
    let w_free = c.text_w(&free_s, Face::Vt, 15.5);
    let w_sep = c.text_w(" \u{b7} ", Face::Vt, 15.5);
    let w_issue = c.text_w(&issue_s, Face::Vt, 15.5);
    let right_edge = c.fx(l.w - 26.0);
    let total = w_free + w_sep + w_issue;
    let mut right_start = right_edge - total;
    // On narrow widths drop the summary and let the status take the room.
    if right_start - left_x < c.pl(14.0) {
        right_start = right_edge;
    } else {
        c.draw_runs(
            right_start,
            cy,
            &[(&free_s, TEXT_DIM), (" \u{b7} ", MUTED), (&issue_s, issue_col)],
            Face::Vt,
            15.5,
            total + 2,
        );
    }
    let left_max = right_start - left_x - c.pl(8.0);
    let left_fit = c.fit_px(&left, Face::Vt, 15.5, left_max);
    c.t_left(left_x, cy, &left_fit, Face::Vt, 15.5, TEXT_DIM);

    // resize grip: staircase of chunky pixels in the bottom-right corner
    let g = c.pl(3.0);
    let step = g + c.pl(1.0);
    let base_x = c.fx(l.w - 10.0);
    let base_y = c.fy(l.h - 10.0);
    for row in 0..3 {
        for col in 0..=row {
            let x = base_x - g - col as i32 * step;
            let y = base_y - g - row as i32 * step;
            c.fill_px(x - b, y - b, x + g + b, y + g + b, INK);
            c.fill_px(x, y, x + g, y + g, FRAME_HI);
        }
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn render(view: &View, fonts: &Fonts, scale: f32, outer_w: u32, outer_h: u32) -> Pixmap {
    let sp = (SHADOW_M * scale).round() as i32;
    let w = outer_w as i32;
    let h = outer_h as i32;
    let mut c = Canvas {
        pix: Pixmap::new(outer_w, outer_h).expect("pixmap allocation"),
        w,
        h,
        sp,
        scale,
        fonts,
        clip: (0, 0, w, h),
    };
    let l = layout_for(scale, outer_w, outer_h);
    draw_card(&mut c, &l);
    c.set_clip(c.fx(4.0), c.fy(4.0), c.fx(l.w - 4.0), c.fy(l.h - 4.0));
    draw_header(&mut c, &l, view);
    draw_tabs(&mut c, &l, view);
    draw_content(&mut c, &l, view);
    c.set_clip(c.fx(4.0), c.fy(4.0), c.fx(l.w - 4.0), c.fy(l.h - 4.0));
    draw_prompt_strip(&mut c, &l, view);
    draw_footer(&mut c, &l, view);
    c.clip_all();
    c.pix
}

/// Square transparent icon containing the pixel radar logo (for the taskbar).
pub fn render_icon(fonts: &Fonts, size: u32) -> Pixmap {
    let w = size as i32;
    let mut c = Canvas {
        pix: Pixmap::new(size, size).expect("icon allocation"),
        w,
        h: w,
        sp: 0,
        scale: 1.0,
        fonts,
        clip: (0, 0, w, w),
    };
    let cell = (size / 16).max(1) as i32;
    let off = (w - cell * 16) / 2;
    c.draw_logo(off, off, cell);
    c.pix
}
