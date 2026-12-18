//! Data model, models.dev parsing, diffing and opencode.json analysis.
//! Pure logic only (no Win32 calls) so it can be unit-tested on any host.

use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub const PROVIDER_OPENCODE: &str = "opencode";
pub const PROVIDER_GO: &str = "opencode-go";

// ---------------------------------------------------------------------------
// Snapshot (reduced models.dev data)
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ModelInfo {
    #[serde(default)]
    pub name: String,
    /// USD per 1M input tokens. -1.0 means "not listed".
    #[serde(default)]
    pub cost_in: f64,
    /// USD per 1M output tokens. -1.0 means "not listed".
    #[serde(default)]
    pub cost_out: f64,
    /// "", "beta" or "deprecated"
    #[serde(default)]
    pub status: String,
    /// YYYY-MM-DD
    #[serde(default)]
    pub release: String,
    /// Catalog description (one sentence, used by the prompt builder).
    #[serde(default)]
    pub description: String,
    /// Context window in tokens; 0 when not listed.
    #[serde(default)]
    pub ctx: u64,
    /// Max output tokens; 0 when not listed.
    #[serde(default)]
    pub max_out: u64,
    /// Accepts image / file input.
    #[serde(default)]
    pub vision: bool,
    /// Supports tool calling.
    #[serde(default)]
    pub tools: bool,
    /// True when the catalog said `tool_call: true` (older snapshots omit it).
    #[serde(default)]
    pub tools_known: bool,
}

impl ModelInfo {
    pub fn is_free(&self) -> bool {
        self.cost_in == 0.0 && self.cost_out == 0.0
    }
    pub fn is_paid(&self) -> bool {
        self.cost_in > 0.0 || self.cost_out > 0.0
    }
    pub fn is_deprecated(&self) -> bool {
        self.status.eq_ignore_ascii_case("deprecated")
    }
    pub fn is_beta(&self) -> bool {
        self.status.eq_ignore_ascii_case("beta")
    }
    /// Free and not deprecated: belongs to the current free selection.
    pub fn free_active(&self) -> bool {
        self.is_free() && !self.is_deprecated()
    }
    /// "limited time" / "limited" in the catalog description: a promo with no stated end date.
    pub fn limited(&self) -> bool {
        self.description.to_ascii_lowercase().contains("limited")
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct ProviderSnap {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub models: BTreeMap<String, ModelInfo>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Snapshot {
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderSnap>,
}

impl Snapshot {
    pub fn get(&self, provider: &str, model: &str) -> Option<&ModelInfo> {
        self.providers.get(provider)?.models.get(model)
    }
    pub fn has_provider(&self, provider: &str) -> bool {
        self.providers.contains_key(provider)
    }
}

#[derive(Deserialize)]
struct RawProvider {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    models: BTreeMap<String, RawModel>,
}

#[derive(Deserialize)]
struct RawModel {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    cost: Option<RawCost>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    last_updated: Option<String>,
    #[serde(default)]
    limit: Option<RawLimit>,
    #[serde(default)]
    attachment: Option<bool>,
    #[serde(default)]
    tool_call: Option<bool>,
    #[serde(default)]
    modalities: Option<RawModalities>,
}

#[derive(Deserialize)]
struct RawLimit {
    #[serde(default)]
    context: Option<u64>,
    #[serde(default)]
    output: Option<u64>,
}

#[derive(Deserialize)]
struct RawModalities {
    #[serde(default)]
    input: Vec<String>,
}

#[derive(Deserialize)]
struct RawCost {
    #[serde(default)]
    input: Option<f64>,
    #[serde(default)]
    output: Option<f64>,
}

/// Deserialize only the providers we care about; everything else is skipped
/// with `IgnoredAny` so we never materialise the whole 7 MB JSON tree.
struct ApiSeed<'a>(&'a BTreeSet<String>);

impl<'de> serde::de::DeserializeSeed<'de> for ApiSeed<'_> {
    type Value = Snapshot;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Snapshot, D::Error> {
        deserializer.deserialize_map(ApiVisitor(self.0))
    }
}

struct ApiVisitor<'a>(&'a BTreeSet<String>);

impl<'de> Visitor<'de> for ApiVisitor<'_> {
    type Value = Snapshot;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a models.dev provider map")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Snapshot, A::Error> {
        let mut snap = Snapshot::default();
        while let Some(key) = map.next_key::<String>()? {
            if self.0.contains(&key) {
                let raw: RawProvider = map.next_value()?;
                let mut models = BTreeMap::new();
                for (id, m) in raw.models {
                    let (cost_in, cost_out) = match &m.cost {
                        Some(c) => (
                            c.input.unwrap_or(-1.0),
                            c.output.unwrap_or(-1.0),
                        ),
                        None => (-1.0, -1.0),
                    };
                    let mut release = m.release_date.unwrap_or_default();
                    if release.is_empty() {
                        release = m.last_updated.unwrap_or_default();
                    }
                    let (ctx, max_out) = match &m.limit {
                        Some(l) => (l.context.unwrap_or(0), l.output.unwrap_or(0)),
                        None => (0, 0),
                    };
                    let image = m
                        .modalities
                        .as_ref()
                        .map(|md| md.input.iter().any(|i| i.eq_ignore_ascii_case("image")))
                        .unwrap_or(false);
                    models.insert(
                        id,
                        ModelInfo {
                            name: m.name.unwrap_or_default(),
                            cost_in,
                            cost_out,
                            status: m.status.unwrap_or_default().to_ascii_lowercase(),
                            release,
                            description: m.description.unwrap_or_default(),
                            ctx,
                            max_out,
                            vision: m.attachment.unwrap_or(false) || image,
                            tools: m.tool_call.unwrap_or(true),
                            tools_known: m.tool_call.is_some(),
                        },
                    );
                }
                snap.providers.insert(
                    key,
                    ProviderSnap {
                        name: raw.name.unwrap_or_default(),
                        models,
                    },
                );
            } else {
                let _: IgnoredAny = map.next_value()?;
            }
        }
        Ok(snap)
    }
}

pub fn parse_api(json: &str, wanted: &BTreeSet<String>) -> Result<Snapshot, String> {
    let mut de = serde_json::Deserializer::from_str(json);
    let snap = serde::de::DeserializeSeed::deserialize(ApiSeed(wanted), &mut de)
        .map_err(|e| format!("models.dev parse error: {e}"))?;
    de.end().map_err(|e| format!("models.dev parse error: {e}"))?;
    Ok(snap)
}

// ---------------------------------------------------------------------------
// Changes between two snapshots
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    NewFree,
    BecamePaid,
    Deprecated,
    Removed,
}

impl ChangeKind {
    fn rank(self) -> u8 {
        match self {
            ChangeKind::NewFree => 0,
            ChangeKind::BecamePaid => 1,
            ChangeKind::Deprecated => 2,
            ChangeKind::Removed => 3,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Change {
    pub kind: ChangeKind,
    pub provider: String,
    pub model: String,
    /// Short human text, e.g. "new free", "now paid · $0.10 / $0.50 per 1M".
    #[serde(default)]
    pub detail: String,
}

fn fmt_price(v: f64) -> String {
    if v < 0.0 {
        return "?".into();
    }
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_string()
}

/// True when the model is part of the OpenCode Go plan: Go ids without the "free" marker
/// (the free ones are promo models, paid ones are metered under the monthly quota).
pub fn is_go_plan_model(provider: &str, model: &str) -> bool {
    provider == PROVIDER_GO && !model.to_ascii_lowercase().contains("free")
}

/// How many Go-plan (non-free) models the catalog lists for the tracked snapshot.
pub fn go_plan_count(snap: Option<&Snapshot>) -> usize {
    snap.and_then(|s| s.providers.get(PROVIDER_GO))
        .map(|p| p.models.keys().filter(|id| is_go_plan_model(PROVIDER_GO, id)).count())
        .unwrap_or(0)
}

pub fn price_text(cost_in: f64, cost_out: f64) -> String {
    format!(
        "${} / ${} per 1M",
        fmt_price(cost_in),
        fmt_price(cost_out)
    )
}

/// Compare previous and current snapshot for the tracked providers.
/// Providers that did not exist in the previous snapshot are skipped so that
/// adding a new provider to the config never produces bogus "new free" noise.
pub fn compute_changes(prev: &Snapshot, cur: &Snapshot) -> Vec<Change> {
    let mut out = Vec::new();
    for (prov, cur_p) in &cur.providers {
        let Some(prev_p) = prev.providers.get(prov) else {
            continue;
        };
        for (id, m) in &cur_p.models {
            let was = prev_p.models.get(id);
            let prev_free = was.map(|w| w.free_active()).unwrap_or(false);

            if m.free_active() && !prev_free {
                let detail = match was {
                    None => "new free".to_string(),
                    Some(w) if w.is_paid() => "now free (was paid)".to_string(),
                    Some(_) => "free again".to_string(),
                };
                out.push(Change {
                    kind: ChangeKind::NewFree,
                    provider: prov.clone(),
                    model: id.clone(),
                    detail,
                });
            }

            if let Some(w) = was {
                if m.is_paid() && w.is_free() && !w.is_deprecated() {
                    out.push(Change {
                        kind: ChangeKind::BecamePaid,
                        provider: prov.clone(),
                        model: id.clone(),
                        detail: format!("now paid · {}", price_text(m.cost_in, m.cost_out)),
                    });
                }
                if m.is_deprecated() && !w.is_deprecated() {
                    out.push(Change {
                        kind: ChangeKind::Deprecated,
                        provider: prov.clone(),
                        model: id.clone(),
                        detail: "marked deprecated".to_string(),
                    });
                }
            }
        }
        for (id, _) in &prev_p.models {
            if !cur_p.models.contains_key(id) {
                out.push(Change {
                    kind: ChangeKind::Removed,
                    provider: prov.clone(),
                    model: id.clone(),
                    detail: "removed from catalog".to_string(),
                });
            }
        }
    }

    out.sort_by(|a, b| {
        a.kind
            .rank()
            .cmp(&b.kind.rank())
            .then(provider_rank(&a.provider).cmp(&provider_rank(&b.provider)))
            .then(a.model.cmp(&b.model))
    });
    out
}

// ---------------------------------------------------------------------------
// opencode.json config
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct ConfigRef {
    pub provider: String,
    pub model: String,
    pub roles: Vec<String>,
    pub declared: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ConfigData {
    pub delegations: Vec<ConfigRef>,
    pub declared: Vec<ConfigRef>,
    pub error: Option<String>,
}

const ROLE_PRIORITY: &[&str] = &[
    "main",
    "small",
    "title",
    "summary",
    "compaction",
    "explore",
    "general",
    "browser",
    "plan",
    "build",
];

fn split_model_ref(s: &str) -> (String, String) {
    match s.split_once('/') {
        Some((p, m)) => (p.trim().to_string(), m.trim().to_string()),
        None => (String::new(), s.trim().to_string()),
    }
}

fn role_rank(role: &str) -> usize {
    ROLE_PRIORITY
        .iter()
        .position(|r| *r == role)
        .unwrap_or(ROLE_PRIORITY.len())
}

pub fn parse_config(text: &str) -> Result<ConfigData, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("opencode.json: {e}"))?;

    // Delegations ordered main -> small -> agents in priority order.
    let ordered = order_delegations(&v);

    // Custom provider model declarations (providers.*.models / provider.*.models).
    let mut declared: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for key in ["providers", "provider"] {
        if let Some(obj) = v.get(key).and_then(|x| x.as_object()) {
            for (prov, pval) in obj {
                if let Some(models) = pval.get("models").and_then(|x| x.as_object()) {
                    for model_id in models.keys() {
                        let key = (prov.clone(), model_id.clone());
                        declared.entry(key).or_insert_with(|| vec!["declared".to_string()]);
                    }
                }
            }
        }
    }

    let declared_refs = declared
        .into_iter()
        .filter(|(k, _)| !ordered.iter().any(|r| (&r.provider, &r.model) == (&k.0, &k.1)))
        .map(|((provider, model), roles)| ConfigRef {
            provider,
            model,
            roles,
            declared: true,
        })
        .collect();

    Ok(ConfigData {
        delegations: ordered,
        declared: declared_refs,
        error: None,
    })
}

/// Build delegation refs preserving main -> small -> agent priority order.
fn order_delegations(v: &Value) -> Vec<ConfigRef> {
    let mut order: Vec<(String, String)> = Vec::new();
    let mut roles: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();

    let mut push = |raw: &str, role: &str| {
        let raw = raw.trim();
        if raw.is_empty() {
            return;
        }
        let (prov, model) = split_model_ref(raw);
        let key = (prov, model);
        if !roles.contains_key(&key) {
            order.push(key.clone());
        }
        let r = roles.entry(key).or_default();
        if !r.iter().any(|x| x == role) {
            r.push(role.to_string());
        }
    };

    if let Some(m) = v.get("model").and_then(|x| x.as_str()) {
        push(m, "main");
    }
    if let Some(m) = v.get("small_model").and_then(|x| x.as_str()) {
        push(m, "small");
    }
    let mut agent_models: Vec<(String, String)> = Vec::new();
    for key in ["agents", "agent"] {
        if let Some(obj) = v.get(key).and_then(|x| x.as_object()) {
            for (name, val) in obj {
                if let Some(m) = val.get("model").and_then(|x| x.as_str()) {
                    agent_models.push((name.clone(), m.to_string()));
                }
            }
        }
    }
    agent_models.sort_by(|a, b| {
        role_rank(&a.0)
            .cmp(&role_rank(&b.0))
            .then(a.0.cmp(&b.0))
    });
    for (name, model) in &agent_models {
        push(model, name);
    }

    order
        .into_iter()
        .map(|key| {
            let r = roles.remove(&key).unwrap_or_default();
            ConfigRef {
                provider: key.0,
                model: key.1,
                roles: r,
                declared: false,
            }
        })
        .collect()
}

/// Providers we need to keep from models.dev for this config.
pub fn wanted_providers(cfg: &ConfigData) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    set.insert(PROVIDER_OPENCODE.to_string());
    set.insert(PROVIDER_GO.to_string());
    for r in cfg.delegations.iter().chain(cfg.declared.iter()) {
        if !r.provider.is_empty() {
            set.insert(r.provider.clone());
        }
    }
    set
}

// ---------------------------------------------------------------------------
// Presentation helpers (pure strings, shared by UI and tests)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Good,
    Info,
    Warn,
    Alert,
}

/// Short label used in prose: "OpenCode", "OpenCode Go", "DeepSeek", ...
pub fn prov_label(provider: &str) -> String {
    match provider {
        PROVIDER_OPENCODE => "OpenCode".into(),
        PROVIDER_GO => "OpenCode Go".into(),
        "" => "unknown".into(),
        other => {
            let mut c = other.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => other.into(),
            }
        }
    }
}

/// Very short label for tight spaces: "OpenCode", "Go", "DeepSeek".
pub fn prov_short(provider: &str) -> String {
    match provider {
        PROVIDER_OPENCODE => "OpenCode".into(),
        PROVIDER_GO => "Go".into(),
        other => prov_label(other),
    }
}

/// 2-letter tag for a provider (used by tests; the UI now shows full provider names).
#[cfg(test)]
pub fn prov_tag(provider: &str) -> String {
    match provider {
        PROVIDER_OPENCODE => "OC".into(),
        PROVIDER_GO => "GO".into(),
        "deepseek" => "DS".into(),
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

fn provider_rank(p: &str) -> u8 {
    match p {
        PROVIDER_OPENCODE => 0,
        PROVIDER_GO => 1,
        _ => 2,
    }
}

#[derive(Clone, Debug)]
pub struct ConfigRow {
    pub provider: String,
    pub model: String,
    pub pill: String,
    pub tone: Tone,
    pub secondary_left: String,
    pub note: Option<String>,
    pub note_tone: Tone,
    /// Counted as a config issue (deprecated, removed, missing, became paid).
    pub alert: bool,
    #[allow(dead_code)]
    pub declared: bool,
}

fn find_elsewhere(snap: &Snapshot, excluding: &str, model: &str) -> Option<(String, bool)> {
    let mut cands: Vec<&String> = snap.providers.keys().collect();
    cands.sort_by_key(|p| provider_rank(p));
    for prov in cands {
        if prov == excluding {
            continue;
        }
        if let Some(m) = snap.get(prov, model) {
            return Some((prov.clone(), m.free_active()));
        }
    }
    None
}

pub fn classify_ref(
    r: &ConfigRef,
    snap: Option<&Snapshot>,
    prev: Option<&Snapshot>,
) -> ConfigRow {
    let secondary_left = if r.declared {
        "declared in config".to_string()
    } else {
        r.roles.join(" · ")
    };
    let mut row = ConfigRow {
        provider: r.provider.clone(),
        model: r.model.clone(),
        pill: "UNKNOWN".into(),
        tone: Tone::Info,
        secondary_left,
        note: None,
        note_tone: Tone::Info,
        alert: false,
        declared: r.declared,
    };

    let Some(snap) = snap else {
        row.note = Some("waiting for first update".into());
        return row;
    };

    let provider_known = snap.has_provider(&r.provider);
    if let Some(m) = snap.get(&r.provider, &r.model) {
        let was = prev.and_then(|p| p.get(&r.provider, &r.model));
        if m.is_deprecated() {
            row.pill = "DEPRECATED".into();
            row.tone = Tone::Alert;
            row.alert = true;
            row.note = Some("marked deprecated".into());
            row.note_tone = Tone::Alert;
        } else if m.is_paid() {
            let was_free = was.map(|w| w.free_active()).unwrap_or(false);
            if was_free {
                row.pill = "NOW PAID".into();
                row.tone = Tone::Alert;
                row.alert = true;
                row.note = Some(price_text(m.cost_in, m.cost_out));
                row.note_tone = Tone::Alert;
            } else {
                row.pill = "PAID".into();
                row.tone = Tone::Warn;
                row.note = Some(price_text(m.cost_in, m.cost_out));
                row.note_tone = Tone::Warn;
            }
        } else if m.is_free() {
            row.pill = "FREE".into();
            row.tone = Tone::Good;
            row.note_tone = Tone::Info;
            row.note = if m.is_beta() { Some("beta".into()) } else { None };
        } else {
            row.pill = "UNKNOWN".into();
            row.tone = Tone::Info;
            row.note = Some("price not listed".into());
        }
        return row;
    }

    // Model not found in the requested provider.
    if !provider_known {
        if r.declared {
            row.pill = "CUSTOM".into();
            row.tone = Tone::Info;
            row.note = Some("provider not in models.dev".into());
            row.note_tone = Tone::Info;
        } else {
            row.pill = "UNKNOWN".into();
            row.tone = Tone::Alert;
            row.alert = true;
            row.note = Some(format!("provider {} not in models.dev", prov_label(&r.provider)));
            row.note_tone = Tone::Alert;
        }
        return row;
    }

    let existed = prev
        .and_then(|p| p.get(&r.provider, &r.model))
        .is_some();
    row.pill = if existed { "REMOVED".into() } else { "MISSING".into() };
    row.tone = Tone::Alert;
    row.alert = true;
    let elsewhere = find_elsewhere(snap, &r.provider, &r.model);
    match elsewhere {
        Some((prov, true)) => {
            row.note = Some(format!(
                "not in {} · free in {}",
                prov_short(&r.provider),
                prov_label(&prov)
            ));
            row.note_tone = Tone::Warn;
        }
        Some((prov, false)) => {
            row.note = Some(format!(
                "not in {} · listed in {}",
                prov_short(&r.provider),
                prov_label(&prov)
            ));
            row.note_tone = Tone::Warn;
        }
        None => {
            row.note = Some(format!(
                "{} — {}",
                if existed { "removed from catalog" } else { "not offered" },
                prov_label(&r.provider)
            ));
            row.note_tone = Tone::Alert;
        }
    }
    row
}

/// Build all config rows: delegations first, then declarations.
pub fn config_rows(
    cfg: &ConfigData,
    snap: Option<&Snapshot>,
    prev: Option<&Snapshot>,
) -> Vec<ConfigRow> {
    cfg.delegations
        .iter()
        .chain(cfg.declared.iter())
        .map(|r| classify_ref(r, snap, prev))
        .collect()
}

// ---------------------------------------------------------------------------
// Free selection rows
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct FreeRow {
    pub provider: String,
    pub model: String,
    pub is_new: bool,
    pub is_beta: bool,
    pub is_promo: bool,
    /// No monthly cap on Go (`go.monthly_usage` is null upstream).
    pub is_unlimited: bool,
    pub release: String,
}

fn has_promo_keyword(id: &str, name: &str) -> bool {
    let hay = format!(" {} {} ", id.to_ascii_lowercase(), name.to_ascii_lowercase());
    const WORDS: [&str; 8] = [
        "preview",
        " alpha",
        "alpha-",
        "-alpha",
        "contributor",
        "unlimited",
        "trial",
        " -exp",
    ];
    WORDS.iter().any(|w| hay.contains(w))
}

/// All active free models across the tracked providers, promo / new first.
pub fn build_free_rows(snap: &Snapshot, changes: &[Change]) -> Vec<FreeRow> {
    let new_keys: BTreeSet<(String, String)> = changes
        .iter()
        .filter(|c| c.kind == ChangeKind::NewFree)
        .map(|c| (c.provider.clone(), c.model.clone()))
        .collect();

    let mut rows = Vec::new();
    for (prov, p) in &snap.providers {
        for (id, m) in &p.models {
            if !m.free_active() {
                continue;
            }
            rows.push(FreeRow {
                provider: prov.clone(),
                model: id.clone(),
                is_new: new_keys.contains(&(prov.clone(), id.clone())),
                is_beta: m.is_beta(),
                is_promo: has_promo_keyword(id, &m.name),
                is_unlimited: false,
                release: m.release.clone(),
            });
        }
    }

    rows.sort_by(|a, b| {
        (!a.is_new)
            .cmp(&!b.is_new)
            .then((!a.is_beta).cmp(&!b.is_beta))
            .then((!a.is_promo).cmp(&!b.is_promo))
            .then(provider_rank(&a.provider).cmp(&provider_rank(&b.provider)))
            .then(b.release.cmp(&a.release))
            .then(a.model.cmp(&b.model))
    });
    rows
}
// ---------------------------------------------------------------------------
// Prompt builder: "grill me" form for OpenCode to update opencode.json
// ---------------------------------------------------------------------------

/// One role line of the current config: `model`, `small_model`, an agent, or a declared model.
#[derive(Clone, Debug, PartialEq)]
pub struct RoleLine {
    /// "model", "small_model", an agent name, or "declared".
    pub role: String,
    pub current: String,
    pub state: String,
    pub tone: Tone,
    /// Suggested free replacement when the current model is a problem.
    pub replacement: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PromptInput<'a> {
    /// Local "YYYY-MM-DD".
    pub today: &'a str,
    /// "opencode.json", or `%OPENCODE_CONFIG%` when set.
    pub config_file: &'a str,
    /// Full path of the config on disk (shown to OpenCode so it can edit it).
    pub config_file_path: &'a str,
    pub config: &'a ConfigData,
    pub persisted: &'a Persisted,
    pub free_rows: &'a [FreeRow],
    /// Extra notes typed into "Your wish list".
    pub wishlist: &'a str,
}

const ROLE_ORDER: [&str; 10] = [
    "model",
    "small_model",
    "title",
    "summary",
    "compaction",
    "explore",
    "general",
    "browser",
    "plan",
    "build",
];

/// Days since 1970-01-01 for a "YYYY-MM-DD" date (Howard Hinnant's algorithm).
/// Returns None when the string is not a valid date.
pub fn days_from_civil(date: &str) -> Option<i64> {
    let mut parts = date.trim().splitn(3, '-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn ref_str(provider: &str, model: &str) -> String {
    if provider.is_empty() {
        model.to_string()
    } else {
        format!("{provider}/{model}")
    }
}

fn is_free_id(id: &str) -> bool {
    id.to_ascii_lowercase().contains("free")
}

fn role_is_utility(role: &str) -> bool {
    matches!(role, "small_model" | "title" | "summary" | "compaction")
}

fn tokens_text(n: u64) -> String {
    if n == 0 {
        return "n/a".into();
    }
    if n >= 1_000_000 {
        let v = n as f64 / 1_000_000.0;
        if (v - v.round()).abs() < 0.05 {
            return format!("{}M", v.round() as u64);
        }
        let s = format!("{v:.1}");
        return format!("{}M", s.trim_end_matches(".0"));
    }
    format!("{}k", n / 1000)
}

fn free_notes(snap: &Snapshot, f: &FreeRow) -> Vec<&'static str> {
    let mut notes = Vec::new();
    let Some(m) = snap.get(&f.provider, &f.model) else {
        return notes;
    };
    if f.is_new {
        notes.push("NEW");
    }
    if f.is_beta {
        notes.push("BETA");
    }
    if f.is_promo {
        notes.push("PROMO");
    }
    if m.limited() {
        notes.push("LIMITED TIME");
    } else if !is_free_id(&f.model) && !f.is_promo {
        notes.push("no 'free' in id");
    }
    let now_free = snap
        .get(PROVIDER_OPENCODE, &f.model)
        .map(|m| m.free_active())
        .unwrap_or(false);
    let go_free = snap
        .get(PROVIDER_GO, &f.model)
        .map(|m| m.free_active())
        .unwrap_or(false);
    if now_free && go_free {
        notes.push("in both");
    }
    notes
}

fn free_capability(m: &ModelInfo) -> String {
    let mut s = format!("ctx {}", tokens_text(m.ctx));
    if m.max_out > 0 {
        s.push_str(&format!(", out {}", tokens_text(m.max_out)));
    }
    if m.vision {
        s.push_str(", vision");
    }
    if m.tools_known && !m.tools {
        s.push_str(", no tools");
    }
    s
}

fn family_of(model: &str) -> String {
    let m = model.to_ascii_lowercase();
    let cleaned = m.trim_start_matches("deepseek-");
    cleaned.split(['-', '.', '/']).next().unwrap_or("").to_string()
}

/// Best free replacement for a model that is deprecated, removed or gone.
/// `family_blocked` lists families already in use by another healthy role (used when a
/// role is unset, so it does not just duplicate the main model).
/// Returns (provider, model, why).
fn pick_peer(
    snap: &Snapshot,
    free: &[FreeRow],
    same_provider: Option<&str>,
    model: &str,
    utility: bool,
    family_blocked: &[String],
    today: &str,
) -> Option<(String, String, &'static str)> {
    let family = family_of(model);
    let fresh = |f: &FreeRow| -> bool {
        if f.release.is_empty() {
            return false;
        }
        let rel = match days_from_civil(&f.release[..f.release.len().min(10)]) {
            Some(r) => r,
            None => return false,
        };
        let now = days_from_civil(today).unwrap_or(rel);
        now - rel <= 45
    };
    // Pass 1 needs a solid, non-limited pick; pass 2 (relaxed) accepts anything usable.
    // This keeps a provider's one-off promos as a last resort instead of the first answer.
    for relaxed in [false, true] {
        let mut best: Option<((u8, u8, usize), &FreeRow)> = None;
        for (i, f) in free.iter().enumerate() {
            if f.is_beta {
                continue;
            }
            let same = same_provider == Some(f.provider.as_str());
            if same_provider.is_some() && !same {
                continue;
            }
            let f_id = f.model.to_ascii_lowercase();
            let short_id = f_id.trim_end_matches("-free");
            let fam = family.len() >= 3 && (short_id == family || short_id.starts_with(&format!("{family}-")));
            let f_family = family_of(&f.model);
            if !fam && family_blocked.iter().any(|b| b == &f_family) {
                continue;
            }
            // Helper models love brand-new models; main models prefer the boring ones.
            if same_provider.is_some() && utility && fresh(f) {
                continue;
            }
            // "freebie" is a permanent free tier, not a promo: only keyword promos are risky.
            let solid = !f.is_promo
                && f_id.contains("free")
                && match snap.get(&f.provider, &f.model) {
                    Some(m) => !m.limited() && (m.ctx > 0 || m.release.is_empty()),
                    None => false,
                };
            if !relaxed && !solid && !fam {
                continue;
            }
            let limited = snap
                .get(&f.provider, &f.model)
                .map(|m| m.limited())
                .unwrap_or(true);
            let tier: u8 = if fam {
                0
            } else if solid && !limited {
                1
            } else if solid {
                2
            } else {
                3
            };
            let key = (tier, if same { 0 } else { 1 }, i);
            if best.map(|(k, _)| key < k).unwrap_or(true) {
                best = Some((key, f));
            }
        }
        if let Some((_, f)) = best {
            let why = if same_provider.is_some() {
                "closest free model in the same provider"
            } else {
                "closest free model"
            };
            return Some((f.provider.clone(), f.model.clone(), why));
        }
    }
    if let Some(f) = free.iter().find(|f| f.model == model && !f.is_beta) {
        return Some((f.provider.clone(), f.model.clone(), "same model, free in the other provider"));
    }
    None
}

/// Evaluate one role line against the catalog snapshot.
#[cfg(test)]
pub fn role_line(
    role: &str,
    raw: &str,
    snap: Option<&Snapshot>,
    prev: Option<&Snapshot>,
    free: &[FreeRow],
) -> RoleLine {
    role_line_on(role, raw, snap, prev, free, "", &[])
}

/// Same as `role_line`, using `today` (YYYY-MM-DD) and the families already used by
/// other roles to avoid suggesting duplicates.
pub fn role_line_on(
    role: &str,
    raw: &str,
    snap: Option<&Snapshot>,
    prev: Option<&Snapshot>,
    free: &[FreeRow],
    today: &str,
    family_blocked: &[String],
) -> RoleLine {
    let raw = raw.trim();
    let mut line = RoleLine {
        role: role.to_string(),
        current: raw.to_string(),
        state: String::new(),
        tone: Tone::Info,
        replacement: None,
    };
    if raw.is_empty() {
        line.current = "(not set)".into();
        line.state = "UNUSED".into();
        return line;
    }
    let (prov, model) = match raw.split_once('/') {
        Some((p, m)) if !p.trim().is_empty() => (p.trim().to_string(), m.trim().to_string()),
        _ => (PROVIDER_OPENCODE.to_string(), raw.to_string()),
    };
    let utility = role_is_utility(role);
    let Some(snapshot) = snap else {
        line.state = "waiting for the first catalog update".into();
        return line;
    };
    let peer_for = |line: &mut RoleLine, reason: &str| {
        if let Some((p, m, why)) = pick_peer(snapshot, free, Some(&prov), &model, utility, family_blocked, today) {
            line.state = format!("{reason} -> {} ({why})", ref_str(&p, &m));
            line.replacement = Some(ref_str(&p, &m));
        } else {
            line.state = reason.to_string();
        }
    };
    if let Some(m) = snapshot.get(&prov, &model) {
        let was = prev.and_then(|p| p.get(&prov, &model));
        // A free model that disappears from Go (with the same id still free under
        // OpenCode) usually means "not in this one any more", not "now costs money".
        if !m.free_active() && prov != PROVIDER_OPENCODE && is_free_id(&model) {
            if let Some(other) = snapshot.get(PROVIDER_OPENCODE, &model) {
                if other.free_active() {
                    line.tone = Tone::Alert;
                    line.state = format!(
                        "MISSING in {} ({}; same model is FREE under OpenCode)",
                        prov_label(&prov),
                        if m.is_deprecated() { "deprecated" } else { "no longer free there" }
                    );
                    line.replacement = Some(ref_str(PROVIDER_OPENCODE, &model));
                    return line;
                }
            }
        }
        if m.is_deprecated() {
            line.tone = Tone::Alert;
            peer_for(&mut line, "DEPRECATED");
        } else if m.is_paid() {
            let was_free = was.map(|w| w.free_active()).unwrap_or(false);
            line.tone = Tone::Alert;
            let reason = if was_free {
                format!("NOW PAID ({})", price_text(m.cost_in, m.cost_out))
            } else {
                format!("PAID ({})", price_text(m.cost_in, m.cost_out))
            };
            peer_for(&mut line, &reason);
        } else if m.is_free() {
            let mut s = "FREE".to_string();
            if m.is_beta() {
                s.push_str(" BETA");
            }
            if m.limited() || has_promo_keyword(&model, &m.name) {
                s.push_str(" (promo: limited time, no end date listed)");
            } else if !is_free_id(&model) {
                s.push_str(" (no \"free\" in the id: keep or treat as risky)");
            }
            line.state = s;
            line.tone = Tone::Good;
        } else {
            line.state = "price not listed, treat as risky".into();
            line.tone = Tone::Warn;
        }
        return line;
    }
    // Not offered in that provider: is it free under `opencode`?
    if let Some(m) = snapshot.get(PROVIDER_OPENCODE, &model) {
        if m.free_active() {
            line.tone = Tone::Alert;
            let target = ref_str(PROVIDER_OPENCODE, &model);
            if prov != PROVIDER_GO && is_free_id(&model) {
                // Often a typo or an outdated provider prefix.
                line.state = format!("MISSING in {} (the model is FREE under OpenCode)", prov_label(&prov));
            } else {
                line.state = format!("MISSING in {} (free under OpenCode, paid on Go)", prov_label(&prov));
            }
            line.replacement = Some(target);
            return line;
        }
    }
    let existed = prev.and_then(|p| p.get(&prov, &model)).is_some();
    if !snapshot.has_provider(&prov) {
        line.state = format!("CUSTOM (provider {} is not on models.dev)", prov_label(&prov));
        line.tone = Tone::Info;
        return line;
    }
    line.tone = Tone::Alert;
    peer_for(&mut line, if existed { "REMOVED" } else { "MISSING" });
    line
}

/// Evaluates every role line of the current config in display order.
pub fn role_lines(
    cfg: &ConfigData,
    snap: Option<&Snapshot>,
    prev: Option<&Snapshot>,
    free: &[FreeRow],
    today: &str,
) -> Vec<RoleLine> {
    let mut main = String::new();
    let mut small = String::new();
    let mut agents: BTreeMap<String, String> = BTreeMap::new();
    for r in &cfg.delegations {
        let full = ref_str(&r.provider, &r.model);
        for role in &r.roles {
            match role.as_str() {
                "main" => main = full.clone(),
                "small" => small = full.clone(),
                other => {
                    agents.entry(other.to_string()).or_insert_with(|| full.clone());
                }
            }
        }
    }
    // Families that healthy roles already cover (so replacements do not duplicate them).
    let mut used_families: Vec<String> = Vec::new();
    {
        let mut note = |raw: &str, healthy: bool| {
            if !healthy || raw.is_empty() {
                return;
            }
            let model = raw.split_once('/').map(|(_, m)| m).unwrap_or(raw);
            let fam = family_of(model);
            if fam.len() >= 3 && !used_families.contains(&fam) {
                used_families.push(fam);
            }
        };
        if let Some(s) = snap {
            let healthy = |raw: &str| -> bool {
                let (p, m) = match raw.split_once('/') {
                    Some((p, m)) => (p, m),
                    None => (PROVIDER_OPENCODE, raw),
                };
                s.get(p, m).map(|mi| mi.free_active()).unwrap_or(false)
            };
            note(&main, healthy(&main));
            note(&small, healthy(&small));
            for m in agents.values() {
                note(m, healthy(m));
            }
        }
    }
    let mut roles: Vec<(String, String)> = vec![
        ("model".into(), main),
        ("small_model".into(), small),
    ];
    for (name, model) in agents {
        roles.push((name, model));
    }
    roles.sort_by_key(|(name, _)| {
        let pos = ROLE_ORDER.iter().position(|x| x == name).unwrap_or(ROLE_ORDER.len());
        (pos, name.clone())
    });
    let mut out: Vec<RoleLine> = roles
        .iter()
        .map(|(name, model)| role_line_on(name, model, snap, prev, free, today, &used_families))
        .collect();
    // Pick non-duplicate helpers for unset roles: model (main) first, then small_model.
    if snap.is_some() {
        for r in out.iter_mut() {
            if (r.role == "model" || r.role == "small_model") && r.current == "(not set)" {
                let s = snap.unwrap();
                let utility = r.role == "small_model";
                if let Some((p, m, _)) = pick_peer(s, free, None, "", utility, &used_families, today) {
                    let fam = family_of(&m);
                    if fam.len() >= 3 && !used_families.contains(&fam) {
                        used_families.push(fam);
                    }
                    r.replacement = Some(ref_str(&p, &m));
                    r.state = "UNUSED".into();
                    r.tone = Tone::Warn;
                }
            }
        }
    }
    for d in &cfg.declared {
        let mut l = role_line_on("declared", &ref_str(&d.provider, &d.model), snap, prev, free, today, &used_families);
        l.role = format!("declared {}", d.provider);
        out.push(l);
    }
    out
}

fn role_label(role: &str) -> String {
    match role {
        "model" => "model (main)".to_string(),
        "small_model" => "small_model".to_string(),
        "declared" => "providers.*.models".to_string(),
        other if other.starts_with("declared ") => format!("providers.{}.models", &other["declared ".len()..]),
        other => format!("agent {other}"),
    }
}

fn preview_of(description: &str) -> String {
    let d = description.trim();
    if d.is_empty() {
        return String::new();
    }
    let lower = d.to_ascii_lowercase();
    let cut = lower
        .find(", free for a limited time")
        .or_else(|| lower.find(". "));
    let s = match cut {
        Some(i) => &d[..i],
        None => d,
    };
    let s = s.trim_end_matches('.');
    const MAX: usize = 100;
    if s.len() > MAX {
        let mut end = MAX;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        let cut = s[..end].rfind(' ').unwrap_or(end);
        format!("{}..", s[..cut].trim_end_matches([',', ';', ':']))
    } else {
        s.to_string()
    }
}

fn short_model(f: &FreeRow) -> String {
    format!("{}/{}", f.provider, f.model)
}

/// Builds the plain-text "grill me" prompt: current setup, what is free right now,
/// how long it lasts, the grill questions, and a paste-in wish list.
pub fn build_prompt(inp: &PromptInput) -> String {
    let mut out = String::new();
    let cfg_path = inp.config_file;
    let snap = inp.persisted.snapshot.as_ref();
    let fetched = inp.persisted.last_fetch_stamp.replace('·', "-").trim().to_string();
    let today = inp.today;

    out.push_str(&format!(
        "You are OpenCode. I am pasting a status snapshot from Model Radar (a models.dev watcher) for my opencode config.\n\
         Your job: grill me with a few short questions, then update {cfg_path} to fit my answers.\n\
         If you cannot edit that file yourself, print the exact changes for me to paste instead.\n"));
    if !inp.config_file_path.trim().is_empty() {
        out.push_str(&format!("(Config file on disk: {})\n", inp.config_file_path.trim()));
    }
    if let Some(err) = &inp.config.error {
        out.push_str(&format!("Note: Model Radar could not read opencode.json: {err}\n"));
    }

    // 1. Current config.
    let lines = role_lines(inp.config, snap, inp.persisted.prev_snapshot.as_ref(), inp.free_rows, today);
    out.push_str(&format!("\n## 1. My current config ({cfg_path})\n"));
    if lines.is_empty() {
        out.push_str("- (no models configured)\n");
    }
    for l in &lines {
        out.push_str(&format!("- {:<22} {:<36} {}\n", role_label(&l.role), l.current, l.state));
    }

    // 2. What is free right now.
    out.push_str("\n## 2. Free right now (models.dev");
    if fetched.is_empty() {
        out.push_str(")\n");
    } else {
        out.push_str(&format!(", fetched {fetched})\n"));
    }
    if inp.free_rows.is_empty() {
        out.push_str("(no free models in the catalog snapshot)\n");
    }
    let snapshot = snap.cloned().unwrap_or_default();
    let list_free = |out: &mut String, provider: &str| {
        let mut any = false;
        for f in inp.free_rows.iter().filter(|f| f.provider == provider) {
            any = true;
            let notes = free_notes(&snapshot, f);
            let mut line = format!("- {}/{}", provider, f.model);
            if !notes.is_empty() {
                line.push_str(&format!(" [{}]", notes.join(", ")));
            }
            if let Some(m) = snapshot.get(&f.provider, &f.model) {
                line.push_str(&format!(" · {}", free_capability(m)));
                let pv = preview_of(&m.description);
                if !pv.is_empty() {
                    line.push_str(&format!(" · {pv}"));
                }
            }
            out.push_str(&line);
            out.push('\n');
        }
        if !any {
            out.push_str("(none in this snapshot)\n");
        }
    };
    out.push_str("\nOpenCode · opencode/* (free models)\n");
    list_free(&mut out, PROVIDER_OPENCODE);
    out.push_str("\nOpenCode Go · opencode-go/* (models your Go subscription covers)\n");
    list_free(&mut out, PROVIDER_GO);
    // Other tracked providers (for example my own DeepSeek account).
    for (prov, p) in &snapshot.providers {
        if prov == PROVIDER_OPENCODE || prov == PROVIDER_GO {
            continue;
        }
        let free: Vec<String> = inp.free_rows.iter().filter(|f| &f.provider == prov).map(short_model).collect();
        let paid: Vec<String> = p
            .models
            .iter()
            .filter(|(_, m)| m.is_paid() && !m.is_deprecated())
            .map(|(id, m)| format!("{id} {}", price_text(m.cost_in, m.cost_out).replace(" per 1M", "")))
            .collect();
        if free.is_empty() && paid.is_empty() {
            continue;
        }
        let label = if p.name.is_empty() { prov_label(prov) } else { p.name.clone() };
        out.push_str(&format!("\n{label} · {prov}/* (my own account, not free)\n"));
        for f in &free {
            out.push_str(&format!("- {f} [FREE]\n"));
        }
        if !paid.is_empty() {
            out.push_str(&format!("- paid: {}\n", paid.join(", ")));
        }
    }

    // 3. How long they last.
    out.push_str("\n## 3. How long they last\n");
    if snap.is_none() || fetched.is_empty() {
        out.push_str("- No catalog data yet. Run the widget's refresh button first.\n");
    } else {
        let today_days = days_from_civil(today);
        out.push_str("- Short answer: unknown, and it cannot be known from this data. models.dev lists free models with prices only. It gives no subscription end date, renewal date, usage quota, or \"free until\" date.\n");
        let limited: Vec<&FreeRow> = inp
            .free_rows
            .iter()
            .filter(|f| {
                snapshot
                    .get(&f.provider, &f.model)
                    .map(|m| m.limited())
                    .unwrap_or(false)
            })
            .collect();
        if !limited.is_empty() {
            out.push_str(&format!(
                "- {} description{} say \"limited time\" but give no end date: {}.\n",
                limited.len(),
                if limited.len() == 1 { "" } else { "s" },
                limited.iter().map(|f| short_model(f)).collect::<Vec<_>>().join(", ")
            ));
        }
        let mut older = 0;
        let mut newer = 0;
        for (prov, p) in &snapshot.providers {
            if prov != PROVIDER_OPENCODE && prov != PROVIDER_GO {
                continue;
            }
            for (_id, m) in &p.models {
                if !m.is_deprecated() || m.release.is_empty() {
                    continue;
                }
                if let (Some(t), Some(r)) = (today_days, days_from_civil(&m.release)) {
                    if t - r > 200 {
                        older += 1;
                    }
                }
            }
        }
        for f in inp.free_rows {
            if f.is_promo || f.is_beta {
                newer += 1;
            }
        }
        out.push_str(&format!(
            "- So age is only a rough signal: {} already-deprecated models are more than 6 months older than today, while {newer} current free model{} {} flagged as promos or beta.\n",
            older,
            if newer == 1 { "" } else { "s" },
            if newer == 1 { "is" } else { "are" }
        ));
        out.push_str(&format!("- Best guess per free model, newest first (today is {today}):\n"));
        let mut sorted: Vec<(i64, &FreeRow)> = inp
            .free_rows
            .iter()
            .map(|f| {
                let age = match (today_days, days_from_civil(&f.release)) {
                    (Some(t), Some(r)) => t - r,
                    _ => i64::MAX,
                };
                (age, f)
            })
            .collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.provider.cmp(&b.1.provider)).then(a.1.model.cmp(&b.1.model)));
        for (age, f) in &sorted {
            let age_s = if *age == i64::MAX {
                "release date unknown".to_string()
            } else if *age < 0 {
                format!("released in {} days", -*age)
            } else {
                format!("{} days old (released {})", age, &f.release[..f.release.len().min(10)])
            };
            let limited = snapshot.get(&f.provider, &f.model).map(|m| m.limited()).unwrap_or(false);
            let risk = if f.is_promo || f.is_beta || limited || !is_free_id(&f.model) {
                "limited-time risk: could end any day"
            } else if *age > 120 {
                "older, but nothing says it is ending"
            } else {
                "looks like a regular free model"
            };
            out.push_str(&format!("  - {}/{}: {age_s} · {risk}\n", f.provider, f.model));
        }
        out.push_str("- Ask me for my subscription renewal date if you need it. It is not in this snapshot.\n");
    }

    // 4. The grill.
    let find = |name: &str| lines.iter().find(|l| l.role == name);
    let describe = |l: Option<&RoleLine>| -> String {
        match l {
            Some(l) => format!("{} ({})", l.current, l.state),
            None => "not set".into(),
        }
    };
    out.push_str("\n## 4. Grill me\n");
    out.push_str("Ask me these in one message: numbered, one line each, with your suggested default. Then wait for my answers.\n");
    out.push_str("1. Main model: keep it until it breaks, or switch now? My current main: ");
    out.push_str(&describe(find("model")));
    out.push_str(". Your suggestion: ");
    out.push_str(&suggestion(find("model"), inp.free_rows));
    out.push('\n');
    out.push_str("2. Backup: if my main model stops being free with no good free replacement, should I fall back to a cheap paid model or stop and tell me? Willing to pay up to $X per 1M tokens?\n");
    out.push_str("3. Small/fast model (title, summary, compaction): keep it free, and is BETA acceptable? My current small_model: ");
    out.push_str(&describe(find("small_model")));
    out.push_str(". Your suggestion: ");
    out.push_str(&suggestion(find("small_model"), inp.free_rows));
    out.push('\n');
    out.push_str("4. Promo risk: limited-time free models can end without notice. Add a fallback now, or wait until one breaks?\n");
    out.push_str("5. Anything else I want changed (see my wish list below)?\n");
    // Flag unset roles so the grill can offer to fill them in.
    for l in &lines {
        if l.current == "(not set)" {
            match &l.replacement {
                Some(r) => out.push_str(&format!("Also, my config does not set {} — should I set it to {r}?\n", role_label(&l.role))),
                None => out.push_str(&format!("Also, my config does not set {} — should I leave it unset?\n", role_label(&l.role))),
            }
        }
    }
    out.push_str(&format!("\nOnce I answer (or if my wish list below already answers a question):\n- Edit {cfg_path} in place for the roles I confirmed. Keep every other key, agent, permission, MCP server and declared model exactly as it is.\n- Only use model ids from the lists above. Never invent a model id; if none fits, say so.\n- Back up the file first (for example opencode.json.bak-YYYYMMDD-HHMMSS), check it is still valid JSON, and show me a short diff.\n- Change only what I confirmed.\n"));

    // 5. Wish list.
    out.push_str("\n## 5. My wish list (fill this in before pasting, or answer in chat)\n");
    out.push_str("- main model: ");
    out.push_str(&suggestion(find("model"), inp.free_rows));
    out.push('\n');
    out.push_str("- small_model: ");
    out.push_str(&suggestion(find("small_model"), inp.free_rows));
    out.push('\n');
    out.push_str("- backup if a free model ends: \n");
    out.push_str("- willing to pay for fallback: no / yes, up to $X per 1M tokens: \n");
    out.push_str("- anything else I want changed: \n");
    if !inp.wishlist.trim().is_empty() {
        out.push_str("- my notes:\n");
        for l in inp.wishlist.trim().lines() {
            out.push_str(&format!("  {}\n", l.trim_end()));
        }
    }
    out.push_str("\nRules:\n- Keep edits minimal and reversible.\n- Do not touch anything I did not confirm.\n");
    out
}

/// Suggested default for a role: keep a healthy free model, switch a broken one.
fn suggestion(line: Option<&RoleLine>, free: &[FreeRow]) -> String {
    match line {
        Some(l) => {
            if l.tone == Tone::Alert || l.tone == Tone::Warn {
                match &l.replacement {
                    Some(r) => format!("switch to {r}"),
                    None => "switch to one from the free list".into(),
                }
            } else {
                format!("keep {}", l.current)
            }
        }
        None => match free
            .iter()
            .find(|f| !f.is_beta && !f.is_promo && is_free_id(&f.model))
            .or_else(|| free.first())
        {
            Some(f) => format!("set {}", short_model(f)),
            None => "pick one from the free list".into(),
        },
    }
}

// ---------------------------------------------------------------------------
// Persisted state
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Persisted {
    #[serde(default)]
    pub snapshot: Option<Snapshot>,
    /// Snapshot before the last successful fetch (used for config warnings).
    #[serde(default)]
    pub prev_snapshot: Option<Snapshot>,
    #[serde(default)]
    pub tracked: Vec<String>,
    /// Local date (YYYY-MM-DD) of the last successful fetch.
    #[serde(default)]
    pub last_fetch_date: String,
    /// Display stamp of the last successful fetch, e.g. "17 Dec · 10:42".
    #[serde(default)]
    pub last_fetch_stamp: String,
    /// Unix seconds of the last attempt (success or failure).
    #[serde(default)]
    pub last_attempt_unix: i64,
    /// Unix seconds of the last successful fetch.
    #[serde(default)]
    pub last_success_unix: i64,
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default)]
    pub baseline_only: bool,
    /// Outer window top-left in physical pixels.
    #[serde(default)]
    pub pos: Option<[i32; 2]>,
    /// Outer window size in logical pixels (card + shadow margin), DPI independent.
    #[serde(default)]
    pub size: Option<[f32; 2]>,
}

impl Persisted {
    pub fn load(path: &std::path::Path) -> Persisted {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &std::path::Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(self) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, &json).is_ok() {
                if std::fs::rename(&tmp, path).is_err() {
                    // Fallback if the rename is blocked: write in place.
                    let _ = std::fs::write(path, &json);
                }
            }
        }
    }
}

/// Should we fetch today? Retries every 30 minutes after a failed attempt.
pub fn should_refresh(
    p: &Persisted,
    tracked: &BTreeSet<String>,
    today: &str,
    now_unix: i64,
) -> bool {
    let snapshot_missing = p
        .snapshot
        .as_ref()
        .map(|s| s.providers.is_empty())
        .unwrap_or(true);
    if snapshot_missing {
        return true;
    }
    let tracked_vec: Vec<String> = tracked.iter().cloned().collect();
    if p.tracked != tracked_vec {
        return true;
    }
    if p.last_fetch_date != today && now_unix - p.last_attempt_unix >= 30 * 60 {
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Local date formatting (pure part; actual local time comes from Win32)
// ---------------------------------------------------------------------------

pub fn date_key(year: u16, month: u16, day: u16) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

pub fn stamp_text(year: u16, month: u16, day: u16, hour: u16, minute: u16) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mon = MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("?");
    let now_year = 0; // the current year is not needed for the compact stamp
    let _ = now_year;
    if year == 0 {
        format!("{day} {mon} · {hour:02}:{minute:02}")
    } else {
        // Show day + month only; the year lives in state.json.
        format!("{day} {mon} · {hour:02}:{minute:02}")
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod filter_tests {
    use crate::render::{prov_abbr, sorted_indices, window};

    #[test]
    fn provider_sort_and_abbreviations() {
        // Natural order: two GO rows, one DS, one OC, an arbitrary third-party "groq" API.
        let providers = ["opencode-go", "opencode-go", "deepseek", "opencode", "groq"];
        let prov = |i: usize| providers[i].to_string();
        // No sort: natural order untouched.
        assert_eq!(sorted_indices(5, &prov, ""), vec![0, 1, 2, 3, 4]);
        // Clicked DS: DS row first, then OC, then GO (in source order), then other APIs.
        assert_eq!(sorted_indices(5, &prov, "deepseek"), vec![2, 3, 0, 1, 4]);
        // Clicked GO: GO rows first, then OC, DS and the other API in natural order.
        assert_eq!(sorted_indices(5, &prov, "opencode-go"), vec![0, 1, 3, 2, 4]);
        // Clicked OC: OC first, then GO, then DS, then others.
        assert_eq!(sorted_indices(5, &prov, "opencode"), vec![3, 0, 1, 2, 4]);
        // Clicked an arbitrary API ("groq"): works for any provider key.
        assert_eq!(sorted_indices(5, &prov, "groq"), vec![4, 3, 0, 1, 2]);
        // Abbreviations.
        assert_eq!(prov_abbr("opencode"), "OC");
        assert_eq!(prov_abbr("opencode-go"), "GO");
        assert_eq!(prov_abbr("deepseek"), "API");
        assert_eq!(prov_abbr("groq"), "GR");
        assert_eq!(prov_abbr("anthropic"), "AN");
        assert_eq!(prov_abbr(""), "??");
        // Scroll window clamps.
        assert_eq!(window(14, 9, 0), (0, 9));
        assert_eq!(window(14, 9, 5), (5, 9));
        assert_eq!(window(14, 9, 99), (5, 9));
        assert_eq!(window(3, 9, 0), (0, 3));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(name: &str, cin: f64, cout: f64, status: &str, release: &str) -> ModelInfo {
        ModelInfo {
            name: name.into(),
            cost_in: cin,
            cost_out: cout,
            status: status.into(),
            release: release.into(),
            ..ModelInfo::default()
        }
    }

    fn snap(providers: Vec<(&str, Vec<(&str, ModelInfo)>)>) -> Snapshot {
        let mut s = Snapshot::default();
        for (p, models) in providers {
            let mut map = BTreeMap::new();
            for (id, info) in models {
                map.insert(id.to_string(), info);
            }
            s.providers.insert(
                p.to_string(),
                ProviderSnap {
                    name: prov_label(p),
                    models: map,
                },
            );
        }
        s
    }

    #[test]
    fn parse_only_wanted_providers() {
        let json = r#"{
            "other": {"name":"Other","models":{"x":{"name":"X","cost":{"input":1,"output":2}}}},
            "opencode": {"name":"OpenCode","models":{
                "free-one":{"name":"Free One","cost":{"input":0,"output":0},"release_date":"2026-12-01"},
                "paid-one":{"name":"Paid One","cost":{"input":0.5,"output":1.5},"status":"deprecated"},
                "nocost":{"name":"No Cost"}
            }},
            "opencode-go": {"name":"OpenCode Go","models":{}}
        }"#;
        let wanted: BTreeSet<String> = ["opencode", "opencode-go"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let s = parse_api(json, &wanted).unwrap();
        assert!(!s.has_provider("other"));
        assert_eq!(s.providers.len(), 2);
        let f = s.get("opencode", "free-one").unwrap();
        assert!(f.free_active());
        assert!(f.is_free());
        assert!(!f.is_paid());
        let p = s.get("opencode", "paid-one").unwrap();
        assert!(p.is_paid());
        assert!(p.is_deprecated());
        let n = s.get("opencode", "nocost").unwrap();
        assert_eq!(n.cost_in, -1.0);
        assert!(!n.is_free());
        assert!(!n.is_paid());
        let _ = m("a", 0.0, 0.0, "", "");
    }

    #[test]
    fn diff_detects_all_change_kinds() {
        let prev = snap(vec![
            (
                "opencode",
                vec![
                    ("stays-free", m("Stays", 0.0, 0.0, "", "2026-11-01")),
                    ("goes-paid", m("GoesPaid", 0.0, 0.0, "", "2026-11-02")),
                    ("gets-deprecated", m("Dep", 0.0, 0.0, "", "2026-11-03")),
                    ("removed", m("Rem", 0.0, 0.0, "", "2026-11-04")),
                    ("paid-to-free", m("P2F", 1.0, 2.0, "", "2026-11-05")),
                ],
            ),
            // opencode-go is intentionally absent from the previous snapshot:
            // a brand-new tracked provider must not flood "new free" alerts.
        ]);
        let cur = snap(vec![
            (
                "opencode",
                vec![
                    ("stays-free", m("Stays", 0.0, 0.0, "", "2026-11-01")),
                    ("goes-paid", m("GoesPaid", 0.2, 0.8, "", "2026-11-02")),
                    ("gets-deprecated", m("Dep", 0.0, 0.0, "deprecated", "2026-11-03")),
                    ("paid-to-free", m("P2F", 0.0, 0.0, "", "2026-11-05")),
                    ("brand-new", m("New", 0.0, 0.0, "", "2026-12-17")),
                ],
            ),
            ("opencode-go", vec![("new-provider-free", m("N", 0.0, 0.0, "", ""))]),
        ]);
        let changes = compute_changes(&prev, &cur);
        let has = |kind: ChangeKind, model: &str| {
            changes.iter().any(|c| c.kind == kind && c.model == model)
        };
        assert!(has(ChangeKind::NewFree, "brand-new"));
        assert!(has(ChangeKind::NewFree, "paid-to-free"));
        assert!(!has(ChangeKind::NewFree, "new-provider-free")); // untracked before
        assert!(has(ChangeKind::BecamePaid, "goes-paid"));
        assert!(has(ChangeKind::Deprecated, "gets-deprecated"));
        assert!(has(ChangeKind::Removed, "removed"));
        assert!(!changes.iter().any(|c| c.model == "stays-free"));
        assert_eq!(
            changes
                .iter()
                .find(|c| c.model == "goes-paid")
                .unwrap()
                .detail,
            "now paid · $0.2 / $0.8 per 1M"
        );
    }

    #[test]
    fn config_rows_match_sample_config() {
        let cfg_json = r#"{
            "model": "opencode-go/hy4-flash-free",
            "small_model": "opencode-go/beam-free",
            "providers": {"deepseek": {"models": {"deepseek-flash": {}, "deepseek-v4-pro": {}}}},
            "agents": {
                "compaction": {"model": "opencode-go/beam-free"},
                "title": {"model": "opencode-go/beam-free"},
                "summary": {"model": "opencode-go/beam-free"},
                "explore": {"model": "opencode-go/hy4-flash-free"},
                "general": {"model": "opencode-go/hy4-flash-free"},
                "browser": {"model": "opencode-go/hy4-flash-free"}
            }
        }"#;
        let cfg = parse_config(cfg_json).unwrap();
        assert_eq!(cfg.delegations.len(), 2);
        assert_eq!(cfg.delegations[0].roles, vec!["main", "explore", "general", "browser"]);
        assert_eq!(cfg.delegations[1].roles, vec!["small", "title", "summary", "compaction"]);
        assert_eq!(cfg.declared.len(), 2);

        let s = snap(vec![
            (
                "opencode",
                vec![
                    ("hy4-flash-free", m("Hy4 Free", 0.0, 0.0, "", "2026-11-16")),
                    ("deepseek-v4.1-flash-free", m("DS Free", 0.0, 0.0, "", "2026-12-14")),
                ],
            ),
            (
                "opencode-go",
                vec![
                    ("beam-free", m("Beam Free", 0.0, 0.0, "deprecated", "2026-10-05")),
                    ("beam-contributor", m("Beam Contributor", 0.0, 0.0, "", "2026-12-01")),
                ],
            ),
            (
                "deepseek",
                vec![
                    ("deepseek-flash", m("DS Flash", 0.15, 0.6, "", "")),
                    ("deepseek-v4-pro", m("DS Pro", 0.66, 1.98, "", "")),
                ],
            ),
        ]);
        let rows = config_rows(&cfg, Some(&s), None);
        assert_eq!(rows.len(), 4);
        // main: missing in opencode-go, hint free in opencode
        assert_eq!(rows[0].pill, "MISSING");
        assert!(rows[0].alert);
        assert_eq!(rows[0].note.as_deref(), Some("not in Go · free in OpenCode"));
        assert_eq!(rows[0].note_tone, Tone::Warn);
        // small: deprecated
        assert_eq!(rows[1].pill, "DEPRECATED");
        assert!(rows[1].alert);
        // declared deepseek models: paid
        assert_eq!(rows[2].pill, "PAID");
        assert!(!rows[2].alert);
        assert_eq!(rows[2].note.as_deref(), Some("$0.15 / $0.6 per 1M"));
        let issues = rows.iter().filter(|r| r.alert).count();
        assert_eq!(issues, 2);
        let _ = wanted_providers(&cfg);
        assert!(wanted_providers(&cfg).contains("deepseek"));
    }

    #[test]
    fn prompt_lists_config_free_and_session() {
        let cfg_json = r#"{
            "model": "opencode-go/hy4-flash-free",
            "small_model": "opencode-go/beam-free",
            "providers": {"deepseek": {"models": {"deepseek-flash": {}}}},
            "agents": {
                "compaction": {"model": "opencode-go/beam-free"},
                "explore": {"model": "opencode-go/hy4-flash-free"},
                "browser": {"model": "opencode-go/hy4-flash-free"}
            }
        }"#;
        let cfg = parse_config(cfg_json).unwrap();
        let mut limited = m("Iceman Free", 0.0, 0.0, "", "2026-11-06");
        limited.description = "Stealth model, free for a limited time".into();
        limited.ctx = 262_144;
        limited.max_out = 131_072;
        let mut solid = m("Hy4 flash Free", 0.0, 0.0, "", "2026-11-16");
        solid.description = "Tencent's lower-cost Hy4 tier, with image understanding".into();
        solid.ctx = 1_048_576;
        solid.vision = true;
        let mut promo = m("Flint 1.1 Free", 0.0, 0.0, "", "2026-12-02");
        promo.description = "Coding model, free for a limited time".into();
        let mut old = m("Old Free", 0.0, 0.0, "", "2025-10-17");
        old.description = "A reasoning model".into();
        let s = snap(vec![
            (
                "opencode",
                vec![
                    ("hy4-flash-free", solid.clone()),
                    ("iceman-free", limited.clone()),
                    ("flint-v1.1-free", promo.clone()),
                    ("big-pickle", old.clone()),
                ],
            ),
            (
                "opencode-go",
                vec![
                    ("beam-free", m("Beam Free", 0.0, 0.0, "deprecated", "2026-10-05")), ("hy4-flash-free", solid.clone()),
                    ("subq-savant-1.4-free", m("SubQ", 0.0, 0.0, "beta", "2026-12-04")),
                ],
            ),
            (
                "deepseek",
                vec![
                    ("deepseek-flash", m("DS Flash", 0.15, 0.6, "", "2026-12-14")),
                    ("deepseek-freebie", m("DS Free", 0.0, 0.0, "", "2026-12-14")),
                ],
            ),
        ]);
        let mut p = Persisted::default();
        p.snapshot = Some(s.clone());
        p.prev_snapshot = Some(s.clone());
        p.last_fetch_stamp = "17 Dec · 13:09".into();
        let free_rows = build_free_rows(&s, &[]);
        let prompt = build_prompt(&PromptInput {
            today: "2026-12-17",
            config_file: "opencode.json",
            config_file_path: "C:\\Users\\me\\.config\\opencode\\opencode.json",
            config: &cfg,
            persisted: &p,
            free_rows: &free_rows,
            wishlist: "prefer a 1M context main model",
        });
        assert!(prompt.contains("model (main)"));
        assert!(prompt.contains("opencode-go/hy4-flash-free"));
        // Main is healthy, so its family (hy4) is already in use: the deprecated
        // helper must switch to another family, and BETA-only Go must not be picked.
        assert!(prompt.contains("opencode-go/beam-free                DEPRECATED"), "{prompt}");
        assert!(prompt.contains("Your suggestion: switch to one from the free list"), "{prompt}"); // verified live instead
        let go_only = role_line("small_model", "opencode-go/beam-free", Some(&s), Some(&s), &free_rows);
        assert_eq!(go_only.tone, Tone::Alert);
        // Only BETA or used families are left in Go: never suggest a BETA model there.
        let go_fallback = role_line_on("small_model", "opencode-go/beam-free", Some(&s), Some(&s), &free_rows, "2026-12-17", &["hy4".to_string()]);
        assert_ne!(go_fallback.replacement.as_deref(), Some("opencode-go/subq-savant-1.4-free"), "{go_fallback:?}");
        let missing = role_line("model", "opencode-go/nope-free", Some(&s), Some(&s), &free_rows);
        assert_eq!(missing.tone, Tone::Alert);
        assert_eq!(missing.replacement.as_deref(), Some("opencode-go/hy4-flash-free"), "{missing:?}");
        // Same model, free in the other provider.
        let mut s2 = s.clone();
        s2.providers.get_mut("opencode-go").unwrap().models.remove("hy4-flash-free");
        let cross = role_line("model", "opencode-go/hy4-flash-free", Some(&s2), Some(&s2), &free_rows);
        assert_eq!(cross.replacement.as_deref(), Some("opencode/hy4-flash-free"), "{cross:?}");
        assert!(prompt.contains("OpenCode Go · opencode-go/*"));
        assert!(prompt.contains("deepseek/deepseek-freebie [FREE]"), "{prompt}");
        assert!(prompt.contains("deepseek-flash $0.15 / $0.6"), "{prompt}");
        assert!(prompt.contains("iceman-free [LIMITED TIME]"), "{prompt}");
        assert!(!prompt.contains("ctx n/a, no tools"), "{prompt}");
        assert!(prompt.contains("subq-savant-1.4-free [BETA]"), "{prompt}");
        assert!(prompt.contains("Stealth model"));
        assert!(prompt.contains("limited time"));
        assert!(prompt.contains("ctx 1M, vision"), "{prompt}");
        assert!(prompt.contains("ctx 262k, out 131k"), "{prompt}");
        assert!(prompt.contains("prefer a 1M context main model"));
    }

    #[test]
    fn free_rows_prioritise_new_and_skip_deprecated() {
        let s = snap(vec![
            (
                "opencode",
                vec![
                    ("old-free", m("Old", 0.0, 0.0, "", "2026-01-01")),
                    ("new-free", m("New", 0.0, 0.0, "", "2026-12-17")),
                    ("beta-free", m("Beta", 0.0, 0.0, "beta", "2026-12-10")),
                    ("dead-free", m("Dead", 0.0, 0.0, "deprecated", "2026-11-01")),
                    ("paid", m("Paid", 1.0, 2.0, "", "2026-12-12")),
                ],
            ),
            (
                "opencode-go",
                vec![
                    ("promo-alpha-free", m("Alpha", 0.0, 0.0, "", "2026-11-01")),
                    ("go-free", m("Go Free", 0.0, 0.0, "", "2026-12-05")),
                ],
            ),
        ]);
        let changes = vec![Change {
            kind: ChangeKind::NewFree,
            provider: "opencode".into(),
            model: "new-free".into(),
            detail: "new free".into(),
        }];
        let rows = build_free_rows(&s, &changes);
        let ids: Vec<&str> = rows.iter().map(|r| r.model.as_str()).collect();
        assert_eq!(ids, vec!["new-free", "beta-free", "promo-alpha-free", "old-free", "go-free"]);
        assert!(rows[0].is_new);
        assert!(rows[1].is_beta);
        assert!(rows[2].is_promo);
        assert!(!ids.contains(&"dead-free"));
        assert!(!ids.contains(&"paid"));
    }

    #[test]
    fn daily_refresh_logic() {
        let mut p = Persisted::default();
        let tracked: BTreeSet<String> = ["opencode", "opencode-go"].iter().map(|s| s.to_string()).collect();
        assert!(should_refresh(&p, &tracked, "2026-12-17", 1_000_000));
        p.snapshot = Some(snap(vec![("opencode", vec![])]));
        p.tracked = tracked.iter().cloned().collect();
        p.last_fetch_date = "2026-12-17".into();
        p.last_attempt_unix = 1_000_000;
        assert!(!should_refresh(&p, &tracked, "2026-12-17", 1_000_100));
        // new day but retry backoff still active after a failed attempt
        p.last_attempt_unix = 1_000_000;
        assert!(!should_refresh(&p, &tracked, "2026-12-18", 1_000_100));
        assert!(should_refresh(&p, &tracked, "2026-12-18", 1_000_000 + 1800));
        // tracked provider set changed -> refresh immediately
        let mut more = tracked.clone();
        more.insert("deepseek".into());
        assert!(should_refresh(&p, &more, "2026-12-17", 1_000_100));
    }

    #[test]
    fn stamps_and_tags() {
        assert_eq!(date_key(2026, 12, 17), "2026-12-17");
        assert_eq!(stamp_text(2026, 12, 17, 9, 5), "17 Dec · 09:05");
        assert_eq!(prov_tag("opencode"), "OC");
        assert_eq!(prov_tag("opencode-go"), "GO");
        assert_eq!(prov_tag("deepseek"), "DS");
        assert_eq!(prov_short("opencode-go"), "Go");
        assert_eq!(price_text(0.1, 0.5), "$0.1 / $0.5 per 1M");
        // Go plan = Go ids without the "free" marker; free promos are excluded.
        assert!(is_go_plan_model("opencode-go", "glm-5.3"));
        assert!(!is_go_plan_model("opencode-go", "beam-free"));
        assert!(!is_go_plan_model("opencode-go", "iceman-contributor-free"));
        assert!(!is_go_plan_model("opencode", "glm-5.3"));
        let s = snap(vec![
            ("opencode", vec![("big-pickle", m("BP", 0.0, 0.0, "", "2025-10-17"))]),
            (
                "opencode-go",
                vec![
                    ("glm-5.3", m("GLM", 1.4, 4.4, "", "2026-08-14")),
                    ("beam-contributor", m("BC", 0.0, 0.0, "", "2026-12-01")),
                    ("beam-free", m("BF", 0.0, 0.0, "deprecated", "2026-10-05")),
                    ("some-freebie-free", m("SF", 0.0, 0.0, "", "2026-10-05")),
                ],
            ),
        ]);
        // "some-freebie-free" has "free" in the id, so it is a free listing: only
        // glm-5.3 and beam-contributor count as Go plan models here.
        assert_eq!(go_plan_count(Some(&s)), 2);
        assert!(!is_go_plan_model("opencode-go", "some-freebie-free"));
        assert_eq!(go_plan_count(None), 0);
    }
}
