//! Live figures for the Usage tab.
//!
//! Two local/remote sources, no third-party crates:
//! - OpenCode's own SQLite database (`opencode.db`, read through the SQLite
//!   that ships with Windows): the OpenCode OAuth token and the number of
//!   free-model requests made today.
//! - The documented OpenCode Go usage endpoint, which reports how much of the
//!   5-hour / weekly / monthly allowance has been used.
//!
//! The free tier's daily cap is dynamic and is not exposed by any endpoint, so
//! that row shows today's request count instead of a made-up ratio.

use std::ffi::{c_char, c_int, c_uchar, c_void, CStr};
use std::path::{Path, PathBuf};
use std::ptr;

use serde::Deserialize;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::platform;
use crate::render::UsageInfo;

// ---------------------------------------------------------------------------
// Minimal winsqlite3 bindings (loaded at runtime, no import library needed)
// ---------------------------------------------------------------------------

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;

type DbHandle = *mut c_void;
type Stmt = *mut c_void;

type OpenV2 = unsafe extern "C" fn(*const c_char, *mut DbHandle, c_int, *const c_char) -> c_int;
type Close = unsafe extern "C" fn(DbHandle) -> c_int;
type Prepare = unsafe extern "C" fn(DbHandle, *const c_char, c_int, *mut Stmt, *mut *const c_char) -> c_int;
type BindInt64 = unsafe extern "C" fn(Stmt, c_int, i64) -> c_int;
type Step = unsafe extern "C" fn(Stmt) -> c_int;
type ColumnText = unsafe extern "C" fn(Stmt, c_int) -> *const c_uchar;
type Finalize = unsafe extern "C" fn(Stmt) -> c_int;

struct Api {
    open_v2: OpenV2,
    close: Close,
    prepare_v2: Prepare,
    bind_int64: BindInt64,
    step: Step,
    column_text: ColumnText,
    finalize: Finalize,
}

fn load_api() -> Option<Api> {
    unsafe {
        let name = platform::wide("winsqlite3.dll");
        let lib = LoadLibraryW(name.as_ptr());
        if lib.is_null() {
            return None;
        }
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let proc = GetProcAddress(lib, concat!($name, "\0").as_ptr())?;
                std::mem::transmute::<_, $ty>(proc)
            }};
        }
        Some(Api {
            open_v2: sym!("sqlite3_open_v2", OpenV2),
            close: sym!("sqlite3_close", Close),
            prepare_v2: sym!("sqlite3_prepare_v2", Prepare),
            bind_int64: sym!("sqlite3_bind_int64", BindInt64),
            step: sym!("sqlite3_step", Step),
            column_text: sym!("sqlite3_column_text", ColumnText),
            finalize: sym!("sqlite3_finalize", Finalize),
        })
    }
}

struct Db {
    db: DbHandle,
    api: Api,
}

impl Drop for Db {
    fn drop(&mut self) {
        unsafe {
            (self.api.close)(self.db);
        }
    }
}

impl Db {
    fn open(path: &Path) -> Option<Db> {
        let api = load_api()?;
        let c_path = std::ffi::CString::new(path.to_string_lossy().as_bytes()).ok()?;
        let mut db: DbHandle = ptr::null_mut();
        let rc = unsafe { (api.open_v2)(c_path.as_ptr(), &mut db, SQLITE_OPEN_READONLY, ptr::null()) };
        if rc != SQLITE_OK || db.is_null() {
            if !db.is_null() {
                unsafe { (api.close)(db) };
            }
            return None;
        }
        Some(Db { db, api })
    }

    /// Runs `sql` and returns the first column of every row as text.
    fn query_text(&self, sql: &str, bind: &[i64]) -> Option<Vec<String>> {
        let c_sql = std::ffi::CString::new(sql).ok()?;
        let mut stmt: Stmt = ptr::null_mut();
        let rc = unsafe {
            (self.api.prepare_v2)(self.db, c_sql.as_ptr(), -1, &mut stmt, ptr::null_mut())
        };
        if rc != SQLITE_OK || stmt.is_null() {
            return None;
        }
        for (i, v) in bind.iter().enumerate() {
            unsafe { (self.api.bind_int64)(stmt, (i + 1) as c_int, *v) };
        }
        let mut out = Vec::new();
        loop {
            let rc = unsafe { (self.api.step)(stmt) };
            if rc != SQLITE_ROW {
                break;
            }
            let p = unsafe { (self.api.column_text)(stmt, 0) };
            if !p.is_null() {
                let text = unsafe { CStr::from_ptr(p as *const c_char) };
                out.push(text.to_string_lossy().into_owned());
            }
        }
        unsafe { (self.api.finalize)(stmt) };
        Some(out)
    }
}

// ---------------------------------------------------------------------------
// OpenCode local state
// ---------------------------------------------------------------------------

/// OpenCode's data directory (`opencode.db` lives here).
pub fn db_path() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(xdg).join("opencode").join("opencode.db"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        candidates.push(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("opencode")
                .join("opencode.db"),
        );
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("opencode").join("opencode.db"));
    }
    candidates.into_iter().find(|p| p.exists())
}

/// OpenCode account OAuth token stored in the local database.
pub struct Token {
    pub access: String,
    pub expires_ms: i64,
}

/// First credential row for `integration` as JSON (integration is one of our
/// own constants, never user input).
fn credential_json(integration: &str) -> Option<serde_json::Value> {
    debug_assert!(integration
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
    let db = Db::open(&db_path()?)?;
    let rows = db.query_text(
        &format!(
            "select value from credential where integration_id='{integration}' and active=1 \
             order by time_updated desc limit 1"
        ),
        &[],
    )?;
    serde_json::from_str(rows.first()?).ok()
}

pub fn access_token() -> Option<Token> {
    let value = credential_json("opencode")?;
    let access = value.get("access")?.as_str()?.to_string();
    if access.is_empty() {
        return None;
    }
    let mut expires_ms = value.get("expires").and_then(|e| e.as_i64()).unwrap_or(0);
    // Older builds stored seconds; normalise to milliseconds.
    if expires_ms > 0 && expires_ms < 100_000_000_000 {
        expires_ms *= 1000;
    }
    Some(Token { access, expires_ms })
}

fn utc_midnight_unix() -> i64 {
    let now = platform::unix_now();
    now - now.rem_euclid(86_400)
}

/// Number of requests to free models (`opencode` provider) since 00:00 UTC.
pub fn free_requests_today(free_ids: &[String]) -> Option<u64> {
    let db = Db::open(&db_path()?)?;
    let mut sql = String::from(
        "select count(*) from session_message where type='assistant' and time_created >= ?1 \
         and data like '%\"providerID\":\"opencode\"%' \
         and data not like '%\"providerID\":\"opencode-go\"%' \
         and (data like '%\"id\":\"%free%\"%'",
    );
    for id in free_ids {
        let safe = id.replace('\'', "''");
        sql.push_str(&format!(" or data like '%\"id\":\"{safe}\"%'"));
    }
    sql.push(')');
    let rows = db.query_text(&sql, &[utc_midnight_unix() * 1000])?;
    rows.first()?.trim().parse().ok()
}

// ---------------------------------------------------------------------------
// OpenCode Go usage endpoint
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default, Clone, Debug)]
pub struct Meter {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub percent: f64,
    #[serde(default, rename = "resetsAt")]
    pub resets_at: String,
}

#[derive(Deserialize, Default, Clone, Debug)]
pub struct GoWindows {
    #[serde(default)]
    pub rolling: Meter,
    #[serde(default)]
    pub weekly: Meter,
    #[serde(default)]
    pub monthly: Meter,
}

#[derive(Deserialize)]
struct UsageEnvelope {
    usage: GoWindows,
}

/// GET https://opencode.ai/inference/go/v1/usage (Bearer token = OpenCode key).
pub fn fetch_go_usage(token: &str) -> Result<GoWindows, String> {
    let auth = format!("Authorization: Bearer {token}\r\n");
    let body = platform::http_get_headers("opencode.ai", "/inference/go/v1/usage", &auth)?;
    let text = String::from_utf8(body).map_err(|_| "usage response is not UTF-8".to_string())?;
    let envelope: UsageEnvelope =
        serde_json::from_str(&text).map_err(|e| format!("usage response: {e}"))?;
    Ok(envelope.usage)
}

/// GET https://opencode.ai/inference/go/v1/models and keep the ids with no
/// monthly cap (`go.monthly_usage` is null, shown as ∞ in the console).
pub fn fetch_unlimited_models(token: &str) -> Result<Vec<String>, String> {
    let auth = format!("Authorization: Bearer {token}\r\n");
    let body = platform::http_get_headers("opencode.ai", "/inference/go/v1/models", &auth)?;
    let text = String::from_utf8(body).map_err(|_| "models response is not UTF-8".to_string())?;
    let root: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("models response: {e}"))?;
    let items = root
        .get("data")
        .or_else(|| root.get("models"))
        .and_then(|d| d.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for m in items {
        let Some(id) = m.get("id").and_then(|i| i.as_str()) else {
            continue;
        };
        let unlimited = m
            .get("go")
            .and_then(|g| g.get("monthly_usage"))
            .map(|u| u.is_null())
            .unwrap_or(false);
        if unlimited {
            out.push(id.to_string());
        }
    }
    Ok(out)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "2026-12-20T15:30:24.000Z" -> "Dec 20 15:30 UTC".
fn fmt_reset(iso: &str) -> String {
    let mut parts = iso.split('T');
    let date = parts.next().unwrap_or("");
    let time = parts.next().unwrap_or("");
    let mut d = date.split('-');
    let _year = d.next();
    let month: usize = d.next().and_then(|m| m.parse().ok()).unwrap_or(0);
    let day = d.next().unwrap_or("");
    let hm: String = time.chars().take(5).collect();
    if (1..=12).contains(&month) && !day.is_empty() && hm.len() == 5 {
        format!("{} {} {} UTC", MONTHS[month - 1], day, hm)
    } else if iso.is_empty() {
        String::new()
    } else {
        format!("{iso} UTC")
    }
}

fn now_ms() -> i64 {
    platform::unix_now() * 1000
}

// ---------------------------------------------------------------------------
// API balance (DeepSeek)
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default, Clone, Debug)]
pub struct BalanceInfo {
    #[serde(default)]
    pub currency: String,
    #[serde(default)]
    pub total_balance: String,
    #[serde(default)]
    pub granted_balance: String,
    #[serde(default)]
    pub topped_up_balance: String,
}

#[derive(Deserialize)]
struct BalanceEnvelope {
    #[serde(default)]
    is_available: bool,
    #[serde(default)]
    balance_infos: Vec<BalanceInfo>,
}

/// GET https://api.deepseek.com/user/balance (Bearer key from OpenCode's store).
pub fn fetch_balance(key: &str) -> Result<(bool, BalanceInfo), String> {
    let auth = format!("Authorization: Bearer {key}\r\n");
    let body = platform::http_get_headers("api.deepseek.com", "/user/balance", &auth)?;
    let text = String::from_utf8(body).map_err(|_| "balance response is not UTF-8".to_string())?;
    let envelope: BalanceEnvelope =
        serde_json::from_str(&text).map_err(|e| format!("balance response: {e}"))?;
    let info = envelope
        .balance_infos
        .into_iter()
        .next()
        .ok_or_else(|| "no balance info".to_string())?;
    Ok((envelope.is_available, info))
}

fn currency_prefix(currency: &str) -> &'static str {
    match currency {
        "USD" => "$",
        "EUR" => "€",
        _ => "",
    }
}

/// Everything the Usage tab shows from the live sources.
#[derive(Default, Clone, Debug)]
pub struct LiveUsage {
    pub go: UsageInfo,
    pub free: UsageInfo,
    pub balance: UsageInfo,
    /// Model ids with no monthly Go cap.
    pub unlimited: Vec<String>,
}

/// Fills the Usage rows from the live sources (background-thread safe).
pub fn collect(free_ids: Vec<String>) -> LiveUsage {
    let mut out = LiveUsage::default();

    if let Some(token) = access_token() {
        if token.expires_ms > 0 && token.expires_ms < now_ms() {
            out.go.reset = "sign in to OpenCode".into();
        } else {
            if let Ok(w) = fetch_go_usage(&token.access) {
                let pct = w.monthly.percent.clamp(0.0, 100.0);
                out.go.used = Some(pct);
                out.go.limit = Some(100.0);
                out.go.reset = format!("resets {}", fmt_reset(&w.monthly.resets_at));
                out.go.right = Some(format!("{pct:.0}% used"));
                let mut caption = format!("{:.0}% left", (100.0 - pct).max(0.0));
                if w.rolling.percent > 0.0 {
                    caption.push_str(&format!(" · 5h {:.0}%", w.rolling.percent));
                }
                if w.weekly.percent > 0.0 {
                    caption.push_str(&format!(" · wk {:.0}%", w.weekly.percent));
                }
                caption.push_str(&format!(" · {}", out.go.reset));
                if w.monthly.status == "rate-limited" {
                    caption.push_str(" · LIMIT REACHED");
                }
                out.go.caption = Some(caption);
            }
            if let Ok(ids) = fetch_unlimited_models(&token.access) {
                out.unlimited = ids;
            }
        }
    }

    if let Some(n) = free_requests_today(&free_ids) {
        out.free.used = Some(n as f64);
        out.free.right = Some(format!("{n} req today"));
        out.free.caption = Some("daily cap varies · resets 00:00 UTC".into());
    }

    if let Some(key) = credential_json("deepseek")
        .and_then(|v| v.get("key").and_then(|k| k.as_str()).map(str::to_string))
    {
        if let Ok((available, b)) = fetch_balance(&key) {
            let sym = currency_prefix(&b.currency);
            let money = |s: &str| format!("{sym}{s}");
            let topped: f64 = b.topped_up_balance.parse().unwrap_or(0.0);
            out.balance.used = Some(topped);
            out.balance.right = Some(money(&b.topped_up_balance));
            let granted: f64 = b.granted_balance.parse().unwrap_or(0.0);
            let mut caption = if granted > 0.0 {
                format!(
                    "topped up {} · granted {} · total {}",
                    money(&b.topped_up_balance),
                    money(&b.granted_balance),
                    money(&b.total_balance)
                )
            } else {
                format!(
                    "topped up {} · total {}",
                    money(&b.topped_up_balance),
                    money(&b.total_balance)
                )
            };
            if !available {
                caption.push_str(" · unavailable");
            }
            out.balance.caption = Some(caption);
        }
    }

    out
}
