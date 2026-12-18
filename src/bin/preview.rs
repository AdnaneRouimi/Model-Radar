//! Dev-only offscreen preview renderer: dumps the widget's tabs as BMP files.
//! Build with: cargo run --release --bin preview -- <out_dir>

#![allow(dead_code)]

#[path = "../model.rs"]
mod model;
#[path = "../pix.rs"]
mod pix;
#[path = "../platform.rs"]
mod platform;
#[path = "../render.rs"]
mod render;

use model::{
    build_free_rows, build_prompt, compute_changes, config_rows, date_key, parse_config, Change,
    ConfigData, ConfigRow, FreeRow, Persisted,
};
use pix::Fonts;
use render::{render, Hit, UsageState, View, DEFAULT_H, DEFAULT_W, SHADOW_M};
use std::path::PathBuf;

fn write_bmp(path: &PathBuf, w: u32, h: u32, rgba: &[u8]) {
    let row_raw = (w * 3) as usize;
    let row_size = (row_raw + 3) & !3;
    let pixel_bytes = row_size * h as usize;
    let file_size = 54 + pixel_bytes;
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let bg = [0x4Eu8, 0x6B, 0xA8]; // desktop backdrop
    for y in (0..h).rev() {
        let start = out.len();
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let a = rgba[i + 3] as u32;
            let mix = |c: u8, b: u8| -> u8 { ((c as u32 + (b as u32 * (255 - a)) / 255).min(255)) as u8 };
            out.push(mix(rgba[i + 2], bg[2]));
            out.push(mix(rgba[i + 1], bg[1]));
            out.push(mix(rgba[i], bg[0]));
        }
        while out.len() - start < row_size {
            out.push(0);
        }
    }
    std::fs::write(path, &out).expect("write bmp");
}

struct Ctx<'a> {
    fonts: &'a Fonts,
    persisted: &'a Persisted,
    config: &'a ConfigData,
    rows: &'a [ConfigRow],
    free_rows: &'a [FreeRow],
}

impl<'a> Ctx<'a> {
    #[allow(clippy::too_many_arguments)]
    fn dump(
        &self,
        dir: &PathBuf,
        name: &str,
        tab: usize,
        hover: Hit,
        updating: bool,
        offline: bool,
        scale: f32,
        card_w: f32,
        card_h: f32,
    ) {
        let _ = (card_w, card_h);
        let usage = default_usage(self.persisted, self.free_rows);
        self.dump_with(dir, name, tab, hover, updating, offline, scale, card_w, card_h, "", usage);
    }

    #[allow(clippy::too_many_arguments)]
    fn dump_with(
        &self,
        dir: &PathBuf,
        name: &str,
        tab: usize,
        hover: Hit,
        updating: bool,
        offline: bool,
        scale: f32,
        card_w: f32,
        card_h: f32,
        sort_provider: &str,
        usage: UsageState,
    ) {
        let outer_w = ((card_w + 2.0 * SHADOW_M) * scale).round() as u32;
        let outer_h = ((card_h + 2.0 * SHADOW_M) * scale).round() as u32;
        let view = View {
            tab,
            hover,
            updating,
            offline,
            persisted: self.persisted,
            config: self.config,
            rows: self.rows,
            free_rows: self.free_rows,
            copied_ago: None,
            sort_provider,
            row_offset: [0, 0],
            usage: &usage,
        };
        let pix = render(&view, self.fonts, scale, outer_w, outer_h);
        let p = dir.join(format!("{name}.bmp"));
        write_bmp(&p, outer_w, outer_h, pix.data());
        println!("wrote {}", p.display());
    }
}

fn default_usage(persisted: &Persisted, free_rows: &[FreeRow]) -> UsageState {
    let mut u = UsageState::default();
    u.go_plan_count = model::go_plan_count(persisted.snapshot.as_ref());
    u.go_reset_hint = String::new();
    u.free_models = free_rows.iter().filter(|f| f.provider == "opencode").count();
    u
}

/// Sample numbers to show how the Usage tab looks when OpenCode has reported usage.
fn sample_usage(persisted: &Persisted, free_rows: &[FreeRow]) -> UsageState {
    let mut u = default_usage(persisted, free_rows);
    u.go.used = Some(63.0);
    u.go.limit = Some(100.0);
    u.go.right = Some("63% used".into());
    u.go.caption = Some("37% left · resets Dec 20 15:30 UTC".into());
    u.free.used = Some(46.0);
    u.free.right = Some("46 req today".into());
    u.free.caption = Some("daily cap varies · resets 00:00 UTC".into());
    u.balance.used = Some(0.83);
    u.balance.right = Some("$0.83".into());
    u.balance.caption = Some("topped up $0.83 · total $0.83".into());
    u
}

/// Usage tab when the Go monthly allowance is exhausted.
fn limit_usage(persisted: &Persisted, free_rows: &[FreeRow]) -> UsageState {
    let mut u = sample_usage(persisted, free_rows);
    u.go.used = Some(100.0);
    u.go.right = Some("100% used".into());
    u.go.caption = Some("0% left · resets Dec 20 15:30 UTC · LIMIT REACHED".into());
    u
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(args.get(1).cloned().unwrap_or_else(|| "preview".into()));
    std::fs::create_dir_all(&dir).unwrap();

    let persisted = Persisted::load(&platform::state_path());
    let cfg_text = std::fs::read_to_string(platform::config_path()).unwrap_or_default();
    let config = parse_config(&cfg_text).unwrap_or_else(|e| ConfigData {
        error: Some(e),
        ..ConfigData::default()
    });
    let rows = config_rows(
        &config,
        persisted.snapshot.as_ref(),
        persisted.prev_snapshot.as_ref(),
    );
    let mut free_rows = match persisted.snapshot.as_ref() {
        Some(s) => build_free_rows(s, &persisted.changes),
        None => Vec::new(),
    };
    // Mirror what the live Go models endpoint reports (go.monthly_usage null).
    for r in &mut free_rows {
        r.is_unlimited = matches!(
            r.model.as_str(),
            "subq-savant-1.4-free" | "iceman-contributor-free" | "beam-contributor"
        );
    }
    let fonts = Fonts::load();
    let ctx = Ctx {
        fonts: &fonts,
        persisted: &persisted,
        config: &config,
        rows: &rows,
        free_rows: &free_rows,
    };

    ctx.dump(&dir, "tab_config", 0, Hit::None, false, false, 1.25, DEFAULT_W, DEFAULT_H);
    ctx.dump(&dir, "tab_free", 1, Hit::None, false, false, 1.25, DEFAULT_W, DEFAULT_H);
    ctx.dump(&dir, "tab_alerts", 2, Hit::None, false, false, 1.25, DEFAULT_W, DEFAULT_H);
    ctx.dump(&dir, "tab_config_hover", 0, Hit::Refresh, false, false, 1.25, DEFAULT_W, DEFAULT_H);
    ctx.dump(&dir, "tab_config_prompt_hover", 0, Hit::Prompt, false, false, 1.25, DEFAULT_W, DEFAULT_H);
    ctx.dump(&dir, "tab_config_offline", 0, Hit::None, false, true, 1.25, DEFAULT_W, DEFAULT_H);
    ctx.dump(&dir, "tab_config_min", 0, Hit::Close, false, false, 1.25, 340.0, 280.0);
    ctx.dump(&dir, "tab_free_big", 1, Hit::Tab(1), false, false, 1.0, 720.0, 640.0);
    // Provider abbreviation blocks: DS first on Config, GO first on Free, plus a hover state.
    ctx.dump_with(&dir, "tab_config_ds", 0, Hit::None, false, false, 1.25, DEFAULT_W, DEFAULT_H, "deepseek", default_usage(&persisted, &free_rows));
    ctx.dump_with(&dir, "tab_config_go_hover", 0, Hit::Tab(0), false, false, 1.25, DEFAULT_W, DEFAULT_H, "", default_usage(&persisted, &free_rows));
    ctx.dump_with(&dir, "tab_free_go", 1, Hit::None, false, false, 1.25, DEFAULT_W, DEFAULT_H, "opencode-go", default_usage(&persisted, &free_rows));
    ctx.dump_with(&dir, "tab_usage_live", 2, Hit::None, false, false, 1.25, DEFAULT_W, DEFAULT_H, "", sample_usage(&persisted, &free_rows));
    ctx.dump_with(&dir, "tab_usage_limit", 2, Hit::None, false, false, 1.25, DEFAULT_W, DEFAULT_H, "", limit_usage(&persisted, &free_rows));

    // Simulated catalog changes for the Alerts tab and NEW badges.
    if let Some(snap) = persisted.snapshot.as_ref() {
        let mut prev = snap.clone();
        let mut cur = snap.clone();
        if let Some(m) = cur.providers.get_mut("opencode").and_then(|p| p.models.get_mut("hy4-flash-free")) {
            m.cost_in = 0.2;
            m.cost_out = 0.8;
        }
        if let Some(p) = cur.providers.get_mut("opencode") {
            p.models.remove("big-pickle");
        }
        let mut fresh = cur
            .providers
            .get("opencode-go")
            .and_then(|p| p.models.values().next())
            .cloned()
            .unwrap_or_default();
        fresh.cost_in = 0.0;
        fresh.cost_out = 0.0;
        fresh.status.clear();
        if let Some(p) = cur.providers.get_mut("opencode-go") {
            if let Some(m) = p.models.get_mut("beam-contributor") {
                m.status = "deprecated".into();
            }
        }
        let mut fresh2 = fresh.clone();
        fresh2.name = "Another".into();
        if let Some(p) = cur.providers.get_mut("opencode") {
            p.models.insert("brand-new-free".into(), fresh);
            p.models.insert("another-free".into(), fresh2);
        }
        prev.providers.get_mut("opencode").map(|p| p.models.remove("another-free"));
        let changes: Vec<Change> = compute_changes(&prev, &cur);
        println!("simulated changes: {}", changes.len());
        for c in &changes {
            println!("  {:?} {} {} ({})", c.kind, c.provider, c.model, c.detail);
        }
        let mut p2 = persisted.clone();
        p2.changes = changes;
        p2.baseline_only = false;
        let rows2 = config_rows(&config, Some(&cur), Some(&prev));
        let free2 = build_free_rows(&cur, &p2.changes);
        let ctx2 = Ctx {
            fonts: &fonts,
            persisted: &p2,
            config: &config,
            rows: &rows2,
            free_rows: &free2,
        };
        ctx2.dump(&dir, "tab_alerts_sim", 2, Hit::None, false, false, 1.25, DEFAULT_W, DEFAULT_H);
        ctx2.dump(&dir, "tab_free_sim", 1, Hit::None, false, false, 1.25, DEFAULT_W, DEFAULT_H);
        ctx2.dump(&dir, "tab_config_sim", 0, Hit::None, false, false, 1.25, DEFAULT_W, DEFAULT_H);
        ctx2.dump(&dir, "tab_free_updating", 1, Hit::Minimize, true, false, 1.25, DEFAULT_W, DEFAULT_H);
        ctx2.dump(&dir, "tab_alerts_offline", 2, Hit::None, false, true, 1.25, DEFAULT_W, DEFAULT_H);
    }

    // Prompt text for inspection: `preview <dir> prompt <out.txt>`.
    if args.get(2).map(|s| s.as_str()) == Some("prompt") {
        let now = platform::local_now();
        let today = date_key(now.year, now.month, now.day);
        let cfg_path = platform::config_path();
        let path_str = cfg_path.to_string_lossy().to_string();
        let file_name = cfg_path
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_else(|| path_str.clone());
        let prompt = build_prompt(&model::PromptInput {
            today: &today,
            config_file: &file_name,
            config_file_path: &path_str,
            config: &config,
            persisted: &persisted,
            free_rows: &free_rows,
            wishlist: "",
        });
        let out = args.get(3).cloned().unwrap_or_else(|| dir.join("prompt.txt").to_string_lossy().to_string());
        std::fs::write(&out, &prompt).unwrap();
        println!("prompt: {} chars, {} lines -> {}", prompt.chars().count(), prompt.lines().count(), out);
    }

    // Glyph coverage sanity check for the middle dot used in labels.
    use ab_glyph::{Font, FontRef};
    let vt = FontRef::try_from_slice(include_bytes!("../../assets/fonts/VT323-Regular.ttf")).unwrap();
    println!(
        "vt323 middle-dot glyph id = {:?}, slash id = {:?}",
        vt.glyph_id('·'),
        vt.glyph_id('/')
    );
}
